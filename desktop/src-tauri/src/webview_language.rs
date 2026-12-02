//! The language the window's web engine runs in, on Windows.
//!
//! WebView2 draws some text of its own — the right-click menu — and
//! checks spelling in one language only: the one it starts in
//! (MicrosoftEdge/WebView2Feedback#5294). wry starts it in the Windows
//! display language, so on a Chinese Windows the menu is Chinese whatever
//! language the app shows, and nothing is spell-checked: WebView2 has no
//! dictionary for Chinese and checks no other language.
//!
//! The app's own language pick is the better guide. The window sends it
//! here (`webview_language_set`) and the next start passes it to WebView2
//! (`--lang`), so the menu and the spell check follow the app. "System"
//! leaves WebView2 as wry starts it.
//!
//! WebView2 keeps the languages it derived in its profile, and spell
//! checking stays off in a profile first started in a language without a
//! dictionary, even once the language changes. So when the language
//! changes, the profile's language and spelling entries are cleared, and
//! WebView2 derives them again from the new language, as for a new profile.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The pick the window sent: an app language code, absent for "System".
const PICK_FILE: &str = "webview-language";
/// The language the profile last started in: a code, or "system".
const APPLIED_FILE: &str = "webview-language-applied";
const SYSTEM: &str = "system";

/// What wry passes when it is given no arguments; passing any replaces them.
/// See https://github.com/tauri-apps/wry/issues/535 and
/// https://github.com/tauri-apps/tauri/issues/1345.
const WRY_DEFAULT_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

static BROWSER_ARGS: OnceLock<Option<String>> = OnceLock::new();

/// The WebView2 language for an app language code (`src/i18n/languages.ts`),
/// or `None` for a code the app does not have. Only these reach the
/// browser's command line.
fn webview_tag(code: &str) -> Option<&'static str> {
    Some(match code {
        "en" => "en-US",
        "zh-CN" => "zh-CN",
        "zh-TW" => "zh-TW",
        "ja" => "ja",
        "ko" => "ko",
        "es" => "es",
        "fr" => "fr",
        "de" => "de",
        "pt-BR" => "pt-BR",
        "ru" => "ru",
        "it" => "it",
        _ => return None,
    })
}

/// Where the app's WebView2 profile lives (Tauri's default data
/// directory), with the files kept here.
fn app_dir(identifier: &str) -> Option<PathBuf> {
    dirs::data_local_dir().map(|d| d.join(identifier))
}

fn read_trimmed(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The app language to start WebView2 in, `None` for the system's.
fn picked(dir: &Path) -> Option<&'static str> {
    let code = read_trimmed(&dir.join(PICK_FILE))?;
    LANGUAGE_CODES.iter().copied().find(|c| *c == code)
}

const LANGUAGE_CODES: [&str; 11] = [
    "en", "zh-CN", "zh-TW", "ja", "ko", "es", "fr", "de", "pt-BR", "ru", "it",
];

/// Drop the languages WebView2 derived from the language it last started
/// in, and its spell-check switch, so it derives them again. Leaves the
/// rest of the profile alone; a profile that is missing or unreadable is
/// left as it is.
fn clear_profile_languages(preferences: &Path) -> std::io::Result<()> {
    let Ok(text) = std::fs::read_to_string(preferences) else {
        return Ok(());
    };
    let Ok(mut prefs) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(());
    };
    let mut changed = false;
    for (section, key) in [
        ("browser", "enable_spellchecking"),
        ("spellcheck", "dictionaries"),
        ("intl", "selected_languages"),
        ("intl", "accept_languages"),
    ] {
        if let Some(map) = prefs.get_mut(section).and_then(|v| v.as_object_mut()) {
            changed |= map.remove(key).is_some();
        }
    }
    if changed {
        std::fs::write(preferences, serde_json::to_vec(&prefs)?)?;
    }
    Ok(())
}

