//! Following the computer's network as it changes.
//!
//! People turn a VPN on, join another Wi-Fi, start Tailscale or switch a
//! system proxy on while the engine runs. The engine must then use the
//! new way out at once, without a restart. Found 2026-12-15: a Mac whose
//! engine started with its VPN off kept its peko's turn waiting on the
//! blocked route long after the VPN came on — each attempt sat out its
//! full timeout — and the peko answered only after a restart.
//!
//! [`start`] looks every [`POLL`] at the two places such a change shows
//! up: the address this computer would send from to reach the internet
//! (another network, a VPN or a Tailscale exit node changes it), and the
//! proxy it is told to use (Windows and macOS settings, or the `*_PROXY`
//! variables). Each change bumps a generation:
//!
//! - [`unless_changed`] gives up on a request still waiting for its
//!   answer when the network changes, so its retry goes the new way;
//! - [`changed_since`] wakes whatever waits for the network to come back
//!   (a retry's backoff, parked runs, the PekoHub tunnel);
//! - clients from [`client_builder`] ask for the current proxy each time
//!   they connect, instead of keeping the one they were built with.
//!
//! Nothing watches until the engine calls [`start`]; elsewhere (the CLI,
//! tests) the generation never moves and these helpers change nothing.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use hyper_util::client::proxy::matcher::Matcher;
use tokio::sync::watch;

/// How often [`start`]'s task looks at the network.
pub const POLL: Duration = Duration::from_secs(2);

/// Where the route out is read from: public resolvers, asked nothing — a
/// connected UDP socket sends no packet, it only picks its source.
const ROUTE_V4: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 53);
const ROUTE_V6: SocketAddr = SocketAddr::new(
    IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)),
    53,
);

/// What the proxy settings are read through: what they say for these.
const PROXY_PROBES: [&str; 2] = ["http://example.com/", "https://example.com/"];

/// The network as far as reaching the internet goes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Fingerprint {
    /// The address IPv4 traffic to the internet leaves from.
    v4: Option<IpAddr>,
    /// The /64 IPv6 traffic leaves from: the network, not the address,
    /// which the OS rotates for privacy without anything changing.
    v6: Option<IpAddr>,
    /// The proxy each of [`PROXY_PROBES`] goes through.
    proxies: Vec<Option<String>>,
}

struct State {
    proxies: RwLock<Arc<Matcher>>,
}

fn state() -> &'static State {
    static STATE: OnceLock<State> = OnceLock::new();
    STATE.get_or_init(|| State {
        // Tests never take this computer's own proxy settings.
        proxies: RwLock::new(Arc::new(if cfg!(test) {
            Matcher::builder().build()
        } else {
            Matcher::from_system()
        })),
    })
}

/// Start watching the network (once per process; later calls do
/// nothing). Needs a Tokio runtime; without one it does nothing.
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if STARTED.set(()).is_err() {
        return;
    }
    runtime.spawn(async {
        let mut last: Option<Fingerprint> = None;
        loop {
            if let Ok((now, proxies)) = tokio::task::spawn_blocking(look).await {
                *state()
                    .proxies
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(proxies);
                if let Some(before) = last.as_ref().filter(|before| **before != now) {
                    tracing::info!(
                        before = ?before,
                        now = ?now,
                        "the network changed; using the new way out"
                    );
                    bump();
                }
                last = Some(now);
            }
            tokio::time::sleep(POLL).await;
        }
    });
}

/// Read the network as it is now, and the proxy settings.
fn look() -> (Fingerprint, Matcher) {
    let proxies = Matcher::from_system();
    let fingerprint = Fingerprint {
        v4: route_from(ROUTE_V4),
        v6: route_from(ROUTE_V6).map(network_of),
        proxies: PROXY_PROBES
            .iter()
            .map(|probe| {
                let uri: http::Uri = probe.parse().ok()?;
                proxies.intercept(&uri).map(|i| i.uri().to_string())
            })
            .collect(),
    };
    (fingerprint, proxies)
}

