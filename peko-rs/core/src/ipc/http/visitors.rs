//! The visitor door (ADR-146): a website's visitors reach a peko over
//! HTTP, from the page, with no account and no key.
//!
//! A second listener beside the owner door of ADR-121, so that a proxy
//! can publish this port and not that one. Nothing here can name a
//! request type: the five routes only open or continue one conversation
//! between one visitor and one peko, and read that conversation back.
//!
//! - `POST /v1/visitor/session` makes a visitor (or renews one) and
//!   answers a signed token;
//! - `POST /v1/visitor/messages` posts the visitor's message;
//! - `GET /v1/visitor/events` streams what is posted in the
//!   conversation, and who is answering;
//! - `GET /v1/visitor/history` reads earlier posts;
//! - `GET /v1/widget.js` is the chat widget.
//!
//! Behind them are the engine's own requests, sent as the local owner
//! would send them for a visitor (`send_as`, ADR-113 D7): the door is
//! the bridge, and the runtime vouches for a visitor it issued a token
//! to.
//!
//! What it refuses: a `Host` it does not answer to; a request without
//! an `Origin` the peko lists (the same `404` whether the peko does not
//! exist, has not opened the door, or does not list the origin); a
//! token it did not sign or that is older than 90 days; an address past
//! the door's own rate; a peko whose limits are reached (D5).

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use bytes::Bytes;
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE, HOST, ORIGIN};
use hyper::{Method, Request, Response, StatusCode};
use sha2::Sha256;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use super::{json_response, media_type, DoorBody, HttpSink};
use crate::common::types::config::NetworkConfig;
use crate::ipc::packet::{PrincipalLogMessage, RequestPacket, ResponsePacket, SendAs};
use crate::principal::web_visitors::{self, Identity, Limit, Site};
use peko_auth::ActorRef;

/// The widget, as shipped.
const WIDGET_JS: &str = include_str!("../../resources/widget/widget.js");

/// The longest message a visitor sends, in characters.
pub(crate) const MESSAGE_MAX_CHARS: usize = 4000;
/// The largest request body the door reads.
const BODY_MAX: usize = 64 * 1024;
/// How long a token is good for.
const TOKEN_DAYS: i64 = 90;
/// The longest name a visitor gives.
const NAME_MAX_CHARS: usize = 40;
/// How long a client has to send its request headers.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long `messages` waits to hear that a send was refused before it
/// answers that the message was taken.
const SEND_REFUSAL_WAIT: Duration = Duration::from_secs(3);
/// How often an event stream looks at who is answering, and says it is
/// still there.
const EVENTS_TICK: Duration = Duration::from_secs(1);
/// Ticks between looks for a failed turn, while a reply is owed.
const FAILURE_LOOK_TICKS: u32 = 2;
/// Ticks between the comments that keep a quiet stream open.
const KEEPALIVE_TICKS: u32 = 15;

/// New sessions an address may open in an hour, across every peko.
pub(crate) const DEFAULT_NEW_PER_HOUR: u32 = 10;
/// Messages an address may send in a minute, across every peko.
pub(crate) const DEFAULT_MESSAGES_PER_MINUTE: u32 = 40;

/// What every refusal that must not tell pekos apart says.
const NOT_FOUND: &str = "not found";

/// Where the visitor door listens and what it believes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisitorDoorConfig {
    pub addr: SocketAddr,
    pub hosts: Vec<String>,
    /// Addresses whose `X-Forwarded-For` is believed.
    pub proxies: Vec<Cidr>,
    pub new_per_hour: u32,
    pub messages_per_minute: u32,
}

impl VisitorDoorConfig {
    /// Read `[network]`. `Ok(None)` when the door is off; an error when
    /// the engine must refuse to start.
    pub fn from_config(network: &NetworkConfig) -> anyhow::Result<Option<Self>> {
        let Some(listen) = network.visitors.as_deref().map(str::trim) else {
            return Ok(None);
        };
        let addr: SocketAddr = listen.parse().map_err(|e| {
            anyhow::anyhow!("[network] visitors = {listen:?} is not an address and port ({e})")
        })?;
        let hosts: Vec<String> = network
            .visitor_hosts
            .iter()
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| !h.is_empty())
            .collect();
        if !addr.ip().is_loopback() && hosts.is_empty() {
            anyhow::bail!(
                "[network] visitors = {listen:?} listens beyond this computer: set [network] \
                 visitor_hosts to the names websites call it by (e.g. [\"desk.example.com\"])"
            );
        }
        let proxies = network
            .visitor_proxies
            .iter()
            .map(|p| {
                Cidr::parse(p).ok_or_else(|| {
                    anyhow::anyhow!(
                        "[network] visitor_proxies: {p:?} is not an address or a range like 172.16.0.0/12"
                    )
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Some(Self {
            addr,
            hosts,
            proxies,
            new_per_hour: network
                .visitor_new_per_hour
                .unwrap_or(DEFAULT_NEW_PER_HOUR)
                .max(1),
            messages_per_minute: network
                .visitor_messages_per_minute
                .unwrap_or(DEFAULT_MESSAGES_PER_MINUTE)
                .max(1),
        }))
    }

    fn allowed_hosts(&self, bound: SocketAddr) -> Vec<String> {
        let mut allowed = self.hosts.clone();
        allowed.push(bound.to_string());
        if bound.ip().is_loopback() {
            allowed.push(format!("localhost:{}", bound.port()));
        }
        allowed
    }
}

/// An address range, `a.b.c.d/n` or one address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    bits: u8,
}

impl Cidr {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let (addr, bits) = match text.split_once('/') {
            Some((addr, bits)) => (addr, Some(bits.parse::<u8>().ok()?)),
            None => (text, None),
        };
        let net: IpAddr = addr.parse().ok()?;
        let max = if net.is_ipv4() { 32 } else { 128 };
        let bits = bits.unwrap_or(max);
        (bits <= max).then_some(Self { net, bits })
    }

