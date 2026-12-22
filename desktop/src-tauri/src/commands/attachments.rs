//! Files attached to messages (runtime ADR-088). The engine copies each
//! attachment into the peko's workspace and reports its absolute path;
//! these commands show and open those copies. Both refuse any path
//! outside the engine's folder, so the webview cannot read or launch
//! arbitrary files through them.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use tauri_plugin_opener::OpenerExt;

/// The largest image returned for a thumbnail.
const MAX_PREVIEW_BYTES: u64 = 10 * 1024 * 1024;

/// The largest pasted file, the engine's per-attachment limit.
const MAX_STAGED_BYTES: usize = 20 * 1024 * 1024;

/// The largest page served (runtime ADR-118).
pub const MAX_PAGE_BYTES: u64 = 2 * 1024 * 1024;

/// What a page may do: run its own inline scripts and styles, show
/// `data:` images, fonts and media, and nothing else — no network, no
/// frames, no forms, in an opaque origin (runtime ADR-118 D2). Script tags
/// and handlers have their own entries because Tauri's Chromium runtime adds
/// the hash of its own script to `script-src`, and a hash there cancels
/// `'unsafe-inline'`.
pub const PAGE_POLICY: &str = "sandbox allow-scripts; default-src 'none'; \
    script-src 'unsafe-inline'; script-src-elem 'unsafe-inline'; \
    script-src-attr 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; \
    font-src data:; media-src data: blob:; base-uri 'none'; form-action 'none'";

/// The script that lets a page's marked buttons send a message its reader
/// was shown first (runtime ADR-149 D2).
const PAGE_GATE: &str = include_str!("page_gate.js");

/// `page` with the gate ahead of its own content, so the gate runs before
/// any script the page has. A leading doctype stays first: a page that
/// lost it would be laid out in quirks mode.
fn with_gate(page: &[u8]) -> Vec<u8> {
    let at = after_doctype(page);
    let mut out = Vec::with_capacity(page.len() + PAGE_GATE.len() + 17);
    out.extend_from_slice(&page[..at]);
    out.extend_from_slice(b"<script>");
    out.extend_from_slice(PAGE_GATE.as_bytes());
    out.extend_from_slice(b"</script>");
    out.extend_from_slice(&page[at..]);
    out
}

