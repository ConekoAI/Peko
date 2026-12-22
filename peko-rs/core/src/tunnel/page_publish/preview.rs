//! Short-lived local preview. A random host protects the whole origin,
//! including absolute asset URLs. No filesystem lookup once review begins.
use super::{source::mime, File};
use anyhow::{ensure, Result};
use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::Full;
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::AbortHandle, time::timeout};
use uuid::Uuid;

const POLICY:&str="default-src 'none'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; media-src 'self' data:; font-src 'self' data:; connect-src 'self'; worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
type Body = Full<Bytes>;
struct Preview {
    host: String,
    files: HashMap<String, Bytes>,
    spa: bool,
}

impl Preview {
    fn serve<B>(&self, req: &Request<B>) -> Response<Body> {
        let mut response = Response::builder()
            .header("Content-Security-Policy", POLICY)
            .header("Cache-Control", "no-store")
            .header("X-Content-Type-Options", "nosniff")
            .header("Cross-Origin-Opener-Policy", "same-origin")
            .header("Cross-Origin-Resource-Policy", "same-origin")
            .header(
                "Permissions-Policy",
                "camera=(), microphone=(), geolocation=()",
            )
            .header("Referrer-Policy", "no-referrer");
        let header = |key: &str| req.headers().get(key).and_then(|v| v.to_str().ok());
        let dest = header("sec-fetch-dest");
        let empty = |status| {
            Response::builder()
                .status(status)
                .body(Full::default())
                .expect("valid status")
        };
        if header("host") != Some(&self.host)
            || req.headers().contains_key("service-worker")
            || matches!(dest, Some("sharedworker" | "serviceworker"))
        {
            return empty(StatusCode::FORBIDDEN);
        }
        if !matches!(*req.method(), Method::GET | Method::HEAD) {
            return empty(StatusCode::METHOD_NOT_ALLOWED);
        }
        let name = req.uri().path().trim_start_matches('/');
        if name.starts_with("_peko/") || name == "_peko" || req.uri().path().starts_with("//") {
            return empty(StatusCode::NOT_FOUND);
        }
        let dir = name.is_empty() || name.ends_with('/');
        let mut path = if dir {
            format!("{name}index.html")
        } else {
            name.to_owned()
        };
        if !self.files.contains_key(&path) {
            if !dir && self.files.contains_key(&format!("{name}.html")) {
                path = format!("{name}.html");
            } else if !dir && self.files.contains_key(&format!("{name}/index.html")) {
                let query = req
                    .uri()
                    .query()
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default();
                return response
                    .status(StatusCode::PERMANENT_REDIRECT)
                    .header("Location", format!("/{name}/{query}"))
                    .body(Full::default())
                    .expect("valid relative redirect");
            } else if !matches!(dest, None | Some("document")) {
                return empty(StatusCode::NOT_FOUND);
            } else if self.spa
                && !name
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .contains('.')
            {
                path = "index.html".into();
            } else {
                path = "404.html".into();
                response = response.status(StatusCode::NOT_FOUND);
            }
        }
        let Some(bytes) = self.files.get(&path) else {
            return empty(StatusCode::NOT_FOUND);
        };
        response
            .header("Content-Type", mime(&path).expect("validated project file"))
            .body(if req.method() == Method::HEAD {
                Full::default()
            } else {
                Full::new(bytes.clone())
            })
            .expect("valid preview headers")
    }
}

pub(super) async fn start(files: Vec<File>, spa: bool) -> Result<String> {
    // Bound retained snapshots even if an owner turn repeatedly requests review.
    static PREVIEWS: Mutex<VecDeque<AbortHandle>> = Mutex::new(VecDeque::new());
    ensure!(!files.is_empty(), "Empty preview");
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let host = format!(
        "{}.localhost:{}",
        Uuid::new_v4().simple(),
        listener.local_addr()?.port()
    );
    let url = format!("http://{host}/");
    let project = Arc::new(Preview {
        host,
        files: files
            .into_iter()
            .map(|f| (f.path, Bytes::from(f.data)))
            .collect(),
        spa,
    });
    let task = tokio::spawn(async move {
        let _ = timeout(Duration::from_mins(10), async {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                while connections.try_join_next().is_some() {}
                if connections.len() >= 32 {
                    connections.join_next().await;
                    continue;
                }
                let Ok((socket, _)) = listener.accept().await else {
                    break;
                };
                let project = Arc::clone(&project);
                connections.spawn(async move {
                    let service = service_fn(move |req| {
                        std::future::ready(Ok::<_, Infallible>(project.serve(&req)))
                    });
                    let _ = timeout(
                        Duration::from_secs(10),
                        http1::Builder::new()
                            .keep_alive(false)
                            .serve_connection(TokioIo::new(socket), service),
                    )
                    .await;
                });
            }
        })
        .await;
    });
    let mut previews = PREVIEWS.lock().unwrap_or_else(|e| e.into_inner());
    previews.retain(|handle| !handle.is_finished());
    if previews.len() >= 8 {
        if let Some(oldest) = previews.pop_front() {
            oldest.abort();
        }
    }
    previews.push_back(task.abort_handle());
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn preview_serves_only_reviewed_files_on_its_random_host() {
        let dir = tempfile::Builder::new()
            .prefix("preview-")
            .tempdir()
            .unwrap();
        for path in [
            "index.html",
            "about.html",
            "404.html",
            "guide/index.html",
            "app.wasm",
            "job.js",
        ] {
            let file = dir.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, path).unwrap();
        }
        let url = start(super::super::snapshot(dir.path(), None).unwrap().1, true)
            .await
            .unwrap();
        let host = url.strip_prefix("http://").unwrap().trim_end_matches('/');
        let base = format!("http://127.0.0.1:{}", host.split_once(':').unwrap().1);
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let get = |path: &str| client.get(format!("{base}/{path}")).header("host", host);
        assert_eq!(client.get(&base).send().await.unwrap().status(), 403);
        assert_eq!(
            get("job.js")
                .header("service-worker", "script")
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        assert_eq!(get("guide").send().await.unwrap().status(), 308);
        for (path, body) in [
            ("guide/", "guide/index.html"),
            ("about", "about.html"),
            ("nested/42", "index.html"),
        ] {
            assert_eq!(get(path).send().await.unwrap().text().await.unwrap(), body);
        }
        assert_eq!(get("missing.js").send().await.unwrap().status(), 404);
        assert_eq!(
            get("app.wasm").send().await.unwrap().headers()["content-type"],
            "application/wasm"
        );
        assert_eq!(
            get("job.js").send().await.unwrap().headers()["content-security-policy"],
            POLICY
        );
    }
}