    #[must_use]
    pub fn contains(&self, ip: IpAddr) -> bool {
        fn prefix(a: &[u8], b: &[u8], bits: u8) -> bool {
            let full = usize::from(bits / 8);
            let rest = bits % 8;
            if a[..full] != b[..full] {
                return false;
            }
            if rest == 0 {
                return true;
            }
            let mask = 0xffu8 << (8 - rest);
            (a[full] & mask) == (b[full] & mask)
        }
        match (self.net, ip) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => prefix(&net.octets(), &ip.octets(), self.bits),
            (IpAddr::V6(net), IpAddr::V6(ip)) => prefix(&net.octets(), &ip.octets(), self.bits),
            _ => false,
        }
    }
}

/// A peko on the door, as the door needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenPeko {
    /// Its local id: what a token names, so a rename keeps visitors.
    pub id: String,
    /// Its handle: what requests to the engine name.
    pub name: String,
    /// What visitors see it called.
    pub shown: String,
    pub site: Site,
}

/// What the door needs from the engine. `AppState` is the one
/// implementor in production; tests use a fake.
#[async_trait]
pub(crate) trait VisitorHost: Send + Sync + 'static {
    /// The peko a page names, when it is on the door.
    async fn peko_named(&self, name: &str) -> Option<OpenPeko>;
    /// The peko a token names, when it is still on the door.
    async fn peko_by_id(&self, id: &str) -> Option<OpenPeko>;
    /// Whether any peko on the door lists `origin` (for a preflight,
    /// which names no peko).
    async fn origin_known(&self, origin: &str) -> bool;
    /// D10: the person a PekoHub door token names for `peko`, when
    /// PekoHub signed it for this peko on this computer.
    async fn hub_person(&self, token: &str, peko: &OpenPeko) -> Result<Identity, &'static str>;
    /// D5: one more new visitor today.
    fn admit_new_visitor(&self, peko: &OpenPeko) -> Result<(), Limit>;
    /// D5: the visitors together may still spend.
    fn admit_spend(&self, peko: &OpenPeko) -> Result<(), Limit>;
    /// Run one request as this computer's owner would for a visitor.
    async fn call(&self, request: RequestPacket, sink: HttpSink) -> anyhow::Result<()>;
    /// The phase of `peko`'s turn in `channel`, when it is answering.
    fn answering(&self, channel: &str) -> Option<String>;
}

// ---------------------------------------------------------------------------
// Tokens
// ---------------------------------------------------------------------------

/// What a token says: which visitor of which peko, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Claims {
    pub peko: String,
    pub visitor: String,
    pub name: Option<String>,
    /// Unix seconds when it was signed.
    pub issued: i64,
    /// When the business named the visitor (an identity token): Unix
    /// seconds after which this token is no good. `None` for an anonymous
    /// visitor the door made.
    pub until: Option<i64>,
    /// D10: PekoHub named them: `visitor` is their account's id, and the
    /// conversation is the one their account has with the peko.
    pub hub: bool,
}

impl Claims {
    /// Who the conversation is with.
    pub fn actor(&self) -> ActorRef {
        if self.hub {
            ActorRef::User(peko_subject::Route::hub(self.visitor.clone()))
        } else {
            visitor_actor(&self.visitor)
        }
    }

    /// Their address, as a send names them.
    pub fn address(&self) -> String {
        if self.hub {
            web_visitors::hub_person_address(&self.visitor)
        } else {
            web_visitors::visitor_address(&self.visitor)
        }
    }
}

/// The key the door signs tokens with, one per engine.
#[derive(Clone)]
pub(crate) struct TokenKey(Vec<u8>);

impl TokenKey {
    /// The key in `<runtime>/visitor_token.key`, made on first use.
    pub fn load_or_create(runtime_dir: &std::path::Path) -> anyhow::Result<Self> {
        let path = runtime_dir.join("visitor_token.key");
        if let Ok(bytes) = std::fs::read(&path) {
            if bytes.len() >= 32 {
                return Ok(Self(bytes));
            }
        }
        std::fs::create_dir_all(runtime_dir)?;
        let mut key = vec![0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut key);
        std::fs::write(&path, &key)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Self(key))
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self(vec![7u8; 32])
    }

    fn mac(&self, payload: &[u8]) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).expect("any key length");
        mac.update(payload);
        mac
    }

    pub fn sign(&self, claims: &Claims) -> String {
        let payload = serde_json::json!({
            "v": 1,
            "p": claims.peko,
            "u": claims.visitor,
            "n": claims.name,
            "t": claims.issued,
            "x": claims.until,
            "h": claims.hub,
        })
        .to_string();
        let tag = self.mac(payload.as_bytes()).finalize().into_bytes();
        format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(payload),
            URL_SAFE_NO_PAD.encode(tag)
        )
    }

    /// The claims of a token this key signed, no older than 90 days.
    pub fn verify(&self, token: &str, now: i64) -> Option<Claims> {
        let (payload, tag) = token.split_once('.')?;
        let payload = URL_SAFE_NO_PAD.decode(payload).ok()?;
        let tag = URL_SAFE_NO_PAD.decode(tag).ok()?;
        self.mac(&payload).verify_slice(&tag).ok()?;
        let value: serde_json::Value = serde_json::from_slice(&payload).ok()?;
        if value.get("v")?.as_i64()? != 1 {
            return None;
        }
        let issued = value.get("t")?.as_i64()?;
        if now - issued > TOKEN_DAYS * 86_400 || issued > now + 300 {
            return None;
        }
        let visitor = value.get("u")?.as_str()?.to_string();
        // A visitor the door made, or one a business named, until then.
        let until = value.get("x").and_then(serde_json::Value::as_i64);
        let hub = value
            .get("h")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        match until {
            None if hub || !visitor.starts_with(web_visitors::WEB_ID_PREFIX) => return None,
            Some(until) if until <= now => return None,
            Some(_) if hub && !web_visitors::is_account_id(&visitor) => return None,
            Some(_) if !hub && !web_visitors::is_customer_id(&visitor) => return None,
            _ => {}
        }
        Some(Claims {
            peko: value.get("p")?.as_str()?.to_string(),
            visitor,
            name: value.get("n").and_then(|n| n.as_str()).map(str::to_string),
            issued,
            until,
            hub,
        })
    }
}