/// Where a page's content starts: after its byte-order mark, and after its
/// doctype when it opens with one (leading space and comments allowed).
fn after_doctype(page: &[u8]) -> usize {
    let start = if page.starts_with(&[0xEF, 0xBB, 0xBF]) {
        3
    } else {
        0
    };
    let mut at = start;
    loop {
        while page.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let rest = &page[at..];
        if rest.starts_with(b"<!--") {
            match find(rest, b"-->") {
                Some(end) => at += end + 3,
                None => return start,
            }
        } else if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case(b"<!doctype") {
            return find(rest, b">").map_or(start, |end| at + end + 1);
        } else {
            return start;
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// `path` names a page.
fn is_page(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
}

/// The page `encoded` names (the percent-encoded absolute path
/// `convertFileSrc(path, "pekopage")` puts in the URL), when it is a page
/// inside `root` no larger than [`MAX_PAGE_BYTES`].
fn read_page(encoded: &str, root: &Path) -> Result<Vec<u8>, String> {
    let decoded = urlencoding::decode(encoded.trim_start_matches('/'))
        .map_err(|e| format!("bad page address: {e}"))?;
    let path = confined(&decoded, root)?;
    if !is_page(&path) {
        return Err("not a page".to_string());
    }
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_PAGE_BYTES {
        return Err("page is too large to show".to_string());
    }
    std::fs::read(&path).map_err(|e| e.to_string())
}

/// Serve a page for the `pekopage:` protocol, with its own policy and the
/// gate for page sends.
pub fn serve_page(
    request: &tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<std::borrow::Cow<'static, [u8]>> {
    let page = peko_root().and_then(|root| read_page(request.uri().path(), &root));
    let builder = tauri::http::Response::builder()
        .header("Content-Security-Policy", PAGE_POLICY)
        .header("X-Content-Type-Options", "nosniff")
        .header("Cache-Control", "no-store");
    match page {
        Ok(bytes) => builder
            .status(200)
            .header("Content-Type", "text/html; charset=utf-8")
            .body(std::borrow::Cow::Owned(with_gate(&bytes))),
        Err(e) => builder
            .status(404)
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(std::borrow::Cow::Owned(e.into_bytes())),
    }
    .unwrap_or_else(|_| tauri::http::Response::new(std::borrow::Cow::Borrowed(&b""[..])))
}

/// `path`, resolved, when it lies inside `root`.
fn confined(path: &str, root: &Path) -> Result<PathBuf, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("cannot read the peko folder: {e}"))?;
    let path = Path::new(path)
        .canonicalize()
        .map_err(|e| format!("cannot find {path}: {e}"))?;
    if path.starts_with(&root) && path.is_file() {
        Ok(path)
    } else {
        Err("only files a peko keeps can be opened here".to_string())
    }
}

/// `path`, resolved, when it is a file a peko keeps.
#[cfg(target_os = "macos")]
pub(super) fn kept_file(path: &str) -> Result<PathBuf, String> {
    confined(path, &peko_root()?)
}

/// Only return a normalized theme. Even a mislabelled attachment cannot
/// turn this command into a general file reader.
#[tauri::command]
pub fn attachment_theme(path: String) -> Result<String, String> {
    let file = confined(&path, &peko_root()?)?;
    let theme = crate::mods::read(&file).map_err(|_| "Invalid theme")?;
    toml::to_string(&theme).map_err(|e| e.to_string())
}

fn image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        // Shown through <img>, which runs no scripts and loads nothing
        // external from it.
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

fn read_preview(path: &str, root: &Path) -> Result<String, String> {
    image_data_url(&confined(path, root)?)
}

/// An image file as a `data:` URL, if it is one and small enough to show.
fn image_data_url(path: &Path) -> Result<String, String> {
    let mime = image_mime(path).ok_or("not an image")?;
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a file".to_string());
    }
    if meta.len() > MAX_PREVIEW_BYTES {
        return Err("image is too large to preview".to_string());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn peko_root() -> Result<PathBuf, String> {
    crate::commands::system::peko_home().ok_or_else(|| "could not determine the peko folder".into())
}

/// Save a pasted file (it has no path) to a temporary folder so it can
/// be attached like any other; returns its path. The engine copies it
/// into the peko's workspace when the message is sent.
fn stage(dir: &Path, name: &str, data: &str) -> Result<PathBuf, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| format!("pasted data is not base64: {e}"))?;
    if bytes.len() > MAX_STAGED_BYTES {
        return Err("pasted file is over the 20 MB attachment limit".to_string());
    }
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_start_matches('.');
    let file = if safe.is_empty() { "pasted" } else { safe };
    // Each paste gets its own folder, so the file keeps a clean name
    // (it becomes the attachment's name) and pastes never collide.
    let folder = dir.join(uuid_like());
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let path = folder.join(file);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// A short unique prefix for staged files.
fn uuid_like() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{nanos:x}")
}

/// Stage a pasted file for attaching; see [`stage`].
#[tauri::command]
pub async fn attachment_stage(name: String, data: String) -> Result<String, String> {
    let dir = std::env::temp_dir().join("peko-pasted");
    stage(&dir, &name, &data).map(|p| p.display().to_string())
}

/// An attached image as a `data:` URL, for its thumbnail. (Audio and
/// video play through the asset protocol, scoped to the pekos' folders.)
#[tauri::command]
pub async fn attachment_preview(path: String) -> Result<String, String> {
    read_preview(&path, &peko_root()?)
}

/// A thumbnail for an image about to be sent: one chosen, dropped or
/// pasted into the composer, which can be anywhere on this computer
/// (issue #776). Images only, as for [`attachment_preview`]. It is not
/// confined to the pekos' folder: the file is one the person is sending,
/// and sending it copies it there anyway.
#[tauri::command]
pub async fn attachment_pending_preview(path: String) -> Result<String, String> {
    pending_preview(&path)
}

fn pending_preview(path: &str) -> Result<String, String> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err("not a file on this computer".to_string());
    }
    image_data_url(path)
}

