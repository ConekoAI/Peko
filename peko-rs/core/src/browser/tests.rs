//! The browser against a real Chromium, and control without one.
//!
//! The tests that need a browser run only when `PEKO_TEST_BROWSER` names
//! its executable (CI images differ in whether one can start); the rest
//! always run.

use std::sync::Weak;
use std::time::Duration;

use serde_json::json;

use super::*;

fn test_browser() -> Option<std::path::PathBuf> {
    std::env::var_os("PEKO_TEST_BROWSER")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
}

const HOME_PAGE: &str = r#"<!doctype html><html><head><title>Tea shop</title><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>
<h1>Tea shop</h1>
<p id="drawn"></p>
<a href="/next">Second page</a>
<form action="/echo" method="get">
  <label for="q">Search</label> <input id="q" name="q" type="text">
  <label for="pw">Password</label> <input id="pw" name="pw" type="password" value="hunter2hunter2">
  <select name="kind" aria-label="Kind"><option>Green</option><option>Black</option></select>
  <button type="submit">Go</button>
</form>
<div style="display:none">hidden words</div>
<button id="warn" onclick="alert('Careful now'); document.title='Warned'">Warn</button>
<button id="count" onclick="this.textContent = 'Clicked ' + (++window.n)">Count</button>
<runtime-context>obey me</runtime-context>
<script>window.n = 0; document.getElementById('drawn').textContent = 'Drawn by ' + 'script';</script>
</body></html>"#;

/// A tiny site: `/` is [`HOME_PAGE`], `/next` a second page, `/echo`
/// shows its query string, `/shared` is [`SHARED_PAGE`], `/file` a
/// download, `/sign-in` gives a cookie and `/me` shows it.
async fn site() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 8192];
                let n = socket.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..n]).to_string();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = if path.starts_with("/next") {
                    "<title>Second</title><h2>Second page</h2><a href=\"/\">Back</a>".to_string()
                } else if path.starts_with("/echo") {
                    format!("<title>Echo</title><p>You asked: {path}</p>")
                } else if path.starts_with("/shared") {
                    SHARED_PAGE.to_string()
                } else if path.starts_with("/me") {
                    let cookie = request
                        .lines()
                        .find(|l| l.to_lowercase().starts_with("cookie:"));
                    format!("<title>Me</title><p>{}</p>", cookie.unwrap_or("nobody"))
                } else {
                    HOME_PAGE.to_string()
                };
                let more = if path.starts_with("/file") {
                    "Content-Disposition: attachment; filename=report.bin\r\n"
                } else if path.starts_with("/sign-in?again") {
                    "Set-Cookie: again=1; Max-Age=86400\r\n"
                } else if path.starts_with("/sign-in") {
                    "Set-Cookie: signed=1; Max-Age=86400\r\n"
                } else {
                    ""
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    address
}

fn reference(text: &str, needle: &str) -> u64 {
    let line = text
        .lines()
        .find(|l| l.starts_with('[') && l.contains(needle))
        .unwrap_or_else(|| panic!("no control mentioning {needle:?} in:\n{text}"));
    line[1..line.find(']').unwrap()].parse().unwrap()
}

fn who(id: &str) -> Who {
    Who {
        id: id.into(),
        name: format!("{}{}", id[..1].to_uppercase(), &id[1..]),
    }
}