/// A new visitor's id: `web.` and 20 random characters.
fn new_visitor_id() -> String {
    use rand::Rng as _;
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    let random: String = (0..20)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect();
    format!("{}{random}", web_visitors::WEB_ID_PREFIX)
}

/// The name a visitor gave, made safe to show: one line, no control
/// characters, at most 40 characters.
fn clean_name(name: Option<&str>) -> Option<String> {
    let name: String = name?
        .chars()
        .filter(|c| !c.is_control())
        .take(NAME_MAX_CHARS)
        .collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

// ---------------------------------------------------------------------------
// The door's own rate, per address, across pekos
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Counted {
    NewSession,
    Message,
}

#[derive(Default)]
struct Rates {
    seen: Mutex<HashMap<(IpAddr, Counted), VecDeque<Instant>>>,
}

impl Rates {
    /// Whether `address` may do one more of `what` within `window`,
    /// counting it when so.
    fn admit(&self, address: IpAddr, what: Counted, limit: u32, window: Duration) -> bool {
        let now = Instant::now();
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen.len() > 50_000 {
            // Forget addresses that have been quiet for an hour.
            seen.retain(|_, times| {
                times
                    .back()
                    .is_some_and(|t| now.duration_since(*t) < Duration::from_hours(1))
            });
        }
        let times = seen.entry((address, what)).or_default();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= window)
        {
            times.pop_front();
        }
        if times.len() >= limit as usize {
            return false;
        }
        times.push_back(now);
        true
    }
}

// ---------------------------------------------------------------------------
// The listener
// ---------------------------------------------------------------------------

pub(crate) struct VisitorDoor {
    host: Arc<dyn VisitorHost>,
    key: TokenKey,
    allowed_hosts: Vec<String>,
    proxies: Vec<Cidr>,
    new_per_hour: u32,
    messages_per_minute: u32,
    rates: Rates,
    /// Event streams open now, by visitor.
    streams: Arc<Mutex<HashMap<String, usize>>>,
}

/// Bind and serve the visitor door. Returns the bound address.
pub(crate) async fn start(
    host: Arc<dyn VisitorHost>,
    config: VisitorDoorConfig,
    key: TokenKey,
    shutdown: tokio::sync::broadcast::Receiver<()>,
) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind(config.addr).await.map_err(|e| {
        anyhow::anyhow!(
            "[network] visitors: could not listen on {}: {e}",
            config.addr
        )
    })?;
    let bound = listener.local_addr()?;
    let door = Arc::new(VisitorDoor {
        host,
        key,
        allowed_hosts: config.allowed_hosts(bound),
        proxies: config.proxies,
        new_per_hour: config.new_per_hour,
        messages_per_minute: config.messages_per_minute,
        rates: Rates::default(),
        streams: Arc::default(),
    });
    info!("Visitor door listening on {bound} (ADR-146)");
    let handle = tokio::spawn(serve(listener, door, shutdown));
    Ok((bound, handle))
}

async fn serve(
    listener: TcpListener,
    door: Arc<VisitorDoor>,
    mut shutdown: tokio::sync::broadcast::Receiver<()>,
) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, remote)) => {
                    let door = Arc::clone(&door);
                    tokio::spawn(async move {
                        let service = hyper::service::service_fn(move |req| {
                            let door = Arc::clone(&door);
                            async move { Ok::<_, Infallible>(door.answer(req, remote).await) }
                        });
                        let conn = hyper::server::conn::http1::Builder::new()
                            .timer(hyper_util::rt::TokioTimer::new())
                            .header_read_timeout(HEADER_READ_TIMEOUT)
                            .serve_connection(hyper_util::rt::TokioIo::new(stream), service);
                        if let Err(e) = conn.await {
                            debug!("visitor door connection from {remote} ended: {e}");
                        }
                    });
                }
                Err(e) => {
                    error!("visitor door accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
            _ = shutdown.recv() => {
                info!("Visitor door stopping");
                break;
            }
        }
    }
}

fn refuse(status: StatusCode, reason: &str) -> Response<DoorBody> {
    json_response(status, serde_json::json!({ "error": reason }).to_string())
}

fn not_found() -> Response<DoorBody> {
    refuse(StatusCode::NOT_FOUND, NOT_FOUND)
}

/// What a reached limit answers: `429`, and which.
fn limited(limit: Limit) -> Response<DoorBody> {
    json_response(
        StatusCode::TOO_MANY_REQUESTS,
        serde_json::json!({
            "error": "busy, try again later",
            "limit": limit.as_str(),
        })
        .to_string(),
    )
}

/// D11: this peko talks only to visitors a website names.
fn sign_in_first() -> Response<DoorBody> {
    json_response(
        StatusCode::UNAUTHORIZED,
        serde_json::json!({ "error": "sign in to talk to this peko", "limit": "sign_in" })
            .to_string(),
    )
}

fn too_fast() -> Response<DoorBody> {
    json_response(
        StatusCode::TOO_MANY_REQUESTS,
        serde_json::json!({ "error": "too many requests, try again later", "limit": "rate" })
            .to_string(),
    )
}

