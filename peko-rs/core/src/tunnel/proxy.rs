//! The way to PekoHub for the tunnel: straight, or through the proxy the
//! runtime's HTTP already uses.
//!
//! Runtime HTTP (`reqwest` with `system-proxy`) follows `HTTPS_PROXY`,
//! `ALL_PROXY` and `NO_PROXY`, and on Windows the user's proxy settings.
//! The tunnel's WebSocket did not: it always went straight to PekoHub.
//! Behind a proxy that is the only way out, or the only good one, the
//! tunnel then failed or crawled while everything else worked (found
//! 2026-12-14: a computer whose direct connections to PekoHub mostly
//! timed out kept losing its tunnel; through its proxy the same requests
//! took under a second). The tunnel now asks the same rules, from the
//! same matcher reqwest uses, and goes through an HTTP proxy with
//! `CONNECT`.

use http::header::HeaderValue;
use hyper_util::client::proxy::matcher::Matcher;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::client::TunnelError;

/// Longest proxy answer to a `CONNECT` read before giving up on it.
const MAX_CONNECT_RESPONSE: usize = 8 * 1024;

/// Which proxy rules the tunnel follows.
pub(crate) enum ProxyRules {
    /// The environment and the system, read again on each connection,
    /// so turning a proxy on or off is followed without a restart.
    System,
    /// Fixed rules (tests).
    #[cfg_attr(not(test), allow(dead_code))]
    Fixed(Matcher),
}

impl ProxyRules {
    /// The way to `hub`.
    pub(crate) fn route(&self, hub: &url::Url) -> Route {
        match self {
            Self::System => route_with(&Matcher::from_system(), hub),
            Self::Fixed(matcher) => route_with(matcher, hub),
        }
    }
}

/// How the tunnel reaches PekoHub.
#[derive(Debug, PartialEq)]
pub(crate) enum Route {
    Direct,
    /// Through an HTTP proxy at `proxy` (`host:port`), with `CONNECT`.
    HttpConnect {
        proxy: String,
        auth: Option<HeaderValue>,
    },
    /// A proxy is configured the tunnel cannot use (SOCKS, a TLS proxy);
    /// the tunnel goes straight, and says so.
    Unsupported {
        proxy: String,
    },
}

/// The way `matcher` gives for `hub`. A `wss://` hub is matched as
/// `https://`, a `ws://` one as `http://`.
fn route_with(matcher: &Matcher, hub: &url::Url) -> Route {
    let scheme = match hub.scheme() {
        "wss" => "https",
        "ws" => "http",
        _ => return Route::Direct,
    };
    let Some(host) = hub.host_str() else {
        return Route::Direct;
    };
    let authority = match hub.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let Ok(dst) = format!("{scheme}://{authority}/").parse::<http::Uri>() else {
        return Route::Direct;
    };
    let Some(intercept) = matcher.intercept(&dst) else {
        return Route::Direct;
    };
    let uri = intercept.uri();
    let Some(proxy_host) = uri.host() else {
        return Route::Direct;
    };
    match uri.scheme_str() {
        Some("http") | None => Route::HttpConnect {
            proxy: format!("{proxy_host}:{}", uri.port_u16().unwrap_or(80)),
            auth: intercept.basic_auth().cloned(),
        },
        Some(other) => Route::Unsupported {
            proxy: format!(
                "{other}://{proxy_host}{}",
                uri.port_u16().map(|p| format!(":{p}")).unwrap_or_default()
            ),
        },
    }
}