/// The address traffic to `target` would leave from, if there is a route.
fn route_from(target: SocketAddr) -> Option<IpAddr> {
    let any: SocketAddr = if target.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let socket = UdpSocket::bind(any).ok()?;
    socket.connect(target).ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// An IPv6 address's /64; anything else unchanged.
fn network_of(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

/// The generation's channel. Tests each get their own (a
/// `#[tokio::test]` runs on its own thread), so one test's change of
/// network does not cut another's waits short.
fn generations() -> &'static watch::Sender<u64> {
    #[cfg(test)]
    {
        thread_local! {
            static OWN: &'static watch::Sender<u64> = Box::leak(Box::new(watch::channel(0).0));
        }
        OWN.with(|own| *own)
    }
    #[cfg(not(test))]
    {
        static GENERATIONS: OnceLock<watch::Sender<u64>> = OnceLock::new();
        GENERATIONS.get_or_init(|| watch::channel(0).0)
    }
}

fn bump() {
    generations().send_modify(|generation| *generation += 1);
}

/// Something else heard the network change (the OS's own events): count
/// it, so everything following the network acts at once.
pub fn note_change() {
    bump();
}

/// How many times the network has changed since [`start`].
#[must_use]
pub fn generation() -> u64 {
    *generations().borrow()
}

/// Resolves once the network has changed since `generation`.
pub async fn changed_since(generation: u64) {
    let mut changes = generations().subscribe();
    // The sender lives in a static, so this never ends in an error.
    let _ = changes.wait_for(|now| *now != generation).await;
}

/// `request` gave up on because the network changed while it waited.
#[derive(Debug, thiserror::Error)]
#[error("the network changed before an answer came; trying again the new way")]
pub struct NetworkChanged;

/// Run `request` unless the network changes first. A request waiting
/// for its answer when the computer changes network is going the old
/// way, which may lead nowhere now: its caller tries again instead.
pub async fn unless_changed<F: std::future::Future>(
    request: F,
) -> Result<F::Output, NetworkChanged> {
    let at = generation();
    tokio::select! {
        biased;
        out = request => Ok(out),
        () = changed_since(at) => Err(NetworkChanged),
    }
}

/// The proxy a connection to `url` goes through now, if any.
#[must_use]
pub fn proxy_for(url: &reqwest::Url) -> Option<reqwest::Url> {
    let proxies = Arc::clone(
        &state()
            .proxies
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    proxy_with(&proxies, url)
}

fn proxy_with(proxies: &Matcher, url: &reqwest::Url) -> Option<reqwest::Url> {
    let uri: http::Uri = url.as_str().parse().ok()?;
    let intercept = proxies.intercept(&uri)?;
    let mut proxy = reqwest::Url::parse(&intercept.uri().to_string()).ok()?;
    // reqwest here speaks to HTTP proxies only; anything else goes direct.
    if !matches!(proxy.scheme(), "http" | "https") {
        return None;
    }
    if let Some((user, password)) = credentials(&intercept) {
        let _ = proxy.set_username(&user);
        let _ = proxy.set_password(Some(&password));
    }
    Some(proxy)
}

/// The proxy's user and password: hyper-util keeps an HTTP proxy's as
/// the `Basic` header it would send.
fn credentials(
    intercept: &hyper_util::client::proxy::matcher::Intercept,
) -> Option<(String, String)> {
    use base64::Engine as _;
    if let Some((user, password)) = intercept.raw_auth() {
        return Some((user.to_string(), password.to_string()));
    }
    let header = intercept.basic_auth()?.to_str().ok()?;
    let encoded = header.strip_prefix("Basic ")?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let (user, password) = String::from_utf8(decoded)
        .ok()?
        .split_once(':')
        .map(|(u, p)| (u.to_string(), p.to_string()))?;
    Some((user, password))
}

/// A client builder whose connections take the proxy in force when
/// they are made, so a proxy switched on or off later is followed.
pub fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder().proxy(reqwest::Proxy::custom(proxy_for))
}

#[cfg(test)]
pub(crate) fn bump_for_test() {
    bump();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_proxy_is_used_with_its_credentials() {
        let proxies = Matcher::builder()
            .http("http://user:secret@127.0.0.1:3128")
            .https("http://user:secret@127.0.0.1:3128")
            .no("localhost")
            .build();
        let proxy = proxy_with(&proxies, &"https://chatgpt.com/x".parse().unwrap()).unwrap();
        assert_eq!(proxy.host_str(), Some("127.0.0.1"));
        assert_eq!(proxy.port(), Some(3128));
        assert_eq!(
            (proxy.username(), proxy.password()),
            ("user", Some("secret"))
        );
        assert_eq!(
            proxy_with(&proxies, &"http://localhost:1/".parse().unwrap()),
            None
        );
    }

    #[test]
    fn no_proxy_settings_go_direct() {
        let proxies = Matcher::builder().build();
        assert_eq!(
            proxy_with(&proxies, &"https://chatgpt.com/".parse().unwrap()),
            None
        );
    }

    #[test]
    fn ipv6_privacy_addresses_are_one_network() {
        let a: IpAddr = "2408:8207:1:2:aaaa:bbbb:cccc:dddd".parse().unwrap();
        let b: IpAddr = "2408:8207:1:2:1111:2222:3333:4444".parse().unwrap();
        let other: IpAddr = "2408:8207:1:3:1111:2222:3333:4444".parse().unwrap();
        assert_eq!(network_of(a), network_of(b));
        assert_ne!(network_of(a), network_of(other));
        let v4: IpAddr = "192.168.1.5".parse().unwrap();
        assert_eq!(network_of(v4), v4);
    }

    #[tokio::test]
    async fn a_request_waiting_when_the_network_changes_gives_up() {
        let waiting = tokio::spawn(unless_changed(std::future::pending::<()>()));
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        bump_for_test();
        let outcome = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("gave up")
            .unwrap();
        assert!(outcome.is_err());
        // A request that answers is not disturbed.
        assert_eq!(unless_changed(async { 7 }).await.unwrap(), 7);
    }
}