/// Let the page that asked read the answer, and no other.
fn with_cors(mut response: Response<DoorBody>, origin: &str) -> Response<DoorBody> {
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(origin) {
        headers.insert(hyper::header::ACCESS_CONTROL_ALLOW_ORIGIN, value);
    }
    headers.insert(hyper::header::VARY, HeaderValue::from_static("Origin"));
    response
}

fn bearer<B>(req: &Request<B>) -> Option<&str> {
    req.headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

fn query<'a>(req_query: Option<&'a str>, key: &str) -> Option<String> {
    req_query?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key)
            .then(|| urlencoding::decode(v).ok().map(|v| v.into_owned()))
            .flatten()
    })
}

impl VisitorDoor {
    /// The address a request comes from: the socket's, or, behind a proxy
    /// the operator named, the last address that proxy was told.
    fn client_address<B>(&self, req: &Request<B>, remote: SocketAddr) -> IpAddr {
        if !self.proxies.iter().any(|p| p.contains(remote.ip())) {
            return remote.ip();
        }
        req.headers()
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or_else(|| remote.ip())
    }

    async fn answer(&self, req: Request<Incoming>, remote: SocketAddr) -> Response<DoorBody> {
        let host = req
            .headers()
            .get(HOST)
            .and_then(|h| h.to_str().ok())
            .map(|h| h.trim().to_ascii_lowercase());
        if !host.is_some_and(|h| self.allowed_hosts.contains(&h)) {
            return refuse(
                StatusCode::FORBIDDEN,
                "Host is not one this door answers to ([network] visitor_hosts)",
            );
        }
        let path = req.uri().path().to_string();
        if path == "/v1/widget.js" {
            return match *req.method() {
                Method::GET | Method::HEAD => widget(),
                _ => refuse(StatusCode::METHOD_NOT_ALLOWED, "use GET"),
            };
        }
        if !path.starts_with("/v1/visitor/") {
            return not_found();
        }
        // Everything else is asked by a page, which says where it is.
        let Some(origin) = req
            .headers()
            .get(ORIGIN)
            .and_then(|o| o.to_str().ok())
            .map(|o| o.trim().to_ascii_lowercase())
            .filter(|o| !o.is_empty())
        else {
            return not_found();
        };
        if req.method() == Method::OPTIONS {
            return self.preflight(&origin).await;
        }
        let address = self.client_address(&req, remote);
        let response = match (req.method().clone(), path.as_str()) {
            (Method::POST, "/v1/visitor/session") => self.session(req, &origin, address).await,
            (Method::POST, "/v1/visitor/messages") => self.messages(req, &origin, address).await,
            (Method::GET, "/v1/visitor/events") => self.events(req, &origin).await,
            (Method::GET, "/v1/visitor/history") => self.history(req, &origin).await,
            _ => not_found(),
        };
        // Only a page some peko lists may read an answer; to any other
        // page the refusal is opaque as well as empty.
        if self.host.origin_known(&origin).await {
            with_cors(response, &origin)
        } else {
            response
        }
    }

    async fn preflight(&self, origin: &str) -> Response<DoorBody> {
        if !self.host.origin_known(origin).await {
            return not_found();
        }
        let mut response = Response::new(Full::new(Bytes::new()).boxed());
        *response.status_mut() = StatusCode::NO_CONTENT;
        let headers = response.headers_mut();
        headers.insert(
            hyper::header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("GET, POST"),
        );
        headers.insert(
            hyper::header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("authorization, content-type"),
        );
        headers.insert(
            hyper::header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("600"),
        );
        with_cors(response, origin)
    }

    /// The visitor and peko a request's token names, when the token is
    /// ours, the peko is still on the door, and the page is one it lists.
    async fn visitor<B>(&self, req: &Request<B>, origin: &str) -> Option<(Claims, OpenPeko)> {
        let claims = self.key.verify(bearer(req)?, Utc::now().timestamp())?;
        let peko = self.host.peko_by_id(&claims.peko).await?;
        // A named visitor's token holds only while the peko still takes
        // the business's word for who its visitors are.
        if claims.until.is_some() && !claims.hub && peko.site.identity_keys.is_empty() {
            return None;
        }
        // D11: an anonymous visitor's token holds only while the peko
        // still talks to visitors no one names.
        if claims.until.is_none() && !peko.site.anonymous {
            return None;
        }
        peko.site.allows(origin).then_some((claims, peko))
    }

    async fn json_body(req: Request<Incoming>) -> Result<serde_json::Value, Response<DoorBody>> {
        if media_type(req.headers().get(CONTENT_TYPE)).as_deref() != Some("application/json") {
            return Err(refuse(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "the body must be application/json",
            ));
        }
        let body = http_body_util::Limited::new(req.into_body(), BODY_MAX)
            .collect()
            .await
            .map_err(|_| refuse(StatusCode::PAYLOAD_TOO_LARGE, "the request is too large"))?
            .to_bytes();
        serde_json::from_slice(&body)
            .map_err(|_| refuse(StatusCode::BAD_REQUEST, "the body is not JSON"))
    }

