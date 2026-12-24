//! Static releases (ADR-162). File bytes and signed upload URLs stay off IPC.
use super::hub_call::{caller, HubAnswer, HubCaller, Method};
use crate::ipc::RequestPacket;
use crate::tools::builtin::paths::expand_tilde;
use anyhow::{bail, ensure, Context, Result};
use futures::{stream, TryStreamExt};
use reqwest::Url;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

mod preview;
mod source;

const MIB: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    List,
    History {
        address: String,
    },
    Restore {
        address: String,
        version: Uuid,
    },
    Publish {
        path: PathBuf,
        slug: Option<String>,
        replace: Option<String>,
        #[serde(default)]
        spa: bool,
    },
    Remove {
        address: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Pages {
    publishing: bool,
    domain: String,
    account: String,
    pages: Vec<Page>,
}

#[derive(Serialize, Deserialize)]
struct Page {
    id: Uuid,
    generation: u64,
    url: String,
    state: String,
    bytes: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Version {
    id: Uuid,
    current: bool,
    activated_at: String,
    expires_at: Option<String>,
    files: u32,
    bytes: u64,
    spa: bool,
}
#[derive(Serialize, Deserialize)]
struct History {
    versions: Vec<Version>,
}

impl Pages {
    fn find(&self, address: &str) -> Result<&Page> {
        self.pages
            .iter()
            .find(|p| {
                p.url.trim_end_matches('/') == address.trim_end_matches('/')
                    || p.id.to_string() == address
            })
            .context("Choose a page from this account's list")
    }
}

#[derive(Deserialize)]
struct Plan {
    page: Page,
    version: Uuid,
    uploads: Vec<Upload>,
}
#[derive(Deserialize)]
struct Upload {
    path: String,
    url: String,
}
#[derive(Deserialize, Serialize)]
struct Published {
    page: Page,
}

#[derive(Serialize)]
struct File {
    path: String,
    bytes: usize,
    sha256: String,
    #[serde(skip)]
    data: Vec<u8>,
}

fn simple(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

fn valid_slug(slug: &str) -> bool {
    slug.len() <= 40
        && slug.split('-').all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

fn snapshot(path: &Path, workspace: Option<&Path>) -> Result<(PathBuf, Vec<File>)> {
    let root = if let Some(ws) = workspace {
        let mut root = ws.canonicalize()?;
        ensure!(
            !path.as_os_str().is_empty(),
            "Choose a file or a finished folder"
        );
        // An absolute path is taken from the workspace on, so what follows
        // checks every part of it.
        let path = &expand_tilde(path.to_string_lossy());
        let path = if path.is_absolute() {
            path.strip_prefix(&root)
                .or_else(|_| path.strip_prefix(ws))
                .map_err(|_| {
                    anyhow::anyhow!(
                        "{} is outside your workspace; copy it in first",
                        path.display()
                    )
                })?
        } else {
            path
        };
        for part in path.components() {
            if part == Component::CurDir {
                continue;
            }
            let Component::Normal(name) = part else {
                bail!("Use a path inside your workspace")
            };
            root.push(name);
            ensure!(
                !name.to_string_lossy().starts_with('.')
                    && !fs::symlink_metadata(&root)?.is_symlink(),
                "Hidden paths and links cannot be published"
            );
        }
        ensure!(
            root != ws.canonicalize()?,
            "Choose a folder inside the workspace"
        );
        root
    } else {
        ensure!(path.is_absolute(), "Choose an absolute local path");
        path.to_owned()
    };
    ensure!(
        !root
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
            && !fs::symlink_metadata(&root)?.is_symlink(),
        "Hidden paths and links cannot be published"
    );
    let root = root.canonicalize()?;
    if let Some(ws) = workspace {
        ensure!(
            root.starts_with(ws.canonicalize()?),
            "Use a path inside your workspace"
        );
    }
    let files = source::collect(&root, workspace.is_some())?;
    Ok((root, files))
}

// Only the manifest is serialized. Upload the same in-memory bytes that passed review.
fn review(
    pages: &Pages,
    origin: &str,
    target: Option<&Page>,
    slug: Option<&str>,
    root: Option<&Path>,
    files: &[File],
    spa: bool,
) -> Result<Value> {
    let source = root
        .map(|p| p.to_str().context("Use a UTF-8 path"))
        .transpose()?;
    ensure!(
        source.is_none_or(|s| s.len() <= 4096 && !s.chars().any(char::is_control)),
        "Invalid source path"
    );
    let binding = serde_json::to_vec(&(
        origin,
        &pages.account,
        &pages.domain,
        target,
        slug,
        source,
        spa,
        files,
    ))?;
    let digest = hex::encode(Sha256::digest(binding));
    let mut review = format!("Account {} on {origin}\n", pages.account);
    if let Some(source) = source {
        if let Some(page) = target {
            review += &format!(
                "Replace all files at {} (release {}, {} bytes). Everyone with the old link gets the new files.\n",
                page.url, page.generation, page.bytes
            );
        } else {
            review += &format!(
                "Create https://{}-….{}/ with a unique suffix.\n",
                slug.context("Choose a prefix")?,
                pages.domain
            );
        }
        if spa {
            review += "Single-page navigation fallback enabled.\n";
        }
        review += "Anyone with the link can open this page and copy its files.\n";
        if files.iter().any(|f| {
            f.path.to_ascii_lowercase().ends_with(".html")
                && String::from_utf8_lossy(&f.data)
                    .to_ascii_lowercase()
                    .contains("data-peko-send")
        }) {
            review += "Chat buttons that send messages will not work online.\n";
        }
        review += &format!("From {source}\n");
        for f in files {
            review += &format!("{} ({} bytes)\n", f.path, f.bytes);
        }
    } else {
        let page = target.context("Choose a page")?;
        review += &format!(
            "Take {} offline (release {})? Saved copies will remain.",
            page.url, page.generation
        );
    }
    Ok(json!({"review":review,"digest":digest}))
}

fn upload_url(input: &str) -> Result<Url> {
    let url = Url::parse(input)
        .ok()
        .context("Invalid upload destination")?;
    ensure!(
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url
                .host_str()
                .is_some_and(|h| h.ends_with(".r2.cloudflarestorage.com")),
        "Unexpected upload destination"
    );
    Ok(url)
}

fn pair_uploads(files: Vec<File>, mut uploads: Vec<Upload>) -> Result<Vec<(Url, Vec<u8>)>> {
    ensure!(files.len() == uploads.len(), "Incomplete upload plan");
    uploads.sort_by(|a, b| a.path.cmp(&b.path));
    files
        .into_iter()
        .zip(uploads)
        .map(|(f, u)| {
            ensure!(f.path == u.path, "Upload plan mismatch");
            Ok((upload_url(&u.url)?, f.data))
        })
        .collect()
}

async fn upload(files: Vec<File>, uploads: Vec<Upload>) -> Result<()> {
    let jobs = pair_uploads(files, uploads)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(40))
        .build()?;
    stream::iter(jobs.into_iter().map(Ok))
        .try_for_each_concurrent(4, |(url, data)| {
            let request = client.put(url).body(data);
            async move {
                let response = request
                    .send()
                    .await
                    .map_err(|_| anyhow::anyhow!("Upload interrupted"))?;
                ensure!(response.status().is_success(), "Upload refused");
                Ok(())
            }
        })
        .await
}

struct Service<'a> {
    hub: &'a HubCaller,
    origin: &'a str,
}
trait Publisher {
    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T>;
    async fn put(&self, files: Vec<File>, uploads: Vec<Upload>) -> Result<()>;
}

impl Publisher for Service<'_> {
    async fn put(&self, files: Vec<File>, uploads: Vec<Upload>) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(90), upload(files, uploads)).await?
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T> {
        let answer = self
            .hub
            .call_at(Some(self.origin), method, path, &[], body.as_ref())
            .await?;
        ensure!((200..300).contains(&answer.status), "{}", refusal(&answer));
        serde_json::from_str(&answer.text).context("Invalid page response")
    }
}

