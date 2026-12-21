//! Web links open in the browser, never in the app's window.
//!
//! The app's pages are served from its own origin (`tauri://localhost`,
//! `http://tauri.localhost` on Windows, the Vite server in development)
//! and its custom schemes. A click on a link to anywhere else, from a
//! peko's reply or from any other page, would load that site in place of
//! the app with no way back. The navigation is refused here and the URL
//! handed to the system's default browser instead.

use tauri::{plugin::TauriPlugin, Manager, Runtime, Url};
use tauri_plugin_opener::OpenerExt;

/// Whether `url` is part of the app, so the window may load it. `dev`
/// is the development server the app is served from, when it is.
///
/// A custom scheme reached over `http(s)://<scheme>.localhost` (the app's
/// pages, the asset and IPC protocols, a peko's pages on Windows and
/// Android) belongs to the app. Any other `localhost` address is someone's
/// server, such as one a peko started, and opens in the browser.
pub fn is_app_url(url: &Url, dev: Option<&Url>) -> bool {
    match url.scheme() {
        "http" | "https" => {
            if dev.is_some_and(|dev| dev.origin() == url.origin()) {
                return true;
            }
            url.host_str()
                .is_some_and(|host| host.ends_with(".localhost"))
        }
        // Links that a browser hands to another app: let the system
        // choose it, as for web pages.
        "mailto" | "tel" => false,
        // `tauri:`, `asset:`, `pekopage:`, `about:`, `data:`, `blob:` …
        _ => true,
    }
}

/// The plugin that refuses navigation away from the app and opens it in
/// the browser.
pub fn plugin<R: Runtime>() -> TauriPlugin<R> {
    tauri::plugin::Builder::new("external-links")
        .on_navigation(|webview, url| {
            let dev = if tauri::is_dev() {
                webview.config().build.dev_url.clone()
            } else {
                None
            };
            if is_app_url(url, dev.as_ref()) {
                return true;
            }
            if let Err(e) = webview.opener().open_url(url.as_str(), None::<&str>) {
                eprintln!("[peko-desktop] could not open {url} in the browser: {e}");
            }
            false
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(url: &str) -> bool {
        is_app_url(&Url::parse(url).unwrap(), None)
    }

    #[test]
    fn the_apps_own_pages_stay_in_the_window() {
        assert!(app("tauri://localhost/"));
        assert!(app("http://tauri.localhost/chat/abc"));
        assert!(app("https://tauri.localhost/"));
        assert!(app("http://pekopage.localhost/x/index.html"));
        assert!(app("pekopage://localhost/x/index.html"));
        assert!(app("about:blank"));
    }

    #[test]
    fn the_development_server_is_the_app_and_other_local_servers_are_not() {
        let dev = Url::parse("http://localhost:1420").unwrap();
        let page = Url::parse("http://localhost:1420/chat/abc").unwrap();
        let other = Url::parse("http://localhost:3000/").unwrap();
        assert!(is_app_url(&page, Some(&dev)));
        assert!(!is_app_url(&other, Some(&dev)));
        assert!(!is_app_url(&page, None));
    }

    #[test]
    fn web_links_go_to_the_browser() {
        assert!(!app("https://github.com/peko-labs/peko/issues/775"));
        assert!(!app("http://example.com/"));
        assert!(!app("https://localhost.example.com/"));
        assert!(!app("http://127.0.0.1:8080/"));
        assert!(!app("mailto:someone@example.com"));
    }
}