    /// `POST /v1/visitor/session`.
    async fn session(
        &self,
        req: Request<Incoming>,
        origin: &str,
        address: IpAddr,
    ) -> Response<DoorBody> {
        let now = Utc::now().timestamp();
        let returning = bearer(&req).and_then(|token| self.key.verify(token, now));
        let body = match Self::json_body(req).await {
            Ok(body) => body,
            Err(refusal) => return refusal,
        };
        let Some(name) = body.get("peko").and_then(|p| p.as_str()) else {
            return not_found();
        };
        let Some(peko) = self.host.peko_named(name.trim()).await else {
            return not_found();
        };
        if !peko.site.allows(origin) {
            return not_found();
        }
        let given = clean_name(body.get("name").and_then(|n| n.as_str()));
        // The business's backend may name the visitor: a token it signed
        // with a key the peko's `identity_key` lists. Without one, the
        // visitor is anonymous, whatever token they hold.
        let identity = match body.get("identity").and_then(|i| i.as_str()) {
            None => None,
            Some(token) => {
                match web_visitors::verify_identity(
                    token,
                    &peko.site.identity_keys,
                    &peko.name,
                    now,
                ) {
                    Ok(identity) => Some(identity),
                    Err(reason) => return refuse(StatusCode::UNAUTHORIZED, reason),
                }
            }
        };
        // D10: PekoHub may name them instead, as one of its accounts.
        let hub_person = match body.get("hub_identity").and_then(|i| i.as_str()) {
            None => None,
            Some(_) if identity.is_some() => {
                return refuse(
                    StatusCode::BAD_REQUEST,
                    "send one of `identity` and `hub_identity`",
                )
            }
            Some(token) => match self.host.hub_person(token, &peko).await {
                Ok(person) => Some(person),
                Err(reason) => return refuse(StatusCode::UNAUTHORIZED, reason),
            },
        };
        let hub = hub_person.is_some();
        let identity = identity.or(hub_person);
        let returning = returning.filter(|c| c.peko == peko.id);
        // D11: no one names this visitor, and the peko talks only to
        // those someone names. Nothing is counted and no model is reached.
        if identity.is_none() && !peko.site.anonymous {
            return sign_in_first();
        }
        let claims = match (identity, returning) {
            // Not counted as a new visitor: the business vouches for its
            // customer, a stranger cannot make up such a token, and the
            // widget opens a session on each page they load. Their
            // messages keep the door's rate.
            (Some(identity), _) => Claims {
                peko: peko.id.clone(),
                visitor: identity.id,
                name: clean_name(identity.name.as_deref()).or(given),
                issued: now,
                until: Some(identity.until),
                hub,
            },
            // The same anonymous visitor, back: a fresh token, nothing
            // counted. A named visitor's token is not renewed without the
            // business's word: the page that named them is gone.
            (None, Some(old)) if old.until.is_none() => Claims {
                name: given.or(old.name),
                issued: now,
                ..old
            },
            (None, _) => {
                if !self.rates.admit(
                    address,
                    Counted::NewSession,
                    self.new_per_hour,
                    Duration::from_hours(1),
                ) {
                    return too_fast();
                }
                if let Err(limit) = self.host.admit_new_visitor(&peko) {
                    return limited(limit);
                }
                Claims {
                    peko: peko.id.clone(),
                    visitor: new_visitor_id(),
                    name: given,
                    issued: now,
                    until: None,
                    hub: false,
                }
            }
        };
        json_response(
            StatusCode::OK,
            serde_json::json!({
                "token": self.key.sign(&claims),
                "visitor": claims.visitor,
                "identified": claims.until.is_some(),
                "account": claims.hub,
                "peko": { "name": peko.shown },
                "greeting": peko.site.greeting,
            })
            .to_string(),
        )
    }