/// Open an attached file with the system's default app.
#[tauri::command]
pub async fn attachment_open(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let path = confined(&path, &peko_root()?)?;
    app.opener()
        .open_path(path.display().to_string(), None::<&str>)
        .map_err(|e| e.to_string())
}

fn page_result(
    response: Result<serde_json::Value, impl std::fmt::Display>,
) -> Result<serde_json::Value, String> {
    let mut value = response.map_err(|e| e.to_string())?;
    if value["type"] == "page_result" && value["result"].is_object() {
        Ok(value["result"].take())
    } else {
        Err(value["message"]
            .as_str()
            .unwrap_or("Unexpected response from the engine")
            .to_owned())
    }
}

fn publishable(path: &str, root: &Path) -> Result<String, String> {
    let file = confined(path, root)?;
    let zip = file
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    if (!zip && !is_page(&file)) || Path::new(path).is_symlink() {
        return Err("Choose an HTML or ZIP attachment".into());
    }
    file.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Invalid file name".into())
}

#[tauri::command]
pub async fn page_list() -> Result<serde_json::Value, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| e.to_string())?;
    page_result(client.page_list().await)
}

#[tauri::command]
pub async fn page_preview(path: String, spa: bool) -> Result<serde_json::Value, String> {
    let path = publishable(&path, &peko_root()?)?;
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| e.to_string())?;
    page_result(client.page_preview(path, spa).await)
}

#[tauri::command]
pub async fn page_history(address: String) -> Result<serde_json::Value, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| e.to_string())?;
    page_result(client.page_history(address).await)
}

#[tauri::command]
pub async fn page_restore(
    address: String,
    version: String,
    confirm: Option<String>,
) -> Result<serde_json::Value, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| e.to_string())?;
    page_result(client.page_restore(address, version, confirm).await)
}

#[tauri::command]
pub async fn page_publish(
    spa: Option<bool>,
    path: String,
    slug: Option<String>,
    replace: Option<String>,
    confirm: Option<String>,
) -> Result<serde_json::Value, String> {
    let path = publishable(&path, &peko_root()?)?;
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| e.to_string())?;
    page_result(
        client
            .page_publish(path, slug, replace, spa.unwrap_or_default(), confirm)
            .await,
    )
}