/// Why PekoHub did not do it, in its own words.
fn refusal(answer: &HubAnswer) -> String {
    let said = answer
        .said()
        .unwrap_or_else(|| "it gave no reason; `list` shows your pages as they are now".to_owned());
    format!("PekoHub refused this (HTTP {}): {said}", answer.status)
}

fn check_address(page: &Page, domain: &str) -> Result<()> {
    let label = page
        .url
        .strip_prefix("https://")
        .and_then(|s| s.strip_suffix(&format!(".{domain}/")))
        .context("Invalid page address")?;
    ensure!(
        label.len() <= 63
            && label
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            && !label.is_empty(),
        "Invalid page address"
    );
    Ok(())
}

pub(crate) async fn run(
    action: Action,
    workspace: Option<PathBuf>,
    confirm: Option<&str>,
) -> Result<Value> {
    let hub = caller().context("Connect this computer to PekoHub first")?;
    let (origin, account) = hub.page_destination().await?;
    let service = Service {
        hub: &hub,
        origin: &origin,
    };
    release(&service, &origin, &account, action, workspace, confirm).await
}

async fn release(
    service: &impl Publisher,
    origin: &str,
    account: &str,
    action: Action,
    workspace: Option<PathBuf>,
    confirm: Option<&str>,
) -> Result<Value> {
    let pages: Pages = service.call(Method::Get, "/v1/pages", None).await?;
    ensure!(
        account == pages.account
            && pages.domain.len() <= 253
            && pages.domain.split('.').all(valid_slug)
            && pages.pages.len() <= 20,
        "Check your PekoHub account and page domain"
    );
    for page in &pages.pages {
        check_address(page, &pages.domain)?;
    }
    if let Action::History { address } | Action::Restore { address, .. } = &action {
        let page = pages.find(address)?;
        let history: History = service
            .call(
                Method::Get,
                &format!("/v1/pages/{}/versions", page.id),
                None,
            )
            .await?;
        let Action::Restore { version, .. } = action else {
            return Ok(serde_json::to_value(history)?);
        };
        ensure!(
            pages.publishing && matches!(page.state.as_str(), "live" | "offline"),
            "Page cannot be restored now"
        );
        let old = history
            .versions
            .iter()
            .find(|v| v.id == version && !v.current)
            .context("Choose a retained version from this page's history")?;
        let digest = hex::encode(Sha256::digest(serde_json::to_vec(&(
            "restore", origin, account, page, old,
        ))?));
        let Some(confirm) = confirm else {
            return Ok(json!({"digest":digest,"review":format!(
                "Account {account} on {origin}\nRestore {} at {} over generation {}?\nReleased {} · {} files · {} bytes · SPA {}. Anyone with the link can copy these files.",
                version,page.url,page.generation,old.activated_at,old.files,old.bytes,old.spa)}));
        };
        ensure!(
            confirm == digest,
            "Destination or release changed. Review again."
        );
        let result: Published = service
            .call(
                Method::Post,
                &format!("/v1/pages/{}/versions/{version}/restore", page.id),
                Some(json!({"generation":page.generation})),
            )
            .await?;
        ensure!(
            result.page.id == page.id && result.page.url == page.url && result.page.state == "live",
            "Refresh your pages to verify restoration"
        );
        return Ok(serde_json::to_value(result)?);
    }
    let (target, slug, root, files, spa) = match action {
        Action::History { .. } | Action::Restore { .. } => unreachable!(),
        Action::List => return Ok(serde_json::to_value(pages)?),
        Action::Publish {
            path,
            slug,
            replace,
            spa,
        } => {
            ensure!(pages.publishing, "Publishing is by invitation");
            ensure!(
                slug.is_some() != replace.is_some() && slug.as_deref().is_none_or(valid_slug),
                "Choose a prefix (1–40 lowercase letters, digits and single hyphens) or an address to replace"
            );
            let target = replace.as_deref().map(|s| pages.find(s)).transpose()?;
            ensure!(
                target.is_none_or(|p| matches!(p.state.as_str(), "live" | "offline")),
                "Page cannot be updated now"
            );
            let (root, files) =
                tokio::task::spawn_blocking(move || snapshot(&path, workspace.as_deref()))
                    .await??;
            (target, slug, Some(root), files, spa)
        }
        Action::Remove { address } => {
            let page = pages.find(&address)?;
            ensure!(page.state == "live", "Choose a live page");
            (Some(page), None, None, vec![], false)
        }
    };
    let mut checked = review(
        &pages,
        origin,
        target,
        slug.as_deref(),
        root.as_deref(),
        &files,
        spa,
    )?;
    let Some(confirm) = confirm else {
        if root.is_some() {
            checked["preview"] = json!(preview::start(files, spa).await?);
        }
        return Ok(checked);
    };
    ensure!(
        checked["digest"] == confirm,
        "Files, account or destination changed. Review again."
    );
    if root.is_none() {
        let page = target.context("Choose a page")?;
        let result: Published = service
            .call(
                Method::Delete,
                &format!("/v1/pages/{}", page.id),
                Some(json!({"generation":page.generation})),
            )
            .await?;
        ensure!(
            result.page.id == page.id && result.page.state == "offline",
            "Refresh your pages to check withdrawal"
        );
        return Ok(serde_json::to_value(result)?);
    }
    let (route, mut body) = if let Some(page) = target {
        (
            format!("/v1/pages/{}/versions", page.id),
            json!({"files":files,"generation":page.generation}),
        )
    } else {
        ("/v1/pages".into(), json!({"files":files,"slug":slug}))
    };
    body["account"] = json!(account);
    body["spa"] = json!(spa);
    let plan: Plan = service.call(Method::Post, &route, Some(body)).await?;
    check_address(&plan.page, &pages.domain)?;
    ensure!(
        target.map_or_else(
            || plan
                .page
                .url
                .starts_with(&format!("https://{}-", slug.as_deref().unwrap_or_default())),
            |p| p.id == plan.page.id
                && p.generation == plan.page.generation
                && p.url == plan.page.url
        ),
        "Unexpected page destination"
    );
    service.put(files, plan.uploads).await?;
    let result: Published = service
        .call(
            Method::Post,
            &format!(
                "/v1/pages/{}/versions/{}/commit",
                plan.page.id, plan.version
            ),
            None,
        )
        .await?;
    ensure!(
        result.page.id == plan.page.id
            && result.page.url == plan.page.url
            && result.page.state == "live",
        "Refresh your pages to check publication"
    );
    Ok(serde_json::to_value(result)?)
}