    /// `POST /v1/visitor/messages`.
    async fn messages(
        &self,
        req: Request<Incoming>,
        origin: &str,
        address: IpAddr,
    ) -> Response<DoorBody> {
        let Some((claims, peko)) = self.visitor(&req, origin).await else {
            return refuse(StatusCode::UNAUTHORIZED, "start a session first");
        };
        let body = match Self::json_body(req).await {
            Ok(body) => body,
            Err(refusal) => return refusal,
        };
        let text = body
            .get("text")
            .and_then(|t| t.as_str())
            .map(str::trim)
            .unwrap_or_default();
        if text.is_empty() {
            return refuse(StatusCode::BAD_REQUEST, "the message is empty");
        }
        if text.chars().count() > MESSAGE_MAX_CHARS {
            return refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                &format!("a message is at most {MESSAGE_MAX_CHARS} characters"),
            );
        }
        let answers = match body.get("answers") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => match serde_json::from_value(value.clone()) {
                Ok(answers) => Some(answers),
                Err(_) => return refuse(StatusCode::BAD_REQUEST, "`answers` is not understood"),
            },
        };
        let reply_to = body
            .get("reply_to")
            .and_then(|r| r.as_str())
            .map(str::to_string);
        if !self.rates.admit(
            address,
            Counted::Message,
            self.messages_per_minute,
            Duration::from_mins(1),
        ) {
            return too_fast();
        }
        if let Err(limit) = self.host.admit_spend(&peko) {
            return limited(limit);
        }
        let request = RequestPacket::PrincipalSendStream {
            request_id: 1,
            name: peko.name.clone(),
            message: text.to_string(),
            override_model: None,
            attachments: Vec::new(),
            send_as: Some(SendAs {
                actor: claims.address(),
                name: claims.name.clone(),
            }),
            answers,
            reply_to,
            about: None,
        };
        let (tx, mut rx) = mpsc::channel(super::SINK_DEPTH);
        let host = Arc::clone(&self.host);
        let visitor = claims.visitor.clone();
        // D10: the send handler takes a PekoHub account in `send_as` only
        // from the door, and only the one the door checked.
        let vouched = claims.hub.then(|| claims.address());
        tokio::spawn(web_visitors::HUB_PERSON.scope(vouched, async move {
            if let Err(e) = host.call(request, HttpSink { tx }).await {
                warn!("visitor door: the send of {visitor} failed: {e:#}");
            }
        }));
        // A refusal comes before anything is posted. Anything else, or
        // silence, means the message is in the conversation; the reply
        // reaches the visitor on their event stream.
        let refusal = tokio::time::timeout(SEND_REFUSAL_WAIT, async {
            while let Some(packet) = rx.recv().await {
                match serde_json::from_slice::<ResponsePacket>(&packet) {
                    Ok(ResponsePacket::Heartbeat { .. }) => {}
                    // A message that came while the peko was answering is in
                    // the conversation and waits its turn: that is not a refusal.
                    Ok(ResponsePacket::Error { message, .. })
                        if message.starts_with("[queued]") =>
                    {
                        return None
                    }
                    Ok(ResponsePacket::Done {
                        success: false,
                        error: Some(error),
                        ..
                    }) if error.starts_with("[queued]") => return None,
                    Ok(ResponsePacket::Error { message, .. }) => return Some(message),
                    Ok(ResponsePacket::Done {
                        success: false,
                        error,
                        ..
                    }) => return Some(error.unwrap_or_default()),
                    _ => return None,
                }
            }
            None
        })
        .await
        .unwrap_or(None);
        // The turn goes on whether or not anyone reads its packets.
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        match refusal {
            Some(reason) => {
                debug!("visitor door: a message was refused: {reason}");
                refuse(StatusCode::CONFLICT, "the message could not be sent")
            }
            None => json_response(StatusCode::ACCEPTED, r#"{"accepted":true}"#),
        }
    }

    /// One request whose answer is one packet.
    async fn ask(&self, request: RequestPacket) -> Option<ResponsePacket> {
        let (tx, mut rx) = mpsc::channel(super::SINK_DEPTH);
        let host = Arc::clone(&self.host);
        let task = tokio::spawn(async move { host.call(request, HttpSink { tx }).await });
        let mut answer = None;
        while let Some(packet) = rx.recv().await {
            match serde_json::from_slice::<ResponsePacket>(&packet) {
                Ok(ResponsePacket::Heartbeat { .. }) | Err(_) => {}
                Ok(packet) => {
                    answer = Some(packet);
                    break;
                }
            }
        }
        drop(rx);
        let _ = task.await;
        answer
    }

    /// `GET /v1/visitor/history?before=<cursor>&limit=<n>`.
    async fn history(&self, req: Request<Incoming>, origin: &str) -> Response<DoorBody> {
        let Some((claims, peko)) = self.visitor(&req, origin).await else {
            return refuse(StatusCode::UNAUTHORIZED, "start a session first");
        };
        let before = query(req.uri().query(), "before");
        let limit = query(req.uri().query(), "limit")
            .and_then(|l| l.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 100);
        let me = claims.actor();
        let answer = self
            .ask(RequestPacket::PrincipalLog {
                request_id: 1,
                name: peko.name.clone(),
                peer: Some(me.clone()),
                limit: Some(limit),
                since_secs: None,
                cursor: before,
                query: None,
                author: None,
            })
            .await;
        match answer {
            Some(ResponsePacket::PrincipalLog {
                messages,
                next_cursor,
                has_more,
                ..
            }) => json_response(
                StatusCode::OK,
                serde_json::json!({
                    "messages": messages.iter().map(|m| shown(m, &me)).collect::<Vec<_>>(),
                    "before": next_cursor,
                    "more": has_more,
                })
                .to_string(),
            ),
            // No conversation yet reads as an empty one.
            _ => json_response(
                StatusCode::OK,
                r#"{"messages":[],"before":null,"more":false}"#,
            ),
        }
    }

    /// `GET /v1/visitor/events?after=<message id>`.
    async fn events(&self, req: Request<Incoming>, origin: &str) -> Response<DoorBody> {
        let Some((claims, peko)) = self.visitor(&req, origin).await else {
            return refuse(StatusCode::UNAUTHORIZED, "start a session first");
        };
        let after = query(req.uri().query(), "after").filter(|a| !a.is_empty());
        let (out, rx) = mpsc::channel::<Bytes>(super::SINK_DEPTH);
        let host = Arc::clone(&self.host);
        // A visitor has a few tabs, not hundreds of streams: each one is
        // a task and a replay of the conversation.
        let Some(open) = OpenStream::take(&self.streams, &claims.address()) else {
            return json_response(
                StatusCode::TOO_MANY_REQUESTS,
                serde_json::json!({ "error": "too many open connections", "limit": "streams" })
                    .to_string(),
            );
        };
        tokio::spawn(async move {
            let _open = open;
            run_events(host, peko, claims, after, out).await;
        });
        let frames = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv()
                .await
                .map(|bytes| (Ok::<_, Infallible>(Frame::data(bytes)), rx))
        });
        let mut response = Response::new(BodyExt::boxed(StreamBody::new(frames)));
        let headers = response.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        headers.insert(
            hyper::header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache"),
        );
        // A proxy must pass each event on as it comes.
        headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
        response
    }
}

/// Event streams one visitor may have open at once.
pub(crate) const MAX_STREAMS_PER_VISITOR: usize = 6;

/// One open event stream, counted until it is dropped.
struct OpenStream {
    streams: Arc<Mutex<HashMap<String, usize>>>,
    visitor: String,
}

impl OpenStream {
    fn take(streams: &Arc<Mutex<HashMap<String, usize>>>, visitor: &str) -> Option<Self> {
        let mut open = streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = open.entry(visitor.to_string()).or_insert(0);
        if *count >= MAX_STREAMS_PER_VISITOR {
            return None;
        }
        *count += 1;
        Some(Self {
            streams: Arc::clone(streams),
            visitor: visitor.to_string(),
        })
    }
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        let mut open = self
            .streams
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = open.get_mut(&self.visitor) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open.remove(&self.visitor);
            }
        }
    }
}

fn widget() -> Response<DoorBody> {
    let mut response = Response::new(Full::new(Bytes::from_static(WIDGET_JS.as_bytes())).boxed());
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    headers.insert(
        hyper::header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=300"),
    );
    response
}

fn visitor_actor(id: &str) -> ActorRef {
    ActorRef::Visitor(peko_subject::Route::local(id))
}