/// Work out the WebView2 arguments for this start, before any window
/// exists: `None` leaves wry's own. Call once; `browser_args` returns the
/// same for windows made later, which must match (WebView2 refuses
/// windows with other arguments on the same profile).
pub fn startup_args(identifier: &str) -> Option<&'static str> {
    BROWSER_ARGS
        .get_or_init(|| {
            if !cfg!(windows) {
                return None;
            }
            let dir = app_dir(identifier)?;
            let pick = picked(&dir);
            let wanted = pick.unwrap_or(SYSTEM);
            let applied = read_trimmed(&dir.join(APPLIED_FILE));
            // Before this file existed the profile followed the system.
            if applied.as_deref().unwrap_or(SYSTEM) != wanted {
                let preferences = dir.join("EBWebView").join("Default").join("Preferences");
                if let Err(e) = clear_profile_languages(&preferences) {
                    eprintln!("[peko-desktop] could not reset the web view's languages: {e}");
                }
                let _ = std::fs::write(dir.join(APPLIED_FILE), wanted);
            }
            let tag = webview_tag(pick?)?;
            Some(format!("{WRY_DEFAULT_ARGS} --lang={tag}"))
        })
        .as_deref()
}

/// The arguments `startup_args` chose; `None` before it ran or for wry's own.
pub fn browser_args() -> Option<&'static str> {
    BROWSER_ARGS.get().and_then(|a| a.as_deref())
}

/// Remember the app's language pick for the next start: a code from
/// `src/i18n/languages.ts`, or `None` for "System". Takes effect when the
/// app starts again; does nothing off Windows.
#[tauri::command]
pub fn webview_language_set(app: tauri::AppHandle, language: Option<String>) -> Result<(), String> {
    if !cfg!(windows) {
        return Ok(());
    }
    let dir = app_dir(&app.config().identifier)
        .ok_or_else(|| "could not find the app's data folder".to_string())?;
    let path = dir.join(PICK_FILE);
    match language {
        Some(code) => {
            if webview_tag(&code).is_none() {
                return Err(format!("unknown language: {code}"));
            }
            if read_trimmed(&path).as_deref() == Some(code.as_str()) {
                return Ok(());
            }
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::write(&path, code).map_err(|e| e.to_string())
        }
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_app_languages_reach_the_command_line() {
        assert_eq!(webview_tag("en"), Some("en-US"));
        assert_eq!(webview_tag("pt-BR"), Some("pt-BR"));
        assert_eq!(webview_tag("en --remote-debugging-port=9222"), None);
        assert_eq!(webview_tag(""), None);
        for code in LANGUAGE_CODES {
            assert!(webview_tag(code).is_some(), "{code}");
        }
    }

    #[test]
    fn a_saved_pick_is_read_back_and_junk_is_ignored() {
        let dir = std::env::temp_dir().join(format!("peko-wvlang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(PICK_FILE), "fr\n").unwrap();
        assert_eq!(picked(&dir), Some("fr"));
        std::fs::write(dir.join(PICK_FILE), "xx").unwrap();
        assert_eq!(picked(&dir), None);
        std::fs::remove_file(dir.join(PICK_FILE)).unwrap();
        assert_eq!(picked(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clearing_drops_only_the_language_entries() {
        let dir = std::env::temp_dir().join(format!("peko-wvprefs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Preferences");
        std::fs::write(
            &path,
            r#"{"browser":{"enable_spellchecking":false,"theme":{"x":1}},
                "spellcheck":{"dictionaries":[],"use_spelling_service":false},
                "intl":{"selected_languages":"zh-CN","accept_languages":"zh-CN"},
                "other":1}"#,
        )
        .unwrap();
        clear_profile_languages(&path).unwrap();
        let prefs: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            prefs,
            serde_json::json!({
                "browser": {"theme": {"x": 1}},
                "spellcheck": {"use_spelling_service": false},
                "intl": {},
                "other": 1
            })
        );
        // A missing profile is fine.
        clear_profile_languages(&dir.join("nope")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