/// Open a connection to `host:port` through the HTTP proxy at `proxy`.
/// What comes back is a plain byte stream to PekoHub; TLS and the
/// WebSocket run over it as over a direct connection.
pub(crate) async fn connect_through(
    proxy: &str,
    auth: Option<&HeaderValue>,
    host: &str,
    port: u16,
) -> Result<TcpStream, TunnelError> {
    let mut stream = TcpStream::connect(proxy)
        .await
        .map_err(|e| TunnelError::Proxy(format!("could not reach the proxy at {proxy}: {e}")))?;

    let mut request = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some(auth) = auth {
        if let Ok(value) = auth.to_str() {
            request.push_str(&format!("Proxy-Authorization: {value}\r\n"));
        }
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.map_err(|e| {
        TunnelError::Proxy(format!("the proxy at {proxy} closed the connection: {e}"))
    })?;

    // Read the answer up to its blank line, one byte at a time: nothing
    // after it may be taken from the stream, it belongs to TLS.
    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_CONNECT_RESPONSE {
            return Err(TunnelError::Proxy(format!(
                "the proxy at {proxy} sent an answer too long to be one"
            )));
        }
        let n = stream.read(&mut byte).await.map_err(|e| {
            TunnelError::Proxy(format!("the proxy at {proxy} closed the connection: {e}"))
        })?;
        if n == 0 {
            return Err(TunnelError::Proxy(format!(
                "the proxy at {proxy} closed the connection before answering"
            )));
        }
        head.push(byte[0]);
    }

    let status_line = String::from_utf8_lossy(&head);
    let status_line = status_line.lines().next().unwrap_or_default();
    let status = status_line.split_whitespace().nth(1);
    if !status_line.starts_with("HTTP/1.") || status != Some("200") {
        return Err(TunnelError::Proxy(format!(
            "the proxy at {proxy} refused the way to PekoHub: {status_line}"
        )));
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn hub(url: &str) -> url::Url {
        url::Url::parse(url).unwrap()
    }

    #[test]
    fn a_wss_hub_goes_through_the_https_proxy() {
        let rules = Matcher::builder().https("http://127.0.0.1:10809").build();
        assert_eq!(
            route_with(&rules, &hub("wss://api.pekohub.ai/v1/tunnel")),
            Route::HttpConnect {
                proxy: "127.0.0.1:10809".into(),
                auth: None
            }
        );
    }

    #[test]
    fn a_ws_hub_goes_through_the_http_proxy() {
        let rules = Matcher::builder().http("http://proxy.lan:3128").build();
        assert_eq!(
            route_with(&rules, &hub("ws://hub.lan:8080/v1/tunnel")),
            Route::HttpConnect {
                proxy: "proxy.lan:3128".into(),
                auth: None
            }
        );
        assert_eq!(
            route_with(&rules, &hub("wss://hub.lan/v1/tunnel")),
            Route::Direct
        );
    }

    #[test]
    fn no_proxy_and_no_rules_go_straight() {
        let rules = Matcher::builder()
            .all("http://127.0.0.1:10809")
            .no("localhost,127.0.0.1,.internal")
            .build();
        assert_eq!(
            route_with(&rules, &hub("ws://127.0.0.1:9000/v1/tunnel")),
            Route::Direct
        );
        assert_eq!(
            route_with(&rules, &hub("wss://hub.internal/v1/tunnel")),
            Route::Direct
        );
        assert_eq!(
            route_with(
                &Matcher::builder().build(),
                &hub("wss://api.pekohub.ai/v1/tunnel")
            ),
            Route::Direct
        );
    }

    #[test]
    fn proxy_credentials_become_basic_auth() {
        let rules = Matcher::builder()
            .all("http://Aladdin:opensesame@proxy.lan:8080")
            .build();
        let Route::HttpConnect { auth, .. } =
            route_with(&rules, &hub("wss://api.pekohub.ai/v1/tunnel"))
        else {
            panic!("expected the proxy");
        };
        assert_eq!(auth.unwrap(), "Basic QWxhZGRpbjpvcGVuc2VzYW1l");
    }

    #[test]
    fn a_socks_proxy_is_named_not_used() {
        let rules = Matcher::builder().all("socks5h://127.0.0.1:10808").build();
        assert_eq!(
            route_with(&rules, &hub("wss://api.pekohub.ai/v1/tunnel")),
            Route::Unsupported {
                proxy: "socks5h://127.0.0.1:10808".into()
            }
        );
    }

    /// A proxy that answers every `CONNECT` with `answer` and keeps what
    /// it was sent.
    async fn proxy_answering(answer: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let seen = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            socket.write_all(answer.as_bytes()).await.unwrap();
            socket.write_all(b"after").await.unwrap();
            String::from_utf8(head).unwrap()
        });
        (addr, seen)
    }

    #[tokio::test]
    async fn connect_asks_for_the_hub_and_leaves_the_rest_of_the_stream() {
        let (proxy, seen) = proxy_answering("HTTP/1.1 200 Connection established\r\n\r\n").await;
        let auth = HeaderValue::from_static("Basic QWxhZGRpbjpvcGVuc2VzYW1l");
        let mut stream = connect_through(&proxy, Some(&auth), "api.pekohub.ai", 443)
            .await
            .unwrap();
        let request = seen.await.unwrap();
        assert!(
            request.starts_with("CONNECT api.pekohub.ai:443 HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(
            request.contains("\r\nHost: api.pekohub.ai:443\r\n"),
            "{request}"
        );
        assert!(
            request.contains("\r\nProxy-Authorization: Basic QWxhZGRpbjpvcGVuc2VzYW1l\r\n"),
            "{request}"
        );
        // What the proxy sent after its answer is still in the stream.
        let mut rest = [0u8; 5];
        stream.read_exact(&mut rest).await.unwrap();
        assert_eq!(&rest, b"after");
    }

    #[tokio::test]
    async fn a_refusal_is_reported_with_the_proxy_answer() {
        let (proxy, _seen) = proxy_answering("HTTP/1.1 403 Forbidden\r\n\r\n").await;
        let err = connect_through(&proxy, None, "api.pekohub.ai", 443)
            .await
            .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("refused"), "{message}");
        assert!(message.contains("403 Forbidden"), "{message}");
    }

    #[tokio::test]
    async fn an_unreachable_proxy_is_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        drop(listener);
        let err = connect_through(&addr, None, "api.pekohub.ai", 443)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("could not reach the proxy"),
            "{err}"
        );
    }
}