/// A post as a visitor's page gets it: no address, no path on this
/// computer, nothing about anyone else.
fn shown(message: &PrincipalLogMessage, me: &ActorRef) -> serde_json::Value {
    let mine = message.sender.canonical_address() == me.canonical_address();
    let mut out = serde_json::json!({
        "id": message.msg_id.clone().unwrap_or_else(|| message.id.clone()),
        "from": if mine { "you" } else { "peko" },
        "text": message.text,
        "at": message.timestamp.to_rfc3339(),
    });
    let object = out.as_object_mut().expect("an object");
    if !mine {
        if let Some(name) = &message.sender_name {
            object.insert("name".into(), name.clone().into());
        }
    }
    if !message.options.is_empty() {
        object.insert("options".into(), message.options.clone().into());
    }
    if let Some(ask) = &message.ask {
        object.insert(
            "ask".into(),
            serde_json::json!({ "questions": ask.questions }),
        );
    }
    if let Some(answers) = &message.answers {
        if let Ok(value) = serde_json::to_value(answers) {
            object.insert("answers".into(), value);
        }
    }
    if let Some(reply_to) = &message.reply_to {
        object.insert("reply_to".into(), reply_to.clone().into());
    }
    // ADR-148: the page draws the runtime's notice as a notice, not as
    // the peko's bubble.
    if let Some(notice) = &message.notice {
        object.insert("notice".into(), serde_json::json!(notice));
    }
    if !message.attachments.is_empty() {
        let files: Vec<_> = message
            .attachments
            .iter()
            .map(|a| serde_json::json!({ "name": a.name, "size": a.size }))
            .collect();
        object.insert("files".into(), files.into());
    }
    out
}