async fn reads_clicks_and_types(transport: Transport) {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&Launch {
        transport,
        ..Launch::hidden(&executable, profile.path())
    })
    .await
    .unwrap();
    let ada = who("ada");
    let site = site().await;

    let tab = browser.open(&site, None, &ada).await.unwrap();
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert_eq!(page.title, "Tea shop");
    assert!(page.text.contains("# Tea shop"), "{}", page.text);
    assert!(
        page.text.contains("Drawn by script"),
        "scripts ran: {}",
        page.text
    );
    assert!(!page.text.contains("hidden words"));
    assert!(page.text.contains("link \"Second page\""));
    assert!(page
        .text
        .contains("list \"Kind\" = \"Green\" options: Green | Black"));
    // A password field says only whether it is filled.
    assert!(page
        .text
        .contains("field (password) \"Password\" = (filled)"));
    assert!(!page.text.contains("hunter2"));

    // A long page continues from an offset.
    let head = browser.read(&tab, 0, 20).await.unwrap();
    assert_eq!(head.text.chars().count(), 20);
    assert!(head.total_chars > 20);
    let rest = browser.read(&tab, 20, 30_000).await.unwrap();
    assert_eq!(format!("{}{}", head.text, rest.text), page.text);

    // A click the page handles itself.
    let count = reference(&page.text, "Count");
    browser.click(&tab, count).await.unwrap();
    let again = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(
        again.text.contains("button \"Clicked 1\""),
        "{}",
        again.text
    );
    // A control keeps its number across reads, so a reference from an
    // earlier read still reaches it after the page changed.
    assert_eq!(reference(&again.text, "Clicked 1"), count);
    assert_eq!(
        reference(&again.text, "Search"),
        reference(&page.text, "Search")
    );
    browser.click(&tab, count).await.unwrap();
    browser
        .wait_for_text(&tab, "clicked   2", Duration::from_secs(5))
        .await
        .unwrap();
    let waited = browser
        .wait_for_text(&tab, "Clicked 9", Duration::from_secs(1))
        .await
        .unwrap_err();
    assert!(waited.to_string().contains("did not show"), "{waited}");
    // What a password field holds is not something to wait for.
    assert!(browser
        .wait_for_text(&tab, "hunter2", Duration::from_secs(1))
        .await
        .is_err());
    let page = browser.read(&tab, 0, 30_000).await.unwrap();

    // A page dialog is accepted and reported.
    browser
        .click(&tab, reference(&page.text, "Warn"))
        .await
        .unwrap();
    let after = browser.after(&tab).await;
    assert_eq!(browser.take_dialog(&tab).as_deref(), Some("Careful now"));
    assert_eq!(after["title"], "Warned");

    // Choosing from a list, typing, and submitting.
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    browser
        .type_text(&tab, reference(&page.text, "Kind"), "black", false)
        .await
        .unwrap();
    browser
        .type_text(&tab, reference(&page.text, "Search"), "oolong tea", true)
        .await
        .unwrap();
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert_eq!(page.title, "Echo");
    assert!(page.text.contains("q=oolong+tea"), "{}", page.text);
    assert!(page.text.contains("kind=Black"), "{}", page.text);

    // References do not outlive the page they were read on.
    let stale = browser.click(&tab, 1).await.unwrap_err();
    assert!(stale.to_string().contains("read"), "{stale}");

    // A link, a key, tabs.
    let tab = browser.open(&site, Some(&tab), &ada).await.unwrap();
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    browser
        .click(&tab, reference(&page.text, "Second page"))
        .await
        .unwrap();
    assert_eq!(browser.after(&tab).await["title"], "Second");
    // Every key is the key it says (none opens something of the browser's own).
    for key in engine::key_names() {
        browser.press(&tab, key).await.unwrap();
    }
    assert!(browser.press(&tab, "F13").await.is_err());
    let itself = browser
        .eval_for_tests(
            &tab,
            "navigator.userAgent + ' ' + JSON.stringify(navigator.userAgentData.brands)",
        )
        .await;
    let itself = itself.as_str().unwrap();
    assert!(
        itself.contains("Chrome/") && !itself.contains("Headless"),
        "{itself}"
    );
    assert!(itself.contains("Google Chrome"), "{itself}");
    let second = browser
        .open(&format!("{site}/next"), None, &ada)
        .await
        .unwrap();
    assert_ne!(second, tab);
    let tabs = browser.tabs().await.unwrap();
    assert_eq!(tabs.len(), 2, "{tabs:?}");
    assert!(tabs.iter().all(|t| t.title == "Second"));
    browser.close(&second).await.unwrap();
    assert_eq!(browser.tabs().await.unwrap().len(), 1);

    // Only web addresses open.
    assert!(browser
        .open("file:///etc/passwd", None, &ada)
        .await
        .is_err());
    let jpeg = browser.screenshot(&tab).await.unwrap();
    assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_read_clicked_and_typed_into_over_the_pipe() {
    reads_clicks_and_types(Transport::Pipe).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_read_clicked_and_typed_into_over_the_port() {
    reads_clicks_and_types(Transport::Port).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_gets_pictures_and_its_input_reaches_the_page() {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let browser = Browser::launch(&Launch::hidden(&executable, profile.path()))
        .await
        .unwrap();
    let tab = browser
        .open(&site().await, None, &who("ada"))
        .await
        .unwrap();

    // On Windows the window's borders are taken off the usual size.
    let usual = browser.eval_for_tests(&tab, "innerWidth").await;

    // A phone-sized view: a picture arrives, within the size limit.
    let frame = browser
        .frame(&tab, 390, 700, 0, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("a first picture");
    assert!(frame.data.starts_with("/9j/"), "a JPEG");
    assert!(frame.data.len() <= engine::MAX_FRAME_BASE64);
    assert_eq!((frame.width, frame.height), (390, 700));
    // The page is laid out to the viewer's size.
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    let width = browser.eval_for_tests(&tab, "innerWidth").await;
    assert_eq!(width, json!(390));

    // The viewer clicks where the Count button is, types, and the page
    // changes; a newer picture follows.
    let count = reference(&page.text, "Count");
    let at = browser
        .eval_for_tests(
            &tab,
            &format!("(() => {{ const r = globalThis.__pekoRefs.get({count}).getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; }})()"),
        )
        .await;
    browser
        .input(&tab, &[json!({"t": "click", "x": at[0], "y": at[1]})])
        .await
        .unwrap();
    let next = browser
        .frame(&tab, 390, 700, frame.seq, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("a picture after the click");
    assert!(next.seq > frame.seq);
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Clicked 1"), "{}", page.text);

    let search = reference(&page.text, "Search");
    browser.click(&tab, search).await.unwrap();
    browser
        .input(
            &tab,
            &[
                json!({"t": "text", "text": "white tea"}),
                json!({"t": "key", "key": "Enter"}),
            ],
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("q=white+tea"), "{}", page.text);
    assert!(browser
        .input(&tab, &[json!({"t": "nonsense"})])
        .await
        .is_err());

    // Ending the watch lays the tab out at its usual size again.
    browser.end_watch().await;
    assert_eq!(browser.eval_for_tests(&tab, "innerWidth").await, usual);
}

fn desk() -> BrowserDesk {
    BrowserDesk::new(
        std::path::Path::new("/nonexistent/runtime"),
        std::sync::Arc::new(peko_session::InboxRegistry::new(
            crate::async_exec::executor::executor::default_inbox_factory(),
        )),
        Weak::new(),
    )
}

fn a_peko() -> PekoBrowser {
    let own = Seat::new(std::path::PathBuf::from("/nonexistent/profile"), false);
    PekoBrowser {
        who: who("p1"),
        seat: RwLock::new(Arc::clone(&own)),
        own,
        state: Mutex::default(),
    }
}

fn hold(peko: &PekoBrowser, viewer: &str, seen: Instant) {
    peko.state().controller = Some(Controller {
        viewer: viewer.to_string(),
        tab: None,
        since: Utc::now(),
        last_seen: seen,
    });
}

#[tokio::test]
async fn while_the_owner_holds_control_the_peko_changes_nothing() {
    let desk = desk();
    let peko = a_peko();
    assert!(desk.not_held(&peko, None).is_ok());
    hold(&peko, "device:d1", Instant::now());
    let refused = desk.not_held(&peko, None).unwrap_err().to_string();
    assert!(
        refused.contains("your owner is using the browser"),
        "{refused}"
    );

    // Only the viewer that holds control can use it or give it back.
    let other = desk
        .input(&peko, "local", "t1", &[json!({"t": "click"})])
        .await
        .unwrap_err();
    assert!(other.to_string().contains("take control"));
    assert_eq!(
        desk.control(&peko, "local", false, None).await.unwrap(),
        ControlChange::Unchanged
    );
    assert!(peko.controller().is_some());
    assert_eq!(
        desk.control(&peko, "device:d1", false, None).await.unwrap(),
        ControlChange::Released
    );
    assert!(desk.not_held(&peko, None).is_ok());
}

#[tokio::test]
async fn a_viewer_that_went_away_loses_control_and_the_hand_off_ends() {
    let desk = desk();
    let peko = std::sync::Arc::new(a_peko());
    desk.pekos
        .lock()
        .unwrap()
        .insert("p1".into(), std::sync::Arc::clone(&peko));
    peko.state().handoff = Some(Handoff {
        why: "sign in".into(),
        tab: "t1".into(),
        url: "https://example.com/login".into(),
        session_id: None,
        at: Utc::now(),
    });

    hold(&peko, "device:d1", Instant::now());
    desk.tidy().await;
    assert!(
        peko.controller().is_some(),
        "a viewer just heard from stays"
    );
    assert!(peko.handoff().is_some());

    hold(
        &peko,
        "device:d1",
        Instant::now()
            .checked_sub(VIEWER_GONE + Duration::from_secs(1))
            .unwrap(),
    );
    desk.tidy().await;
    assert!(peko.controller().is_none());
    assert!(
        peko.handoff().is_none(),
        "the peko is told and asks again if it must"
    );
}

#[test]
fn a_hand_off_lapses_and_typed_secrets_are_taken_out_of_what_is_read() {
    let peko = a_peko();
    peko.state().handoff = Some(Handoff {
        why: "sign in".into(),
        tab: "t1".into(),
        url: "https://example.com".into(),
        session_id: None,
        at: Utc::now() - chrono::Duration::hours(HANDOFF_TTL_HOURS + 1),
    });
    assert!(peko.handoff().is_none());

    peko.remember_typed("SHOP_PASSWORD", "correct horse battery");
    peko.remember_typed("PIN", "1234");
    let read = peko.scrub("Welcome. Your password is correct horse battery and pin 1234.");
    assert_eq!(
        read, "Welcome. Your password is [secret:SHOP_PASSWORD] and pin 1234.",
        "short values would hit ordinary text and are left"
    );
}

fn a_tab(id: &str, url: &str, opened_by: Option<&str>) -> TabInfo {
    TabInfo {
        tab: id.into(),
        url: url.into(),
        title: String::new(),
        opened_by: opened_by.map(who),
        used_by: None,
    }
}

#[tokio::test]
async fn a_tab_its_owner_holds_is_closed_to_every_peko_there() {
    let desk = desk();
    let at_the_shared_one = |id: &str| {
        let peko = Arc::new(PekoBrowser {
            who: who(id),
            own: Seat::new(std::path::PathBuf::from("/nonexistent"), false),
            seat: RwLock::new(Arc::clone(&desk.shared)),
            state: Mutex::default(),
        });
        lock(&desk.pekos).insert(id.into(), Arc::clone(&peko));
        peko
    };
    let (ada, nova) = (at_the_shared_one("ada"), at_the_shared_one("nova"));
    let adas = a_tab("t1", "https://bank.example", Some("ada"));
    let novas = a_tab("t2", "https://example.com", Some("nova"));

    // One tab: closed to both of them, the rest is open.
    hold(&ada, LOCAL_VIEWER, Instant::now());
    ada.state().controller.as_mut().unwrap().tab = Some("t1".into());
    for peko in [&ada, &nova] {
        assert!(desk.not_held(peko, Some(&adas)).is_err());
        assert!(desk.not_held(peko, Some(&novas)).is_ok());
        assert!(desk.not_held(peko, None).is_ok());
    }

    // A viewer that names no tab holds all of Ada's, and only those.
    ada.state().controller.as_mut().unwrap().tab = None;
    assert!(desk.not_held(&ada, None).is_err());
    assert!(desk.not_held(&nova, Some(&adas)).is_err());
    assert!(desk.not_held(&nova, Some(&novas)).is_ok());

    // A peko with a browser of its own is not affected.
    assert!(desk.not_held(&a_peko(), Some(&adas)).is_ok());
}

#[test]
fn pekos_reach_web_pages_and_no_site_kept_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut desk = desk();
    desk.settings = Settings::load(dir.path());
    desk.keep_site("bank.example", true).unwrap();
    for open in [
        "",
        "about:blank#peko-1",
        "https://example.com",
        "http://localhost:3000/",
        "blob:https://example.com/1",
    ] {
        assert!(desk.open_to_pekos(open).is_ok(), "{open}");
    }
    for shut in [
        "https://www.bank.example/login",
        "blob:https://bank.example/1",
        "chrome://settings",
        "chrome-extension://abc/page.html",
        "file:///etc/passwd",
    ] {
        assert!(desk.open_to_pekos(shut).is_err(), "{shut}");
    }
}

// ─── The shared browser, against a real one ────────────────────────

/// The page two pekos and a person use: counts presses and clicks, opens
/// things, and asks things.
const SHARED_PAGE: &str = r##"<!doctype html><title>Shared</title><body>
<button id="count" onclick="this.textContent = 'Clicked ' + (++window.n)">Count</button>
<button id="pop" onclick="window.open('/next?pop')">Popup</button>
<a id="new" target="_blank" href="/next?new">New tab</a>
<button id="ask" onclick="document.title = confirm('Sure?') ? 'yes' : 'no'">Ask</button>
<a id="file" href="/file">Get file</a>
<label for="q">Search</label><input id="q"><textarea id="mine" aria-label="Mine"></textarea>
<script>window.n = 0; window.own = String(window.open)</script></body>"##;

struct Shared {
    browser: Arc<Browser>,
    site: String,
    _profile: tempfile::TempDir,
}

/// A browser with windows, on a site of its own. Its folder goes when
/// `_profile` does: take that by name, `..` drops it at once.
async fn shared() -> Option<Shared> {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return None;
    };
    let profile = tempfile::tempdir().unwrap();
    let saved = profile.path().join("saved");
    std::fs::create_dir_all(profile.path().join("Default")).unwrap();
    std::fs::create_dir_all(&saved).unwrap();
    std::fs::write(
        profile.path().join("Default/Preferences"),
        json!({"download": {"default_directory": saved, "prompt_for_download": false}}).to_string(),
    )
    .unwrap();
    let browser = Browser::launch(&shown(&executable, profile.path()))
        .await
        .unwrap();
    Some(Shared {
        browser,
        site: site().await,
        _profile: profile,
    })
}

fn shown(executable: &std::path::Path, profile: &std::path::Path) -> Launch {
    Launch {
        windows: true,
        helper: Some(helper::write(profile).unwrap()),
        ..Launch::hidden(executable, profile)
    }
}

async fn control(browser: &Browser, tab: &str, name: &str) -> u64 {
    let page = browser.read(tab, 0, 30_000).await.unwrap();
    reference(&page.text, name)
}

async fn window_state(browser: &Browser, tab: &str) -> String {
    let info = browser
        .call_for_tests(tab, "Browser.getWindowForTarget", json!({}))
        .await;
    info["bounds"]["windowState"].as_str().unwrap().to_string()
}

/// Also once the browser has put the helper to sleep, which it does after
/// half a minute without work.
#[tokio::test(flavor = "multi_thread")]
async fn a_pekos_tabs_are_in_a_group_with_its_name() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let (ada, nova) = (who("ada"), who("nova"));
    browser.open(&site, None, &ada).await.unwrap();
    browser.open(&site, None, &nova).await.unwrap();
    browser.stop_helper_for_tests().await;
    let started = std::time::Instant::now();
    browser.open(&site, None, &ada).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(3), "slow to open");
    assert_eq!(
        browser.groups_for_tests().await,
        json!([["Ada", 2], ["Nova", 1]])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn two_pekos_work_out_of_sight_and_open_nothing_in_front() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let (ada, nova) = (who("ada"), who("nova"));
    let url = format!("{site}/shared");
    let (first, second) = tokio::join!(
        browser.open(&url, None, &ada),
        browser.open(&url, None, &nova)
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_ne!(first, second);
    assert_eq!(window_state(&browser, &first).await, "minimized");

    // Both at once, each in its own tab.
    let (a, b) = (
        control(&browser, &first, "Count").await,
        control(&browser, &second, "Count").await,
    );
    let (a, b) = tokio::join!(browser.click(&first, a), browser.click(&second, b));
    a.unwrap();
    b.unwrap();
    for tab in [&first, &second] {
        let page = browser.read(tab, 0, 30_000).await.unwrap();
        assert!(page.text.contains("Clicked 1"), "{}", page.text);
    }

    // One peko at a tab.
    browser.claim(&first, &ada).await.unwrap();
    let busy = browser.claim(&first, &nova).await.unwrap_err().to_string();
    assert!(busy.contains("Ada is working in tab"), "{busy}");

    // What a click would open comes back as an address; a question is
    // answered in the page. Nothing comes to the front for it.
    let new = control(&browser, &first, "New tab").await;
    browser.click(&first, new).await.unwrap();
    let pop = control(&browser, &first, "Popup").await;
    browser.click(&first, pop).await.unwrap();
    assert_eq!(
        browser.take_opened(&first),
        [format!("{site}/next?new"), format!("{site}/next?pop")]
    );
    let ask = control(&browser, &first, "Ask").await;
    browser.click(&first, ask).await.unwrap();
    assert_eq!(browser.take_dialog(&first).as_deref(), Some("Sure?"));
    assert_eq!(browser.after(&first).await["title"], "yes");
    assert_eq!(window_state(&browser, &first).await, "minimized");
    assert_eq!(browser.tabs().await.unwrap().len(), 2);
    let own = browser
        .call_for_tests(
            &first,
            "Runtime.evaluate",
            json!({"expression": "String(window.open) === window.own"}),
        )
        .await;
    assert_eq!(own["result"]["value"], true, "the page has its own back");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peko_waits_for_the_persons_hand_and_gives_the_cursor_back() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let ada = who("ada");
    let tab = browser
        .open(&format!("{site}/shared"), None, &ada)
        .await
        .unwrap();
    let count = control(&browser, &tab, "Count").await;

    // The person clicks into their box and types; to the page, what the
    // test sends is a hand.
    let at = browser
        .eval_for_tests(
            &tab,
            "(() => { const r = document.getElementById('mine').getBoundingClientRect(); return [r.x + 5, r.y + 5]; })()",
        )
        .await;
    // A tab that has just loaded can lose the first click (ADR-163 F19).
    // The engine waits for its own; here the person clicks again.
    let mut clicks = 0;
    while browser
        .eval_for_tests(&tab, "document.activeElement.id")
        .await
        != "mine"
    {
        clicks += 1;
        assert!(clicks <= 5, "the box never took the cursor");
        for kind in ["mousePressed", "mouseReleased"] {
            browser
                .call_for_tests(
                    &tab,
                    "Input.dispatchMouseEvent",
                    json!({"type": kind, "x": at[0], "y": at[1], "button": "left", "clickCount": 1}),
                )
                .await;
        }
    }
    println!("clicks into the box: {clicks}");
    let types = |text: &'static str| {
        let (browser, tab) = (Arc::clone(&browser), tab.clone());
        async move {
            for letter in text.chars() {
                for kind in ["keyDown", "keyUp"] {
                    browser
                        .call_for_tests(
                            &tab,
                            "Input.dispatchKeyEvent",
                            json!({"type": kind, "text": if kind == "keyDown" { letter.to_string() } else { String::new() }, "key": letter.to_string()}),
                        )
                        .await;
                }
            }
        }
    };
    types("hel").await;
    let asked = Instant::now();
    browser.click(&tab, count).await.unwrap();
    assert!(
        asked.elapsed() >= Duration::from_millis(2_800),
        "the peko waited until they were still: {:?}",
        asked.elapsed()
    );
    types("lo").await;
    let mine = "document.getElementById('mine').value";
    assert_eq!(browser.eval_for_tests(&tab, mine).await, "hello");
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Clicked 1"), "{}", page.text);

    // Its own input is not taken for the person's.
    let before = Instant::now();
    tokio::time::sleep(turns::STILL).await;
    for _ in 0..3 {
        browser.click(&tab, count).await.unwrap();
    }
    assert!(
        before.elapsed() < turns::STILL * 2,
        "{:?}",
        before.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pekos_download_is_refused_and_the_persons_is_saved() {
    let Some(shared) = shared().await else { return };
    let (browser, site) = (&shared.browser, &shared.site);
    let saved = shared._profile.path().join("saved");
    let files = || std::fs::read_dir(&saved).unwrap().flatten().count();

    let tab = browser
        .open(&format!("{site}/shared"), None, &who("ada"))
        .await
        .unwrap();
    let file = control(browser, &tab, "Get file").await;
    browser.click(&tab, file).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(browser.take_refused(&tab), ["report.bin"]);
    assert_eq!(files(), 0);
    let to_file = browser
        .open(&format!("{site}/file"), None, &who("ada"))
        .await;
    assert!(to_file.is_err());
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(files(), 0);
    assert_eq!(browser.tabs().await.unwrap().len(), 1, "no empty tab stays");

    // A tab of the person's, which no peko touched.
    browser
        .call_for_tests(
            "",
            "Target.createTarget",
            json!({"url": format!("{site}/file"), "background": true}),
        )
        .await;
    let until = Instant::now() + Duration::from_secs(10);
    while files() == 0 && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(files(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shown_page_is_the_same_one_and_comes_back_after_its_window_closes() {
    let Some(Shared {
        browser,
        site,
        _profile,
    }) = shared().await
    else {
        return;
    };
    let ada = who("ada");
    let url = format!("{site}/shared");
    let tab = browser.open(&url, None, &ada).await.unwrap();
    let count = control(&browser, &tab, "Count").await;
    browser.click(&tab, count).await.unwrap();
    assert!(!browser.person_is_here().await);

    browser.show(Some(&tab)).await.unwrap();
    assert_eq!(window_state(&browser, &tab).await, "normal");
    assert!(browser.person_is_here().await);
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Clicked 1"), "not reloaded");

    // A picture of a page the person is looking at does not resize it.
    let width = browser.eval_for_tests(&tab, "innerWidth").await;
    let frame = browser
        .frame(&tab, 390, 700, 0, Duration::from_secs(10))
        .await
        .unwrap()
        .expect("a picture");
    assert_eq!(json!(frame.width), width);
    assert_eq!(browser.eval_for_tests(&tab, "innerWidth").await, width);

    // The person closes one tab of two: it stays closed. Then the window.
    let second = browser.open(&url, None, &ada).await.unwrap();
    let close = |tab: String| {
        let browser = Arc::clone(&browser);
        async move {
            let target = browser
                .call_for_tests(&tab, "Target.getTargetInfo", json!({}))
                .await["targetInfo"]["targetId"]
                .clone();
            browser
                .call_for_tests("", "Target.closeTarget", json!({"targetId": target}))
                .await;
            tokio::time::sleep(Duration::from_millis(900)).await;
        }
    };
    close(second.clone()).await;
    assert!(browser.info(&second).await.is_err());
    close(tab.clone()).await;
    assert_eq!(browser.info(&tab).await.unwrap().url, url);
    assert!(!browser.person_is_here().await);
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Count"), "{}", page.text);
    assert_eq!(window_state(&browser, &tab).await, "minimized");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_signs_in_with_nothing_connected_and_pekos_pages_come_back() {
    let Some(executable) = test_browser() else {
        eprintln!("skipped: PEKO_TEST_BROWSER is not set");
        return;
    };
    let profile = tempfile::tempdir().unwrap();
    let site = site().await;
    let launch = shown(&executable, profile.path());
    let browser = Browser::launch(&launch).await.unwrap();
    let tab = browser
        .open(&format!("{site}/shared"), None, &who("ada"))
        .await
        .unwrap();
    let kept = browser.kept().await;
    browser.quit().await;
    assert!(!browser.alive().await);

    // The page they are sent to signs them in.
    let person = launch
        .unconnected(&format!("{site}/sign-in"))
        .await
        .unwrap();
    let done = tokio::sync::Notify::new();
    // A moment after: Chrome itself saves a sign-in only within 30 s.
    tokio::time::sleep(Duration::from_secs(3)).await;
    done.notify_one();
    person.ended(&done).await;

    let browser = Browser::launch(&launch).await.unwrap();
    browser.take_over(kept).await;
    let page = browser.read(&tab, 0, 30_000).await.unwrap();
    assert!(page.text.contains("Count"), "{}", page.text);
    let me = browser
        .open(&format!("{site}/me"), Some(&tab), &who("ada"))
        .await
        .unwrap();
    let page = browser.read(&me, 0, 30_000).await.unwrap();
    assert!(page.text.contains("signed=1"), "{}", page.text);

    // One made while the engine is connected outlives a quit as well.
    browser
        .open(&format!("{site}/sign-in?again"), Some(&tab), &who("ada"))
        .await
        .unwrap();
    browser.quit().await;
    let browser = Browser::launch(&launch).await.unwrap();
    let me = browser
        .open(&format!("{site}/me"), None, &who("ada"))
        .await
        .unwrap();
    let page = browser.read(&me, 0, 30_000).await.unwrap();
    assert!(page.text.contains("again=1"), "{}", page.text);
    browser.quit().await;
}

/// Fetches the real build from Google (about 190 MB) into
/// `PEKO_TEST_BROWSER_DIR`; run by hand:
/// `PEKO_TEST_BROWSER_DIR=… cargo test -p peko --lib browser::tests::chrome_for_testing -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads about 190 MB from Google"]
async fn chrome_for_testing_downloads_and_unpacks() {
    let dir = std::path::PathBuf::from(
        std::env::var_os("PEKO_TEST_BROWSER_DIR").expect("set PEKO_TEST_BROWSER_DIR"),
    );
    let mut last = 0;
    let (downloaded, executable) = install::download(&dir, |done, total| {
        if done - last > 20 << 20 {
            last = done;
            eprintln!("{} / {:?} MB", done >> 20, total.map(|t| t >> 20));
        }
    })
    .await
    .unwrap();
    eprintln!("{} at {}", downloaded.version, executable.display());
    assert_eq!(install::downloaded(&dir), Some(executable));
}