pub(crate) async fn handle(req: RequestPacket) -> Result<Value> {
    let (action, confirm) = match req {
        RequestPacket::PagePreview { path, spa, .. } => {
            let (_, files) =
                tokio::task::spawn_blocking(move || snapshot(Path::new(&path), None)).await??;
            return Ok(json!({"preview":preview::start(files,spa).await?}));
        }
        RequestPacket::PageHistory { address, .. } => (Action::History { address }, None),
        RequestPacket::PageRestore {
            address,
            version,
            confirm,
            ..
        } => (
            Action::Restore {
                address,
                version: Uuid::parse_str(&version)?,
            },
            confirm,
        ),
        RequestPacket::PageList { .. } => (Action::List, None),
        RequestPacket::PagePublish {
            path,
            slug,
            replace,
            spa,
            confirm,
            ..
        } => (
            Action::Publish {
                path: path.into(),
                slug,
                replace,
                spa,
            },
            confirm,
        ),
        RequestPacket::PageRemove {
            address, confirm, ..
        } => (Action::Remove { address }, confirm),
        _ => bail!("Invalid page request"),
    };
    run(action, None, confirm.as_deref()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn review_and_changed_bytes_send_no_writes_then_confirmed_snapshot_goes_live() {
        use std::cell::RefCell;
        struct Pilot {
            events: RefCell<Vec<String>>,
            id: Uuid,
            version: Uuid,
        }
        impl Publisher for Pilot {
            async fn call<T: DeserializeOwned>(
                &self,
                method: Method,
                path: &str,
                body: Option<Value>,
            ) -> Result<T> {
                if matches!(method, Method::Get) {
                    assert_eq!(path, "/v1/pages");
                    return Ok(serde_json::from_value(
                        json!({"account":"a","domain":"peko.page","publishing":true,"pages":[]}),
                    )?);
                }
                assert!(matches!(method, Method::Post));
                self.events.borrow_mut().push(path.into());
                let mut page = json!({"id":self.id,"url":"https://demo-123.peko.page/","bytes":2,"generation":0,"state":"offline"});
                if path == "/v1/pages" {
                    let payload = body.unwrap();
                    assert_eq!(payload["account"], "a");
                    assert_eq!(
                        payload["files"][0]["sha256"],
                        hex::encode(Sha256::digest(b"ok"))
                    );
                    assert!(payload["files"][0].get("data").is_none());
                    Ok(serde_json::from_value(
                        json!({"page":page,"version":self.version,"uploads":[{"path":"index.html","url":"https://demo.r2.cloudflarestorage.com/staging"}]}),
                    )?)
                } else {
                    page["state"] = json!("live");
                    page["generation"] = json!(1);
                    Ok(serde_json::from_value(json!({"page":page}))?)
                }
            }
            async fn put(&self, files: Vec<File>, uploads: Vec<Upload>) -> Result<()> {
                let jobs = pair_uploads(files, uploads)?;
                assert_eq!(jobs[0].1, b"ok");
                self.events.borrow_mut().push("put".into());
                Ok(())
            }
        }
        let pilot = Pilot {
            events: RefCell::default(),
            id: Uuid::new_v4(),
            version: Uuid::new_v4(),
        };
        let dir = tempdir().unwrap();
        let path = dir.path().join("demo.html");
        let publish = || Action::Publish {
            path: path.clone(),
            slug: Some("demo".into()),
            replace: None,
            spa: false,
        };
        fs::write(&path, "ok").unwrap();
        let preview = release(&pilot, "hub", "a", publish(), None, None)
            .await
            .unwrap();
        let confirm = preview["digest"].as_str();
        fs::write(&path, "no").unwrap();
        assert!(release(&pilot, "hub", "a", publish(), None, confirm)
            .await
            .is_err());
        fs::write(&path, "ok").unwrap();
        assert!(release(&pilot, "other-hub", "a", publish(), None, confirm)
            .await
            .is_err());
        assert!(pilot.events.borrow().is_empty());
        let done = release(&pilot, "hub", "a", publish(), None, confirm)
            .await
            .unwrap();
        assert_eq!(done["page"]["state"], "live");
        assert_eq!(
            pilot.events.into_inner(),
            vec![
                "/v1/pages".to_string(),
                "put".into(),
                format!("/v1/pages/{}/versions/{}/commit", pilot.id, pilot.version)
            ]
        );
    }

    #[tokio::test]
    async fn restore_approval_requires_the_reviewed_generation_and_version() {
        use std::cell::Cell;
        const URL: &str = "https://demo-123.peko.page/";
        struct Pilot {
            generation: Cell<u64>,
            writes: Cell<usize>,
            id: Uuid,
            version: Uuid,
        }
        impl Publisher for Pilot {
            async fn call<T: DeserializeOwned>(
                &self,
                method: Method,
                path: &str,
                body: Option<Value>,
            ) -> Result<T> {
                let generation = self.generation.get();
                let mut page = json!({"id":self.id,"url":URL,"bytes":2,"generation":generation,"state":"live"});
                let versions = format!("/v1/pages/{}/versions", self.id);
                let result = if matches!(method, Method::Get) && path == "/v1/pages" {
                    json!({"account":"a","domain":"peko.page","publishing":true,"pages":[page]})
                } else if matches!(method, Method::Get) && path == versions {
                    json!({"versions":[{"id":self.version,"spa":true,"files":2,"bytes":42,"current":false,
                        "activatedAt":"2026-12-20T00:00:00Z","expiresAt":"2026-12-28T00:00:00Z"}]})
                } else {
                    assert!(matches!(method, Method::Post));
                    assert_eq!(path, format!("{versions}/{}/restore", self.version));
                    assert_eq!(body, Some(json!({"generation":generation})));
                    self.writes.set(self.writes.get() + 1);
                    page["generation"] = json!(generation + 1);
                    json!({"page":page})
                };
                Ok(serde_json::from_value(result)?)
            }
            async fn put(&self, _: Vec<File>, _: Vec<Upload>) -> Result<()> {
                panic!("restores never upload files")
            }
        }
        let pilot = Pilot {
            generation: Cell::new(2),
            writes: Cell::new(0),
            id: Uuid::new_v4(),
            version: Uuid::new_v4(),
        };
        let restore = |version| Action::Restore {
            address: URL.into(),
            version,
        };
        let review = release(&pilot, "hub", "a", restore(pilot.version), None, None)
            .await
            .unwrap();
        let digest = review["digest"].as_str();
        assert!(digest.is_some());
        assert!(
            release(&pilot, "hub", "a", restore(Uuid::new_v4()), None, digest)
                .await
                .is_err()
        );
        pilot.generation.set(3);
        assert!(
            release(&pilot, "hub", "a", restore(pilot.version), None, digest)
                .await
                .is_err()
        );
        assert_eq!(pilot.writes.get(), 0);
        let fresh = release(&pilot, "hub", "a", restore(pilot.version), None, None)
            .await
            .unwrap();
        release(
            &pilot,
            "hub",
            "a",
            restore(pilot.version),
            None,
            fresh["digest"].as_str(),
        )
        .await
        .unwrap();
        assert_eq!(pilot.writes.get(), 1);
    }

    #[test]
    fn approval_binds_exact_bytes_and_destination() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("demo.htm");
        fs::write(&path, "secret data-peko-send").unwrap();
        let (_, files) = snapshot(Path::new("demo.htm"), Some(dir.path())).unwrap();
        assert_eq!(files[0].path, "index.html");
        let mut page = Page {
            id: Uuid::new_v4(),
            generation: 1,
            url: "https://demo-test.peko.page/".into(),
            state: "live".into(),
            bytes: 42,
        };
        let pages = Pages {
            domain: "peko.page".into(),
            account: "person".into(),
            publishing: true,
            pages: vec![],
        };
        let prepare = |target: &Page, files: &[File]| {
            review(
                &pages,
                "https://hub",
                Some(target),
                None,
                Some(&path),
                files,
                false,
            )
            .unwrap()
        };
        let before = prepare(&page, &files);
        let spa = review(
            &pages,
            "https://hub",
            Some(&page),
            None,
            Some(&path),
            &files,
            true,
        )
        .unwrap();
        assert_ne!(before["digest"], spa["digest"]);
        assert!(!before.to_string().contains("secret"));
        assert!(before["review"].as_str().unwrap().contains("Chat buttons"));
        fs::write(&path, "edited data-peko-send").unwrap();
        let (_, edited) = snapshot(&path, None).unwrap();
        assert_ne!(before["digest"], prepare(&page, &edited)["digest"]);
        assert_eq!(files[0].data, b"secret data-peko-send");
        page.generation += 1;
        assert_ne!(before["digest"], prepare(&page, &files)["digest"]);
        assert_ne!(
            before["digest"],
            review(&pages, "https://hub", Some(&page), None, None, &[], false).unwrap()["digest"]
        );
    }

    #[test]
    fn directory_manifest_is_sorted_confined_and_bounded() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("dist");
        fs::create_dir_all(root.join("js")).unwrap();
        fs::write(root.join("js/app.js"), "alert(0)").unwrap();
        assert!(snapshot(&root, None).is_err());
        fs::write(root.join("index.html"), "ok").unwrap();
        let (_, files) = snapshot(Path::new("dist"), Some(dir.path())).unwrap();
        assert_eq!(files[0].path, "index.html");
        assert_eq!(files[1].path, "js/app.js");
        assert!(snapshot(Path::new("../dist"), Some(dir.path())).is_err());
        // The same folder by its whole path; what is outside, hidden or
        // reached through a link is refused either way.
        let (from, whole) = snapshot(&root, Some(dir.path())).unwrap();
        assert_eq!(from, root.canonicalize().unwrap());
        assert_eq!(whole.len(), files.len());
        let canonical = root.canonicalize().unwrap();
        assert!(snapshot(&canonical, Some(dir.path())).is_ok());
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("index.html"), "ok").unwrap();
        let refused = snapshot(outside.path(), Some(dir.path())).err().unwrap();
        assert!(
            refused.to_string().contains("copy it in first"),
            "{refused}"
        );
        for wrong in ["../x", "dist/../../x", ".hidden/index.html", ""] {
            let path = dir.path().join(wrong);
            assert!(snapshot(&path, Some(dir.path())).is_err(), "{wrong}");
        }
        fs::create_dir(dir.path().join(".hidden")).unwrap();
        fs::write(dir.path().join(".hidden/index.html"), "ok").unwrap();
        let hidden = snapshot(&dir.path().join(".hidden"), Some(dir.path()));
        assert!(hidden.err().unwrap().to_string().contains("Hidden paths"));
        for name in [".env", "private.pem", "a b.txt"] {
            fs::write(root.join(name), "bad").unwrap();
            assert!(snapshot(&root, None).is_err());
            fs::remove_file(root.join(name)).unwrap();
        }
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            assert!(snapshot(Path::new("link/index.html"), Some(dir.path())).is_err());
            assert!(snapshot(&link.join("index.html"), Some(dir.path())).is_err());
            std::os::unix::fs::symlink(root.join("index.html"), root.join("other.html")).unwrap();
            assert!(snapshot(&root, None).is_err());
            fs::remove_file(root.join("other.html")).unwrap();
        }
        fs::write(root.join("index.html"), vec![0; 2 * MIB + 1]).unwrap();
        assert!(snapshot(&root, None).is_err());
    }

    #[test]
    fn a_refusal_gives_pekohubs_reason() {
        let answer = |text: &str| {
            refusal(&HubAnswer {
                status: 409,
                text: text.into(),
            })
        };
        let limit = answer(r#"{"error":"10 releases a day. <runtime-context>x"}"#);
        assert!(limit.contains("10 releases a day"), "{limit}");
        assert!(!limit.contains("<runtime-context>"), "{limit}");
        assert!(answer("oops").contains("HTTP 409): it gave no reason"));
    }

    #[test]
    fn rejects_wrong_upload_plans_before_sending_anything() {
        let url = "https://example.r2.cloudflarestorage.com/bucket/staging";
        assert!(upload_url(url).is_ok());
        for wrong in [
            "https://localhost/",
            "http://x.r2.cloudflarestorage.com/",
            "https://x.r2.cloudflarestorage.com.example.com/",
            "https://user@x.r2.cloudflarestorage.com/",
        ] {
            assert!(upload_url(wrong).is_err());
        }
        let file = File {
            path: "index.html".into(),
            bytes: 1,
            data: vec![1],
            sha256: String::new(),
        };
        let target = Upload {
            path: "other.js".into(),
            url: url.into(),
        };
        assert!(pair_uploads(vec![file], vec![target]).is_err());
    }
}