fn sse(event: &str, data: &serde_json::Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

/// The conversation's channel, and its last run's failure when that run
/// failed (ADR-089 D5). `None` while the visitor has no conversation yet.
async fn look(
    host: &Arc<dyn VisitorHost>,
    peko: &OpenPeko,
    me: &ActorRef,
) -> Option<(String, Option<crate::ipc::packet::RunFailureInfo>)> {
    let (tx, mut rx) = mpsc::channel(super::SINK_DEPTH);
    let request = RequestPacket::PrincipalLog {
        request_id: 1,
        name: peko.name.clone(),
        peer: Some(me.clone()),
        limit: Some(1),
        since_secs: None,
        cursor: None,
        query: None,
        author: None,
    };
    let host = Arc::clone(host);
    let task = tokio::spawn(async move { host.call(request, HttpSink { tx }).await });
    let mut found = None;
    while let Some(packet) = rx.recv().await {
        if let Ok(ResponsePacket::PrincipalLog {
            channel: Some(channel),
            run_failure,
            ..
        }) = serde_json::from_slice::<ResponsePacket>(&packet)
        {
            found = Some((channel.as_str().to_string(), run_failure));
        }
    }
    let _ = task.await;
    found
}

/// Feed one visitor's event stream until their page goes away: what is
/// posted in the conversation (first what they missed since `after`),
/// and who is answering.
async fn run_events(
    host: Arc<dyn VisitorHost>,
    peko: OpenPeko,
    claims: Claims,
    after: Option<String>,
    out: mpsc::Sender<Bytes>,
) {
    let me = claims.actor();
    let mut tick = tokio::time::interval(EVENTS_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut ticks = 0u32;

    // A conversation exists from the visitor's first message. Until then
    // there is nothing to follow; keep the stream open and look again.
    let channel = loop {
        let probe = look(&host, &peko, &me).await.map(|(channel, _)| channel);
        if let Some(channel) = probe {
            break channel;
        }
        for _ in 0..2 {
            tick.tick().await;
        }
        if out
            .send(Bytes::from_static(b": waiting\n\n"))
            .await
            .is_err()
        {
            return;
        }
    };

    let (tx, mut posts) = mpsc::channel(super::SINK_DEPTH);
    let watch = RequestPacket::PrincipalLogWatch {
        request_id: 1,
        name: peko.name.clone(),
        peer: Some(me.clone()),
        since_cursor: None,
    };
    let watcher = {
        let host = Arc::clone(&host);
        tokio::spawn(async move { host.call(watch, HttpSink { tx }).await })
    };
    // The watch replays the conversation from its start, then goes live.
    // Hold back what the page already has: everything up to `after`.
    let mut caught_up = after.is_none();
    let mut held: Vec<Bytes> = Vec::new();
    let mut phase: Option<String> = None;
    // The failure the page was last told of, by when it happened.
    let mut told: Option<String> = None;
    // Whether the conversation's last post is the visitor's.
    let mut awaiting = false;
    loop {
        tokio::select! {
            packet = posts.recv() => {
                let Some(packet) = packet else { break };
                let Ok(ResponsePacket::PrincipalLogAppended { message, .. }) =
                    serde_json::from_slice::<ResponsePacket>(&packet)
                else {
                    continue;
                };
                // The visitor wrote last: a reply is owed, and a failure
                // would leave them waiting.
                awaiting = message.sender.canonical_address() == me.canonical_address();
                let event = sse("post", &shown(&message, &me));
                if caught_up {
                    if out.send(event).await.is_err() {
                        break;
                    }
                    continue;
                }
                // A replayed row is `chan_<line>`; the first live row
                // ends the replay.
                if !message.id.starts_with("chan_") {
                    // `after` was not in the conversation: the page is
                    // behind by all of it.
                    caught_up = true;
                    held.push(event);
                    let mut gone = false;
                    for event in held.drain(..) {
                        if out.send(event).await.is_err() {
                            gone = true;
                            break;
                        }
                    }
                    if gone {
                        break;
                    }
                    continue;
                }
                if message.msg_id.as_deref() == after.as_deref() {
                    caught_up = true;
                    held.clear();
                } else {
                    held.push(event);
                }
            }
            _ = tick.tick() => {
                let now = host.answering(&channel);
                if now != phase {
                    phase = now;
                    let event = sse("activity", &serde_json::json!({ "phase": phase }));
                    if out.send(event).await.is_err() {
                        break;
                    }
                }
                // A turn that ended by failing posts nothing (ADR-089), so
                // the page would wait for a reply that is not coming. While
                // a reply is owed and no turn is running, look whether the
                // last one failed. The page is told that much and no more:
                // not what failed, only whether the peko will try again by
                // itself. A turn can fail faster than this stream sees it
                // start, so this does not wait for the status to change.
                if awaiting && phase.is_none() && ticks % FAILURE_LOOK_TICKS == 0 {
                    let failure = look(&host, &peko, &me).await.and_then(|(_, f)| f);
                    if let Some(failure) = failure.filter(|f| told.as_ref() != Some(&f.at)) {
                        told = Some(failure.at.clone());
                        let event = sse(
                            "failed",
                            &serde_json::json!({ "retrying": failure.next_attempt_at.is_some() }),
                        );
                        if out.send(event).await.is_err() {
                            break;
                        }
                    }
                }
                ticks += 1;
                if ticks % KEEPALIVE_TICKS == 0
                    && out.send(Bytes::from_static(b": still here\n\n")).await.is_err()
                {
                    break;
                }
                if out.is_closed() {
                    break;
                }
            }
        }
    }
    watcher.abort();
}

// ---------------------------------------------------------------------------
// The engine side
// ---------------------------------------------------------------------------

async fn open_peko(principal: &Arc<crate::principal::Principal>) -> Option<OpenPeko> {
    let site = Site::load(&principal.workspace_path)?;
    let name = principal.name().await;
    Some(OpenPeko {
        id: principal.id.0.clone(),
        shown: principal
            .display_name()
            .await
            .unwrap_or_else(|| name.clone()),
        name,
        site,
    })
}

#[async_trait]
impl VisitorHost for crate::daemon::state::AppState {
    async fn peko_named(&self, name: &str) -> Option<OpenPeko> {
        let principal = self.principal_manager().get_by_name(name).await?;
        open_peko(&principal).await
    }

    async fn peko_by_id(&self, id: &str) -> Option<OpenPeko> {
        let principal = self
            .principal_manager()
            .get(peko_subject::PrincipalId(id.to_string()))
            .await?;
        open_peko(&principal).await
    }

    async fn origin_known(&self, origin: &str) -> bool {
        for principal in self.principal_manager().list_all().await {
            if Site::load(&principal.workspace_path).is_some_and(|site| site.allows(origin)) {
                return true;
            }
        }
        false
    }

    async fn hub_person(&self, token: &str, peko: &OpenPeko) -> Result<Identity, &'static str> {
        const BAD: &str = "the PekoHub token is not one this peko accepts";
        let Some(validator) = self.jwt_validator() else {
            return Err("this peko's computer is not signed in to PekoHub");
        };
        // Signed by the PekoHub this computer is signed in to, for this
        // computer, and not expired.
        let token = validator.validate(token.trim()).await.map_err(|_| BAD)?;
        let account = self.principal_manager().local_account().await;
        web_visitors::hub_person(
            &token,
            &peko.name,
            account.as_deref(),
            Utc::now().timestamp(),
        )
    }

    fn admit_new_visitor(&self, peko: &OpenPeko) -> Result<(), Limit> {
        web_visitors::admit_new_visitor(&peko.id, &peko.site, Utc::now())
    }

    fn admit_spend(&self, peko: &OpenPeko) -> Result<(), Limit> {
        web_visitors::admit_spend(
            self.principal_manager().usage_log(),
            &peko.id,
            &peko.site,
            Utc::now(),
        )
    }

    async fn call(&self, request: RequestPacket, sink: HttpSink) -> anyhow::Result<()> {
        // The door is the bridge ADR-113 D7 speaks of: it asks as this
        // computer's owner, and names the visitor in `send_as` or `peer`.
        let caller = peko_auth::caller::CallerContext::local();
        Box::pin(crate::ipc::handlers::RequestDispatcher::dispatch(
            self.clone(),
            request,
            &caller,
            &sink,
            &crate::ipc::server::PeerAddr::Ip(SocketAddr::from(([127, 0, 0, 1], 0))),
        ))
        .await
    }

    fn answering(&self, channel: &str) -> Option<String> {
        let board = self.channel_port().answering()?;
        board
            .local()
            .into_iter()
            .find(|entry| entry.channel == channel)
            .and_then(|entry| {
                serde_json::to_value(entry.phase)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
            })
    }
}

/// Start the visitor door from the engine's `[network]` config, if it
/// is on.
pub(crate) async fn start_for(
    state: &crate::daemon::state::AppState,
    config: Option<VisitorDoorConfig>,
    runtime_dir: &std::path::Path,
) -> anyhow::Result<Option<tokio::task::JoinHandle<()>>> {
    let Some(config) = config else {
        return Ok(None);
    };
    let key = TokenKey::load_or_create(runtime_dir)
        .map_err(|e| anyhow::anyhow!("[network] visitors: could not keep the token key: {e}"))?;
    let host: Arc<dyn VisitorHost> = Arc::new(state.clone());
    let named = config.hosts.first().cloned();
    let (bound, handle) = start(host, config, key, state.subscribe_shutdown()).await?;
    // What a page calls the door by: its public name, behind a proxy
    // that serves it over TLS, or its own address on this computer.
    web_visitors::door_is_at(match named {
        Some(host) => format!("https://{host}"),
        None => format!("http://{bound}"),
    });
    Ok(Some(handle))
}

#[cfg(test)]
#[path = "visitors_tests.rs"]
mod tests;