#[tauri::command]
pub async fn page_remove(
    address: String,
    confirm: Option<String>,
) -> Result<serde_json::Value, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| e.to_string())?;
    page_result(client.page_remove(address, confirm).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_only_pages_inside_the_peko_folder() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let page = root.path().join("chart.html");
        std::fs::write(&page, b"<h1>hi</h1>").unwrap();
        let text = root.path().join("notes.txt");
        std::fs::write(&text, b"hi").unwrap();
        let elsewhere = outside.path().join("x.html");
        std::fs::write(&elsewhere, b"<h1>no</h1>").unwrap();
        let big = root.path().join("big.html");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_PAGE_BYTES + 1)
            .unwrap();
        let enc = |p: &Path| format!("/{}", urlencoding::encode(&p.display().to_string()));

        assert_eq!(read_page(&enc(&page), root.path()).unwrap(), b"<h1>hi</h1>");
        assert!(read_page(&enc(&text), root.path()).is_err());
        assert!(read_page(&enc(&elsewhere), root.path()).is_err());
        assert!(read_page(&enc(&big), root.path()).is_err());
        assert!(read_page("/%2Fetc%2Fpasswd", root.path()).is_err());
        let allowed = |path: &Path| publishable(path.to_str().unwrap(), root.path()).is_ok();
        assert!(allowed(&page));
        let archive = root.path().join("game.zip");
        std::fs::write(&archive, b"validated by engine").unwrap();
        assert!(allowed(&archive));
        assert!(!allowed(&text));
        assert!(!allowed(&elsewhere));
        assert!(!allowed(root.path()));
        #[cfg(unix)]
        {
            let link = root.path().join("alias.html");
            std::os::unix::fs::symlink(&page, &link).unwrap();
            assert!(!allowed(&link));
        }
        assert!(PAGE_POLICY.starts_with("sandbox allow-scripts;"));
        assert!(PAGE_POLICY.contains("default-src 'none'"));
        assert!(!PAGE_POLICY.contains("connect-src"));
    }

    #[test]
    fn a_served_page_runs_the_gate_before_its_own_content() {
        let gate = format!("<script>{PAGE_GATE}</script>");
        // The gate is inline script text: it must not close its own tag.
        assert!(!PAGE_GATE.to_ascii_lowercase().contains("</script"));

        let plain = with_gate(b"<h1>hi</h1><script>mine()</script>");
        assert_eq!(
            plain,
            format!("{gate}<h1>hi</h1><script>mine()</script>").into_bytes()
        );

        // A doctype stays first, whatever its case, after a byte-order
        // mark, space or a comment.
        let page = with_gate(b"<!DOCTYPE html>\n<html><body>x</body></html>");
        assert_eq!(
            page,
            format!("<!DOCTYPE html>{gate}\n<html><body>x</body></html>").into_bytes()
        );
        let page = with_gate(b"\xEF\xBB\xBF \n<!-- made by a peko --><!doctype html><p>x</p>");
        assert!(page.starts_with(b"\xEF\xBB\xBF \n<!-- made by a peko --><!doctype html><script>"));
        assert!(page.ends_with(b"</script><p>x</p>"));

        // A comment with no doctype after it, and one never closed: the
        // gate goes first.
        let page = with_gate(b"<!-- note --><script>mine()</script>");
        assert!(page.starts_with(b"<script>// The gate"));
        let page = with_gate(b"<!-- <!doctype html><script>mine()</script>");
        assert!(page.starts_with(b"<script>// The gate"));
        let page = with_gate(b"\xEF\xBB\xBF<p>x</p>");
        assert!(page.starts_with(b"\xEF\xBB\xBF<script>"));
        assert_eq!(with_gate(b""), gate.into_bytes());
    }

    #[test]
    fn previews_only_images_inside_the_peko_folder() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let image = root.path().join("a.png");
        std::fs::write(&image, b"png-bytes").unwrap();
        let text = root.path().join("a.txt");
        std::fs::write(&text, b"hi").unwrap();
        let elsewhere = outside.path().join("b.png");
        std::fs::write(&elsewhere, b"png-bytes").unwrap();

        let url = read_preview(&image.display().to_string(), root.path()).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        let svg = root.path().join("chart.svg");
        std::fs::write(&svg, b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        let url = read_preview(&svg.display().to_string(), root.path()).unwrap();
        assert!(url.starts_with("data:image/svg+xml;base64,"));
        assert!(read_preview(&text.display().to_string(), root.path()).is_err());
        assert!(read_preview(&elsewhere.display().to_string(), root.path()).is_err());
        // `..` cannot climb out.
        let climb = root.path().join("..").join(
            elsewhere
                .strip_prefix(outside.path().parent().unwrap())
                .unwrap(),
        );
        assert!(read_preview(&climb.display().to_string(), root.path()).is_err());
    }

    #[test]
    fn previews_an_image_about_to_be_sent_wherever_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("pasted.png");
        std::fs::write(&image, b"png-bytes").unwrap();
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, b"hi").unwrap();

        let url = pending_preview(&image.display().to_string()).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        // Images only, and only files named in full.
        assert!(pending_preview(&text.display().to_string()).is_err());
        assert!(pending_preview("pasted.png").is_err());
        assert!(pending_preview(&dir.path().display().to_string()).is_err());
        let big = dir.path().join("big.png");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_PREVIEW_BYTES + 1)
            .unwrap();
        assert!(pending_preview(&big.display().to_string()).is_err());
    }

    #[test]
    fn a_pasted_file_is_staged_under_a_safe_name() {
        use base64::Engine as _;
        let dir = tempfile::tempdir().unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"png-bytes");
        let path = stage(dir.path(), "../screen shot.png", &data).unwrap();
        assert!(path.starts_with(dir.path()));
        assert_eq!(path.file_name().unwrap(), "_screen_shot.png");
        assert_eq!(std::fs::read(&path).unwrap(), b"png-bytes");
        assert!(stage(dir.path(), "x.png", "not base64!").is_err());
    }
}
