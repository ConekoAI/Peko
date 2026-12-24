//! One running browser: its tabs, reading and acting on a page, and the
//! picture of a tab a viewer watches (ADR-119 D1, D2, D5; ADR-163).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use tokio::process::Child;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Notify;

use super::cdp::{Cdp, Event};
use super::launch::{Launch, QUIT_WAIT, REWRITES, START_WAIT};
use super::turns::{self, Hand, Input};
use super::{helper, quiet};
use crate::tools::builtin::process::KillTreeOnDrop;

/// The size a tab is laid out to when no viewer says otherwise.
pub const DEFAULT_WIDTH: u32 = 1280;
pub const DEFAULT_HEIGHT: u32 = 800;

/// Most tabs one peko keeps open.
pub const MAX_TABS: usize = 12;

/// The largest picture of a page sent to a viewer, as base64 text
/// (256 KiB of JPEG).
pub const MAX_FRAME_BASE64: usize = 256 * 1024 * 4 / 3;

/// How long a page may take to finish loading before it is read as it is.
const LOAD_WAIT: Duration = Duration::from_secs(15);

/// How long what covers a control has to go away (a dialog fades out)
/// before a click on it is refused.
const UNCOVERED_WITHIN: Duration = Duration::from_secs(1);

/// The same for a field that is typed into: it is reached without a click
/// too.
const FIELD_UNCOVERED_WITHIN: Duration = Duration::from_millis(300);

/// How long after its last action in a tab a peko still counts as working
/// there: another one waits for it to be done.
const STILL_WORKING: Duration = Duration::from_mins(1);

/// How long after a peko's action a page's dialog still counts as its doing.
const ITS_DOING: Duration = Duration::from_secs(5);

/// How long to wait after a tab closed to see whether its window did.
const WINDOW_CLOSES: Duration = Duration::from_millis(400);

/// The peko an action is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Who {
    pub id: String,
    pub name: String,
}

/// One tab.
#[derive(Debug, Clone, Default)]
struct Tab {
    /// `None` while the page is put away: the person closed the window it
    /// was in, or the browser restarted. Its next use opens it again.
    target: Option<String>,
    attached: Option<Attached>,
    url: String,
    title: String,
    /// The window it was last seen in.
    window: Option<i64>,
    /// The peko that opened it; `None` for the person's.
    opened_by: Option<Who>,
    /// The peko that last used it.
    used_by: Option<(Who, Instant)>,
}

/// The engine's hold on a tab. The person's tabs have none until a peko
/// is pointed at them.
#[derive(Debug, Clone)]
struct Attached {
    id: String,
    target: String,
    session: String,
    /// The isolated script context reads and clicks share; gone after a
    /// navigation.
    world: Option<i64>,
}

/// A tab as it is listed.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct TabInfo {
    pub tab: String,
    pub url: String,
    pub title: String,
    /// The peko that opened it, and the one that last used it.
    #[serde(skip)]
    pub opened_by: Option<Who>,
    #[serde(skip)]
    pub used_by: Option<Who>,
}

/// A page as text.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub url: String,
    pub title: String,
    pub text: String,
    /// Characters of the page's text in all.
    pub total_chars: usize,
}

/// One picture of a watched tab.
#[derive(Debug, Clone)]
pub struct Frame {
    pub seq: u64,
    pub tab: String,
    pub width: u32,
    pub height: u32,
    /// JPEG, base64.
    pub data: Arc<str>,
}

struct Watch {
    tab: String,
    session: String,
    width: u32,
    height: u32,
    /// The person can see the page here, so it keeps its own size.
    in_window: bool,
    quality: u32,
    latest: Option<Frame>,
    last_asked: Instant,
}

#[derive(Default)]
struct Tabs {
    by_id: BTreeMap<String, Tab>,
    next: u32,
}

impl Tabs {
    fn add(&mut self, tab: Tab) -> String {
        self.next += 1;
        let id = format!("t{}", self.next);
        self.by_id.insert(id.clone(), tab);
        id
    }

    fn at(&self, target: &str) -> Option<&String> {
        self.by_id
            .iter()
            .find(|(_, tab)| tab.target.as_deref() == Some(target))
            .map(|(id, _)| id)
    }
}

/// What a tab did since the peko last asked.
#[derive(Debug, Default)]
struct Happened {
    /// What a dialog said.
    dialog: Option<String>,
    /// A dialog the person has to answer, which holds the page up.
    waiting: Option<String>,
    /// Addresses a click would have opened in new tabs.
    opened: Vec<String>,
    /// Files whose download was refused.
    refused: Vec<String>,
}

/// The tabs of a browser that ended, to open again in the next one.
#[derive(Debug, Clone, Default)]
pub struct Kept {
    pekos: Vec<(String, Tab)>,
    next: u32,
    /// Addresses of the person's own tabs.
    pub persons: Vec<String>,
}

impl Kept {
    /// Whether any of them is a peko's.
    pub fn has_pekos(&self) -> bool {
        !self.pekos.is_empty()
    }

    /// Drop the pages peko `id` opened. Returns whether there were any.
    pub fn forget_pages_of(&mut self, id: &str) -> bool {
        let before = self.pekos.len();
        let its_own = |tab: &Tab| tab.opened_by.as_ref().is_some_and(|who| who.id == id);
        self.pekos.retain(|(_, tab)| !its_own(tab));
        self.pekos.len() < before
    }
}

/// A running browser.
pub struct Browser {
    cdp: Arc<Cdp>,
    /// Whether it has windows a person can open.
    windows: bool,
    tabs: tokio::sync::Mutex<Tabs>,
    user_agent: String,
    /// `158.0.8127.36`
    full_version: String,
    watch: Mutex<Option<Watch>>,
    seq: AtomicU64,
    frame_ready: Notify,
    happened: Mutex<HashMap<String, Happened>>,
    /// The person's hand on each tab the engine listens in.
    hands: Mutex<HashMap<String, Hand>>,
    /// Which tab a session belongs to: its page, or a frame of another site.
    sessions: Mutex<HashMap<String, String>>,
    /// The tab each new tab was opened from.
    openers: Mutex<HashMap<String, String>>,
    /// Downloads that were refused, by the browser's name for them.
    refused: Mutex<HashSet<String>>,
    /// The session of the helper that names tab groups.
    helper: tokio::sync::Mutex<Option<String>>,
    helper_dir: Option<PathBuf>,
    launch: Launch,
    /// Pages of pekos' tabs that were closed: one that only downloads
    /// closes before the download is told of.
    closed: Mutex<HashSet<String>>,
    child: tokio::sync::Mutex<Child>,
    _tree: KillTreeOnDrop,
}

impl std::fmt::Debug for Browser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Browser").finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The page tabs in the browser's list of everything open.
fn pages(targets: &Value) -> impl Iterator<Item = &Value> {
    targets["targetInfos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "page")
}

fn text_of(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

impl Browser {
    /// Start a browser and connect to it.
    pub async fn launch(launch: &Launch) -> Result<Arc<Self>> {
        let (cdp, child, tree) = launch.connected().await?;
        let version =
            tokio::time::timeout(START_WAIT, cdp.call(None, "Browser.getVersion", json!({})))
                .await
                .map_err(|_| anyhow!("the browser did not start in time"))??;
        // It is Chrome; a headless one names itself differently and many
        // sites turn that name away.
        let user_agent = version["userAgent"]
            .as_str()
            .unwrap_or_default()
            .replace("HeadlessChrome", "Chrome");
        let full_version = version["product"]
            .as_str()
            .and_then(|p| p.split('/').nth(1))
            .unwrap_or_default()
            .to_string();
        let browser = Arc::new(Self {
            cdp,
            windows: launch.windows,
            tabs: tokio::sync::Mutex::default(),
            user_agent,
            full_version,
            watch: Mutex::new(None),
            seq: AtomicU64::new(0),
            frame_ready: Notify::new(),
            happened: Mutex::default(),
            hands: Mutex::default(),
            sessions: Mutex::default(),
            openers: Mutex::default(),
            refused: Mutex::default(),
            helper: tokio::sync::Mutex::default(),
            helper_dir: launch.helper.clone(),
            launch: launch.clone(),
            closed: Mutex::default(),
            child: tokio::sync::Mutex::new(child),
            _tree: tree,
        });
        browser.listen();
        browser
            .cdp
            .call(None, "Target.setDiscoverTargets", json!({"discover": true}))
            .await?;
        // A hidden browser downloads nothing (ADR-119 D2). In one with
        // windows the person may, so each download is looked at as it
        // begins (ADR-163 D7).
        let downloads = if browser.windows {
            json!({"behavior": "default", "eventsEnabled": true})
        } else {
            json!({"behavior": "deny"})
        };
        browser
            .cdp
            .call(None, "Browser.setDownloadBehavior", downloads)
            .await
            .context("set what may be downloaded")?;
        if let Some(dir) = browser.helper_dir.as_ref() {
            if let Err(e) = browser
                .cdp
                .call(None, "Extensions.loadUnpacked", json!({"path": dir}))
                .await
            {
                tracing::warn!("pekos' tabs will not be in named groups: {e:#}");
            }
        }
        Ok(browser)
    }

    /// Whether it has windows a person can open.
    #[must_use]
    pub fn has_windows(&self) -> bool {
        self.windows
    }

    /// Whether the browser still answers.
    pub async fn alive(&self) -> bool {
        self.cdp
            .call(None, "Browser.getVersion", json!({}))
            .await
            .is_ok()
    }

    /// Quit it, once it has written down what it holds (sign-ins among it).
    pub async fn quit(&self) {
        let before = self.launch.cookies_written();
        let soon = chrono::Utc::now().timestamp() + 60;
        let cookies: Vec<Value> = (0..REWRITES)
            .map(|n| {
                json!({
                    "name": "peko_save", "value": n.to_string(),
                    "domain": "peko.invalid", "path": "/", "expires": soon,
                })
            })
            .collect();
        let rewritten = tokio::time::timeout(
            Duration::from_secs(2),
            self.cdp
                .call(None, "Storage.setCookies", json!({"cookies": cookies})),
        )
        .await;
        if matches!(rewritten, Ok(Ok(_))) {
            self.launch
                .cookies_saved(before, Duration::from_secs(3))
                .await;
        }
        // It may be gone before it answers.
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.cdp.call(None, "Browser.close", json!({})),
        )
        .await;
        let mut child = self.child.lock().await;
        if tokio::time::timeout(QUIT_WAIT, child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }

    /// React to what the browser reports. What the person's hand does is
    /// heard apart from the rest, so nothing slow holds it up.
    fn listen(self: &Arc<Self>) {
        let mut events = self.cdp.subscribe();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => {
                        let Some(browser) = weak.upgrade() else { break };
                        browser.on_event(&event).await;
                    }
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });
        let mut events = self.cdp.subscribe();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) if event.method == "Runtime.bindingCalled" => {
                        let Some(browser) = weak.upgrade() else { break };
                        browser.on_hand(&event);
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
        });
    }

    fn on_hand(&self, event: &Event) {
        if event.params["name"] != turns::BINDING {
            return;
        }
        let input = event.params["payload"].as_str().and_then(Input::from_heard);
        let id = event
            .session
            .as_ref()
            .and_then(|session| lock(&self.sessions).get(session).cloned());
        if let (Some(input), Some(id)) = (input, id) {
            if let Some(hand) = lock(&self.hands).get_mut(&id) {
                hand.heard(input, Instant::now());
            }
        }
    }

    async fn on_event(self: &Arc<Self>, event: &Event) {
        let params = &event.params;
        let session = event.session.as_deref();
        match event.method.as_str() {
            "Target.targetCreated" => {
                let info = &params["targetInfo"];
                if let (Some(target), Some(opener)) =
                    (info["targetId"].as_str(), info["openerId"].as_str())
                {
                    // Kept after the tab closes: a download may be told of
                    // later than that.
                    let mut openers = lock(&self.openers);
                    if openers.len() > 1_000 {
                        openers.clear();
                    }
                    openers.insert(target.to_string(), opener.to_string());
                }
            }
            "Target.targetInfoChanged" => {
                let info = &params["targetInfo"];
                let mut tabs = self.tabs.lock().await;
                let id = info["targetId"].as_str().and_then(|t| tabs.at(t)).cloned();
                if let Some(tab) = id.and_then(|id| tabs.by_id.get_mut(&id)) {
                    tab.url = text_of(info, "url");
                    tab.title = text_of(info, "title");
                }
            }
            "Target.targetDestroyed" => {
                if let Some(target) = params["targetId"].as_str() {
                    self.on_closed(target).await;
                }
            }
            "Target.attachedToTarget" => {
                // A frame from another site runs apart from its page.
                let (Some(page), Some(frame)) = (session, params["sessionId"].as_str()) else {
                    return;
                };
                let id = lock(&self.sessions).get(page).cloned();
                if let Some(id) = id {
                    lock(&self.sessions).insert(frame.to_string(), id);
                    self.hear(frame).await;
                }
            }
            "Target.detachedFromTarget" => {
                let Some(gone) = params["sessionId"].as_str() else {
                    return;
                };
                lock(&self.sessions).remove(gone);
                for tab in self.tabs.lock().await.by_id.values_mut() {
                    if tab.attached.as_ref().is_some_and(|a| a.session == gone) {
                        tab.attached = None;
                    }
                }
            }
            "Page.javascriptDialogOpening" => {
                if let Some(session) = session {
                    self.on_dialog(session, params).await;
                }
            }
            "Page.javascriptDialogClosed" => {
                let id = session.and_then(|s| lock(&self.sessions).get(s).cloned());
                if let Some(id) = id {
                    lock(&self.happened).entry(id).or_default().waiting = None;
                }
            }
            "Page.frameNavigated" if params["frame"]["parentId"].is_null() => {
                for tab in self.tabs.lock().await.by_id.values_mut() {
                    if let Some(attached) = tab.attached.as_mut() {
                        if Some(attached.session.as_str()) == session {
                            attached.world = None;
                        }
                    }
                }
            }
            "Browser.downloadWillBegin" => self.on_download(params).await,
            "Browser.downloadProgress" if params["state"] == "completed" => {
                // Too quick to refuse as it began.
                let refused = params["guid"]
                    .as_str()
                    .is_some_and(|guid| lock(&self.refused).remove(guid));
                if let Some(path) = params["filePath"].as_str().filter(|_| refused) {
                    if let Err(e) = std::fs::remove_file(path) {
                        tracing::warn!("a file a peko's page downloaded is still at {path}: {e}");
                    }
                }
            }
            "Page.screencastFrame" => {
                if let Some(session) = session {
                    self.on_picture(session, params).await;
                }
            }
            _ => {}
        }
    }

    /// A page's `alert`, `confirm`, `prompt` or "leave this page?" blocks
    /// it until someone answers. The person answers their own; what a
    /// peko's action opened, or nobody can see, is accepted and reported.
    async fn on_dialog(&self, session: &str, params: &Value) {
        let Some(id) = lock(&self.sessions).get(session).cloned() else {
            return;
        };
        let message = said_in_short(params["message"].as_str().unwrap_or_default());
        let person_sees_it = self.windows && params["hasBrowserHandler"] == true;
        if person_sees_it && !self.pekos_doing(&id).await {
            lock(&self.happened).entry(id).or_default().waiting = Some(message);
            return;
        }
        self.said(&id, message);
        let _ = self
            .cdp
            .call(
                Some(session),
                "Page.handleJavaScriptDialog",
                json!({"accept": true}),
            )
            .await;
    }

    fn said(&self, id: &str, message: String) {
        let mut happened = lock(&self.happened);
        let dialog = &mut happened.entry(id.to_string()).or_default().dialog;
        match dialog {
            Some(before) => {
                before.push('\n');
                before.push_str(&message);
            }
            None => *dialog = Some(message),
        }
    }

    /// Whether what a tab does now follows from a peko's action, not the
    /// person's.
    async fn pekos_doing(&self, id: &str) -> bool {
        let tabs = self.tabs.lock().await;
        let Some(tab) = tabs.by_id.get(id) else {
            return false;
        };
        let hands = lock(&self.hands);
        let hand = hands.get(id);
        if hand.is_some_and(Hand::person_was_last) {
            return false;
        }
        // In its own tab, everything that is not the person's; in the
        // person's, what comes right after it acted.
        tab.opened_by.is_some()
            || tab
                .used_by
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() < ITS_DOING)
    }

    /// Refuse a download that began in a tab a peko is acting in.
    async fn on_download(&self, params: &Value) {
        let (Some(guid), Some(frame)) = (params["guid"].as_str(), params["frameId"].as_str())
        else {
            return;
        };
        if let Some(id) = self.tab_of_frame(frame).await {
            // The tab may be closed by now: `open` closes one that only
            // downloads.
            if !self.pekos_doing(&id).await && !lock(&self.closed).contains(frame) {
                return;
            }
            lock(&self.happened)
                .entry(id)
                .or_default()
                .refused
                .push(text_of(params, "suggestedFilename"));
        } else if !lock(&self.closed).contains(frame) {
            return;
        }
        lock(&self.refused).insert(guid.to_string());
        let _ = self
            .cdp
            .call(None, "Browser.cancelDownload", json!({"guid": guid}))
            .await;
    }

    /// The tab a frame is in, or the one that opened the tab it is in: a
    /// link that downloads may do it in a new tab that closes at once.
    async fn tab_of_frame(&self, frame: &str) -> Option<String> {
        let mut target = frame.to_string();
        for _ in 0..5 {
            if let Some(id) = self.tabs.lock().await.at(&target) {
                return Some(id.clone());
            }
            let Some(opener) = lock(&self.openers).get(&target).cloned() else {
                break;
            };
            target = opener;
        }
        let attached: Vec<Attached> = self
            .tabs
            .lock()
            .await
            .by_id
            .values()
            .filter_map(|tab| tab.attached.clone())
            .collect();
        for tab in attached {
            let tree = self
                .cdp
                .call(Some(&tab.session), "Page.getFrameTree", json!({}))
                .await
                .unwrap_or_default();
            if tree.to_string().contains(&format!("\"id\":\"{frame}\"")) {
                return Some(tab.id);
            }
        }
        None
    }

    async fn on_picture(&self, session: &str, params: &Value) {
        let _ = self
            .cdp
            .call(
                Some(session),
                "Page.screencastFrameAck",
                json!({"sessionId": params["sessionId"]}),
            )
            .await;
        let Some(data) = params["data"].as_str() else {
            return;
        };
        let too_large = data.len() > MAX_FRAME_BASE64;
        let mut lower_to = None;
        {
            let mut watch = lock(&self.watch);
            let Some(watch) = watch.as_mut().filter(|w| w.session == session) else {
                return;
            };
            if too_large && watch.quality > 20 {
                watch.quality = watch.quality.saturating_sub(15).max(20);
                lower_to = Some((watch.width, watch.height, watch.quality));
            } else if !too_large {
                // A page that keeps its own size says what it is: a
                // viewer's clicks are in that size.
                let own = |key: &str, asked: u32| {
                    params["metadata"][key]
                        .as_f64()
                        .filter(|n| watch.in_window && *n >= 1.0)
                        .map_or(asked, |n| n as u32)
                };
                watch.latest = Some(Frame {
                    seq: self.seq.fetch_add(1, Ordering::Relaxed) + 1,
                    tab: watch.tab.clone(),
                    width: own("deviceWidth", watch.width),
                    height: own("deviceHeight", watch.height),
                    data: Arc::from(data),
                });
            }
        }
        if let Some((width, height, quality)) = lower_to {
            let _ = self
                .cdp
                .call(Some(session), "Page.stopScreencast", json!({}))
                .await;
            let _ = self.start_screencast(session, width, height, quality).await;
        } else {
            self.frame_ready.notify_waiters();
        }
    }

    // ─── Tabs ──────────────────────────────────────────────────────

    /// Take hold of a page: from here on it is read, acted on, and
    /// listened to.
    async fn attach(&self, id: &str, target: &str) -> Result<Attached> {
        let attached = self
            .cdp
            .call(
                None,
                "Target.attachToTarget",
                json!({"targetId": target, "flatten": true}),
            )
            .await?;
        let session = attached["sessionId"]
            .as_str()
            .ok_or_else(|| anyhow!("the browser attached no session"))?
            .to_string();
        lock(&self.sessions).insert(session.clone(), id.to_string());
        self.cdp
            .call(Some(&session), "Page.enable", json!({}))
            .await?;
        if self.windows {
            // A page nobody looks at runs, draws and takes clicks as if
            // somebody did; the person's own app keeps the focus.
            self.cdp
                .call(
                    Some(&session),
                    "Emulation.setFocusEmulationEnabled",
                    json!({"enabled": true}),
                )
                .await?;
            self.hear(&session).await;
        } else if !self.user_agent.is_empty() {
            let _ = self
                .cdp
                .call(
                    Some(&session),
                    "Emulation.setUserAgentOverride",
                    json!({
                        "userAgent": self.user_agent,
                        "userAgentMetadata": client_hints(&self.full_version),
                    }),
                )
                .await;
        }
        Ok(Attached {
            id: id.to_string(),
            target: target.to_string(),
            session,
            world: None,
        })
    }

    /// Listen for the person's hand in a page, or in a frame of one, and
    /// in the frames of other sites inside it.
    async fn hear(&self, session: &str) {
        for (method, params) in [
            ("Runtime.enable", json!({})),
            (
                "Runtime.addBinding",
                json!({"name": turns::BINDING, "executionContextName": turns::WORLD}),
            ),
            ("Page.enable", json!({})),
            (
                "Page.addScriptToEvaluateOnNewDocument",
                json!({
                    "source": turns::LISTEN_JS,
                    "worldName": turns::WORLD,
                    "runImmediately": true,
                }),
            ),
            (
                "Target.setAutoAttach",
                json!({
                    "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true,
                    "filter": [{"type": "iframe"}],
                }),
            ),
        ] {
            if let Err(e) = self.cdp.call(Some(session), method, params).await {
                // The page or frame may be gone already.
                tracing::debug!("listening in a page: {method}: {e:#}");
                return;
            }
        }
    }

    /// Learn of tabs opened or closed since the last look. A hidden
    /// browser is held whole; in one with windows only the tabs pekos use
    /// are.
    async fn sync_tabs(&self) -> Result<()> {
        // Locked first: a tab being opened is then either not in the
        // browser's list yet, or already here with its owner.
        let mut tabs = self.tabs.lock().await;
        let targets = self.cdp.call(None, "Target.getTargets", json!({})).await?;
        let listed: Vec<&Value> = pages(&targets).collect();
        tabs.by_id.retain(|_, tab| {
            tab.target.as_ref().is_none_or(|target| {
                self.windows || listed.iter().any(|t| t["targetId"] == target.as_str())
            })
        });
        for info in listed {
            let Some(target) = info["targetId"].as_str() else {
                continue;
            };
            let (url, title) = (text_of(info, "url"), text_of(info, "title"));
            if let Some(id) = tabs.at(target).cloned() {
                if let Some(tab) = tabs.by_id.get_mut(&id) {
                    (tab.url, tab.title) = (url, title);
                }
                continue;
            }
            if url.starts_with("devtools:") {
                continue;
            }
            // A page a peko's action opened is that peko's.
            let opener = info["openerId"]
                .as_str()
                .and_then(|opener| tabs.at(opener).cloned());
            let opened_by = opener.and_then(|id| {
                let tab = tabs.by_id.get(&id)?;
                let persons = lock(&self.hands)
                    .get(&id)
                    .is_some_and(Hand::person_was_last);
                (!persons).then(|| {
                    let used = tab.used_by.as_ref().map(|(who, _)| who.clone());
                    used.or_else(|| tab.opened_by.clone())
                })?
            });
            let id = tabs.add(Tab {
                target: Some(target.to_string()),
                url,
                title,
                opened_by,
                ..Tab::default()
            });
            if !self.windows {
                match self.attach(&id, target).await {
                    Ok(attached) => {
                        if let Some(tab) = tabs.by_id.get_mut(&id) {
                            tab.attached = Some(attached);
                        }
                    }
                    // A tab on its way out is still listed for a moment.
                    Err(_) => {
                        tabs.by_id.remove(&id);
                    }
                }
            }
        }
        Ok(())
    }

    /// The open tabs, oldest first.
    pub async fn tabs(&self) -> Result<Vec<TabInfo>> {
        self.sync_tabs().await?;
        let tabs = self.tabs.lock().await;
        let mut listed: Vec<TabInfo> = tabs
            .by_id
            .iter()
            .map(|(id, tab)| TabInfo {
                tab: id.clone(),
                url: tab.url.clone(),
                title: tab.title.clone(),
                opened_by: tab.opened_by.clone(),
                used_by: tab.used_by.as_ref().map(|(who, _)| who.clone()),
            })
            .collect();
        listed.sort_by_key(|t| t.tab[1..].parse::<u32>().unwrap_or(0));
        Ok(listed)
    }

    /// One tab as it is listed.
    pub async fn info(&self, id: &str) -> Result<TabInfo> {
        self.tabs()
            .await?
            .into_iter()
            .find(|tab| tab.tab == id)
            .ok_or_else(|| no_tab(id))
    }

    /// Note that `who` works in tab `id`, unless another peko does.
    pub async fn claim(&self, id: &str, who: &Who) -> Result<()> {
        let mut tabs = self.tabs.lock().await;
        let tab = tabs.by_id.get_mut(id).ok_or_else(|| no_tab(id))?;
        if let Some((other, at)) = tab.used_by.as_ref() {
            anyhow::ensure!(
                other.id == who.id || at.elapsed() > STILL_WORKING,
                "{} is working in tab `{id}`; nothing was done. Open the page in a tab of your \
                 own, or wait until they are done",
                other.name
            );
        }
        tab.used_by = Some((who.clone(), Instant::now()));
        Ok(())
    }

    /// The engine's hold on tab `id`, taken now if it has none, with the
    /// page opened again if it was put away.
    async fn tab(&self, id: &str) -> Result<Attached> {
        let mut known = false;
        if let Some(tab) = self.tabs.lock().await.by_id.get(id) {
            if let Some(attached) = tab.attached.as_ref() {
                return Ok(attached.clone());
            }
            known = true;
        }
        if !known {
            self.sync_tabs().await?;
        }
        let (attached, open_again) = {
            let mut tabs = self.tabs.lock().await;
            let tab = tabs.by_id.get(id).cloned().ok_or_else(|| no_tab(id))?;
            if let Some(attached) = tab.attached {
                return Ok(attached);
            }
            let (target, open_again) = match tab.target {
                Some(target) => (target, None),
                None => {
                    let target = self.new_target(tab.opened_by.as_ref()).await?;
                    (target, Some(tab.url.clone()))
                }
            };
            let hand = if tab.opened_by.is_some() {
                Hand::default()
            } else {
                Hand::just_met(Instant::now())
            };
            lock(&self.hands).entry(id.to_string()).or_insert(hand);
            let attached = self.attach(id, &target).await?;
            let window = self.window_of(&target).await.map(|(id, _)| id);
            if let Some(tab) = tabs.by_id.get_mut(id) {
                tab.target = Some(target);
                tab.attached = Some(attached.clone());
                tab.window = window;
            }
            (attached, open_again)
        };
        if let Some(url) = open_again.filter(|url| url.contains("://")) {
            let _ = self
                .cdp
                .call(
                    Some(&attached.session),
                    "Page.navigate",
                    json!({"url": url}),
                )
                .await;
            Box::pin(self.settle(id)).await;
        }
        Ok(attached)
    }

    /// Open an empty tab nobody is shown: behind the person's, or in a
    /// minimised window when they have none.
    async fn new_target(&self, who: Option<&Who>) -> Result<String> {
        let address = if self.windows {
            // Its own for a moment, so the helper can tell it apart.
            format!("about:blank#peko-{}", uuid::Uuid::new_v4().simple())
        } else {
            "about:blank".to_string()
        };
        let mut params = json!({"url": address});
        if self.windows {
            params["background"] = json!(true);
            let targets = self.cdp.call(None, "Target.getTargets", json!({})).await?;
            if pages(&targets).next().is_none() {
                params["newWindow"] = json!(true);
                params["windowState"] = json!("minimized");
            }
        }
        let created = self.cdp.call(None, "Target.createTarget", params).await?;
        let target = created["targetId"]
            .as_str()
            .ok_or_else(|| anyhow!("the browser opened no tab"))?
            .to_string();
        if let Some(who) = who.filter(|_| self.windows && self.helper_dir.is_some()) {
            let grouped =
                tokio::time::timeout(Duration::from_secs(3), self.group(&address, who)).await;
            if !matches!(grouped, Ok(Ok(()))) {
                tracing::debug!("a peko's tab is in no named group: {grouped:?}");
            }
        }
        Ok(target)
    }

    /// Put the tab at `address` in the group with the peko's name.
    async fn group(&self, address: &str, who: &Who) -> Result<()> {
        let script = helper::group_js(address, &who.id, &who.name);
        let mut helper = self.helper.lock().await;
        let mut said = Value::Null;
        for _ in 0..20 {
            let session = match helper.clone() {
                Some(session) => session,
                None => self.find_helper().await?,
            };
            let done = self
                .cdp
                .call(
                    Some(&session),
                    "Runtime.evaluate",
                    json!({"expression": script, "awaitPromise": true, "returnByValue": true}),
                )
                .await;
            if let Ok(done) = done {
                *helper = Some(session);
                if done["result"]["value"] == true {
                    return Ok(());
                }
                // Just woken, it answers before it can reach the tabs.
                said = done;
            } else {
                // The browser stops a helper it thinks idle, and starts it
                // again.
                *helper = None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        bail!("the helper does not answer, or said {said}")
    }

    async fn find_helper(&self) -> Result<String> {
        loop {
            let targets = self.cdp.call(None, "Target.getTargets", json!({})).await?;
            let worker = targets["targetInfos"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| {
                    t["type"] == "service_worker"
                        && t["url"].as_str().is_some_and(|u| {
                            u.starts_with("chrome-extension://") && u.ends_with(helper::SCRIPT)
                        })
                })
                .and_then(|t| t["targetId"].as_str().map(str::to_string));
            if let Some(worker) = worker {
                let attached = self
                    .cdp
                    .call(
                        None,
                        "Target.attachToTarget",
                        json!({"targetId": worker, "flatten": true}),
                    )
                    .await?;
                let session = attached["sessionId"]
                    .as_str()
                    .ok_or_else(|| anyhow!("the helper gave no session"))?;
                // One that is just starting waits for this, and is ended
                // when it does not come. One already gone is looked for
                // again.
                let _ = self
                    .cdp
                    .call(Some(session), "Runtime.runIfWaitingForDebugger", json!({}))
                    .await;
                return Ok(session.to_string());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn new_tab(&self, who: &Who) -> Result<String> {
        self.sync_tabs().await?;
        let mut tabs = self.tabs.lock().await;
        let by_them = |tab: &Tab| tab.opened_by.as_ref().is_some_and(|w| w.id == who.id);
        // A fresh hidden browser starts with one empty tab: use it.
        let blank = tabs.by_id.iter_mut().find(|(_, tab)| {
            !self.windows
                && (tab.url == "about:blank"
                    || tab.url.starts_with("chrome://newtab")
                    || tab.url.starts_with("edge://newtab"))
                && (tab.opened_by.is_none() || by_them(tab))
        });
        if let Some((id, tab)) = blank {
            tab.opened_by = Some(who.clone());
            return Ok(id.clone());
        }
        anyhow::ensure!(
            tabs.by_id.values().filter(|tab| by_them(tab)).count() < MAX_TABS,
            "you have {MAX_TABS} tabs open; close one first"
        );
        let target = self.new_target(Some(who)).await?;
        Ok(tabs.add(Tab {
            target: Some(target),
            opened_by: Some(who.clone()),
            ..Tab::default()
        }))
    }

    /// Close a tab.
    pub async fn close(&self, id: &str) -> Result<()> {
        self.info(id).await?;
        let target = {
            let mut tabs = self.tabs.lock().await;
            let tab = tabs.by_id.remove(id);
            let pekos = tab.as_ref().is_some_and(|tab| tab.opened_by.is_some());
            let target = tab.and_then(|tab| tab.target);
            if let Some(target) = target.clone().filter(|_| pekos) {
                let mut closed = lock(&self.closed);
                if closed.len() > 1_000 {
                    closed.clear();
                }
                closed.insert(target);
            }
            target
        };
        self.forget(id);
        let Some(target) = target else { return Ok(()) };
        self.cdp
            .call(None, "Target.closeTarget", json!({"targetId": target}))
            .await?;
        // Closing finishes a moment later; wait so the tab is not listed
        // (and picked up again) meanwhile.
        for _ in 0..20 {
            let targets = self.cdp.call(None, "Target.getTargets", json!({})).await?;
            if !pages(&targets).any(|t| t["targetId"] == target.as_str()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok(())
    }

    /// Drop what is remembered of a tab that is gone.
    fn forget(&self, id: &str) {
        lock(&self.hands).remove(id);
        lock(&self.happened).remove(id);
        lock(&self.sessions).retain(|_, tab| tab != id);
        let mut watch = lock(&self.watch);
        if watch.as_ref().is_some_and(|w| w.tab == id) {
            *watch = None;
        }
    }

    /// A tab closed. One the person closed stays closed; when they close
    /// the window it was in, a peko's page is put away and comes back out
    /// of sight when it is next used (ADR-163 D2).
    async fn on_closed(self: &Arc<Self>, target: &str) {
        let (id, window) = {
            let mut tabs = self.tabs.lock().await;
            let Some(id) = tabs.at(target).cloned() else {
                return;
            };
            self.forget(&id);
            let pekos = tabs.by_id.get(&id).filter(|t| t.opened_by.is_some());
            let Some(window) = pekos.and_then(|t| t.window).filter(|_| self.windows) else {
                tabs.by_id.remove(&id);
                return;
            };
            if let Some(tab) = tabs.by_id.get_mut(&id) {
                tab.target = None;
                tab.attached = None;
            }
            (id, window)
        };
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(WINDOW_CLOSES).await;
            let Some(browser) = weak.upgrade() else {
                return;
            };
            let open = browser.open_windows().await;
            if open.iter().any(|(id, _)| *id == window) {
                let mut tabs = browser.tabs.lock().await;
                // Unless it was opened again meanwhile.
                if tabs.by_id.get(&id).is_some_and(|tab| tab.target.is_none()) {
                    tabs.by_id.remove(&id);
                }
            }
        });
    }

    // ─── Windows ───────────────────────────────────────────────────

    /// The window a tab is in, and whether it is `minimized`, `normal`…
    async fn window_of(&self, target: &str) -> Option<(i64, String)> {
        let found = self
            .cdp
            .call(
                None,
                "Browser.getWindowForTarget",
                json!({"targetId": target}),
            )
            .await
            .ok()?;
        Some((
            found["windowId"].as_i64()?,
            text_of(&found["bounds"], "windowState"),
        ))
    }

    /// Every window that has a tab, with its state.
    async fn open_windows(&self) -> Vec<(i64, String)> {
        let Ok(targets) = self.cdp.call(None, "Target.getTargets", json!({})).await else {
            return Vec::new();
        };
        let mut windows: Vec<(i64, String)> = Vec::new();
        for info in pages(&targets) {
            if let Some(window) = self.window_of(&text_of(info, "targetId")).await {
                if !windows.contains(&window) {
                    windows.push(window);
                }
            }
        }
        windows
    }

    /// Whether the person uses this browser: a window is open, or a tab
    /// of theirs is. Also learns where pekos' tabs are, which the person
    /// may have moved.
    pub async fn person_is_here(&self) -> bool {
        if !self.windows || self.sync_tabs().await.is_err() {
            return false;
        }
        let known: Vec<(String, String, bool)> = {
            let tabs = self.tabs.lock().await;
            let open = tabs.by_id.iter();
            open.filter_map(|(id, tab)| {
                Some((id.clone(), tab.target.clone()?, tab.opened_by.is_none()))
            })
            .collect()
        };
        let mut here = false;
        for (id, target, persons) in known {
            let window = self.window_of(&target).await;
            here |= persons
                || window
                    .as_ref()
                    .is_some_and(|(_, state)| state != "minimized");
            if let Some(tab) = self.tabs.lock().await.by_id.get_mut(&id) {
                tab.window = window.map(|(id, _)| id);
            }
        }
        here
    }

    /// Bring the browser to the front: at tab `id`, or at a tab of the
    /// person's own.
    pub async fn show(&self, id: Option<&str>) -> Result<()> {
        anyhow::ensure!(
            self.windows,
            "this browser has no window: there is no screen to show it on"
        );
        let target = match id {
            Some(id) => {
                // A phone watching it may have it laid out to its size.
                let watched = lock(&self.watch).as_ref().is_some_and(|w| w.tab == id);
                if watched {
                    self.end_watch().await;
                }
                self.tab(id).await?.target
            }
            None => {
                self.sync_tabs().await?;
                let (theirs, empty) = {
                    let tabs = self.tabs.lock().await;
                    let mut theirs = tabs.by_id.values().filter(|tab| tab.opened_by.is_none());
                    (
                        theirs.find_map(|tab| tab.target.clone()),
                        tabs.by_id.values().all(|tab| tab.target.is_none()),
                    )
                };
                match theirs {
                    Some(target) => target,
                    None => {
                        let created = self
                            .cdp
                            .call(
                                None,
                                "Target.createTarget",
                                json!({"url": "chrome://newtab/", "newWindow": empty}),
                            )
                            .await?;
                        text_of(&created, "targetId")
                    }
                }
            }
        };
        if let Some((window, state)) = self.window_of(&target).await {
            // Windows lets no program put a window that is open behind
            // others in front of them, except by restoring it.
            let behind = cfg!(windows) && matches!(state.as_str(), "normal" | "maximized");
            let steps: &[&str] = match state.as_str() {
                "minimized" => &["normal"],
                _ if behind => &["minimized", "normal"],
                _ => &[],
            };
            for step in steps {
                self.cdp
                    .call(
                        None,
                        "Browser.setWindowBounds",
                        json!({"windowId": window, "bounds": {"windowState": step}}),
                    )
                    .await?;
            }
        }
        self.cdp
            .call(None, "Target.activateTarget", json!({"targetId": target}))
            .await?;
        Ok(())
    }

    // ─── Ending, and beginning again ───────────────────────────────

    /// What to open again in the next browser. Also works on one that is
    /// gone.
    pub async fn kept(&self) -> Kept {
        let tabs = self.tabs.lock().await;
        let mut kept = Kept {
            next: tabs.next,
            ..Kept::default()
        };
        for (id, tab) in &tabs.by_id {
            if tab.opened_by.is_some() {
                let put_away = Tab {
                    target: None,
                    attached: None,
                    window: None,
                    ..tab.clone()
                };
                kept.pekos.push((id.clone(), put_away));
            } else if tab.url.starts_with("http") {
                kept.persons.push(tab.url.clone());
            }
        }
        kept
    }

    /// Take over the tabs of a browser that ended. Pekos' pages keep
    /// their names and open when they are next used; the person's open
    /// now, in a window.
    pub async fn take_over(&self, kept: Kept) {
        {
            let mut tabs = self.tabs.lock().await;
            tabs.next = tabs.next.max(kept.next);
            tabs.by_id.extend(kept.pekos);
        }
        for (n, url) in kept.persons.iter().enumerate() {
            let params = json!({"url": url, "newWindow": n == 0, "background": n > 0});
            if let Err(e) = self.cdp.call(None, "Target.createTarget", params).await {
                tracing::warn!("a page did not open again: {e:#}");
            }
        }
    }

    /// Where the person signs in, for tab `id`: its page, or when a site
    /// refused the sign-in, the page that led there.
    pub async fn sign_in_address(&self, id: &str) -> Result<String> {
        let tab = self.tab(id).await?;
        let history = self
            .cdp
            .call(Some(&tab.session), "Page.getNavigationHistory", json!({}))
            .await?;
        let entries: Vec<&str> = history["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["url"].as_str())
            .collect();
        let at = history["currentIndex"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        Ok(sign_in_from(entries.get(..=at).unwrap_or(&entries)))
    }

    /// Lay the person's page `url` down as where tab `id` is, for when it
    /// is opened again.
    pub async fn move_to(&self, id: &str, url: &str) {
        if let Some(tab) = self.tabs.lock().await.by_id.get_mut(id) {
            tab.url = url.to_string();
        }
    }

    // ─── Scripts ───────────────────────────────────────────────────

    async fn world(&self, tab: &Attached) -> Result<i64> {
        if let Some(world) = tab.world {
            return Ok(world);
        }
        let tree = self
            .cdp
            .call(Some(&tab.session), "Page.getFrameTree", json!({}))
            .await?;
        let frame = tree["frameTree"]["frame"]["id"]
            .as_str()
            .ok_or_else(|| anyhow!("the tab has no page"))?;
        let created = self
            .cdp
            .call(
                Some(&tab.session),
                "Page.createIsolatedWorld",
                json!({"frameId": frame, "worldName": turns::WORLD}),
            )
            .await?;
        let world = created["executionContextId"]
            .as_i64()
            .ok_or_else(|| anyhow!("the tab gave no script context"))?;
        self.set_world(&tab.id, Some(world)).await;
        Ok(world)
    }

    async fn set_world(&self, id: &str, world: Option<i64>) {
        let mut tabs = self.tabs.lock().await;
        if let Some(attached) = tabs.by_id.get_mut(id).and_then(|t| t.attached.as_mut()) {
            attached.world = world;
        }
    }

    /// Run `expression` in the tab's own script context, apart from the
    /// page's scripts, and return its value.
    async fn eval(&self, id: &str, expression: &str) -> Result<Value> {
        let mut last = anyhow!("the page is not ready");
        for _ in 0..2 {
            let tab = self.tab(id).await?;
            // A page that asks the person something runs no scripts.
            if let Some(asks) = lock(&self.happened).get(id).and_then(|h| h.waiting.clone()) {
                bail!("the page is asking your owner something, and waits for them: \"{asks}\"");
            }
            let world = self.world(&tab).await?;
            let answer = self
                .cdp
                .call(
                    Some(&tab.session),
                    "Runtime.evaluate",
                    json!({
                        "expression": expression,
                        "contextId": world,
                        "returnByValue": true,
                        "awaitPromise": true,
                    }),
                )
                .await;
            match answer {
                Ok(result) => {
                    if let Some(details) = result.get("exceptionDetails") {
                        bail!(
                            "the page script failed: {}",
                            details["exception"]["description"]
                                .as_str()
                                .or_else(|| details["text"].as_str())
                                .unwrap_or("unknown error")
                        );
                    }
                    return Ok(result["result"]["value"].clone());
                }
                // The page moved on and took the context with it.
                Err(e) => {
                    self.set_world(id, None).await;
                    last = e;
                }
            }
        }
        Err(last)
    }

    #[cfg(test)]
    pub(crate) async fn eval_for_tests(&self, id: &str, expression: &str) -> Value {
        self.eval(id, expression).await.unwrap()
    }

    /// The connection itself, for a test standing in for the person: what
    /// it sends looks to the page like a hand.
    #[cfg(test)]
    pub(crate) async fn call_for_tests(&self, id: &str, method: &str, params: Value) -> Value {
        let session = if id.is_empty() {
            None
        } else {
            Some(self.tab(id).await.unwrap().session)
        };
        self.cdp
            .call(session.as_deref(), method, params)
            .await
            .unwrap()
    }

    /// Put the helper to sleep, as the browser does with an idle one.
    #[cfg(test)]
    pub(crate) async fn stop_helper_for_tests(&self) {
        let page = self.tab("t1").await.unwrap().session;
        for method in ["ServiceWorker.enable", "ServiceWorker.stopAllWorkers"] {
            self.cdp.call(Some(&page), method, json!({})).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    /// End it as a crash does, with nothing said before.
    #[cfg(test)]
    pub(crate) async fn end_for_tests(&self) {
        self.child.lock().await.kill().await.unwrap();
    }

    /// The named groups, each with its number of tabs.
    #[cfg(test)]
    pub(crate) async fn groups_for_tests(&self) -> Value {
        const GROUPS: &str = "(async () => { const all = []; \
            for (const g of await chrome.tabGroups.query({})) \
            all.push([g.title, (await chrome.tabs.query({ groupId: g.id })).length]); \
            return all.sort(); })()";
        let helper = self.helper.lock().await.clone().expect("a helper");
        let said = self
            .cdp
            .call(
                Some(&helper),
                "Runtime.evaluate",
                json!({"expression": GROUPS, "awaitPromise": true, "returnByValue": true}),
            )
            .await
            .unwrap();
        said["result"]["value"].clone()
    }

    /// Wait for the page to finish loading (or [`LOAD_WAIT`]).
    async fn settle(&self, id: &str) {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let until = Instant::now() + LOAD_WAIT;
        while Instant::now() < until {
            match self.eval(id, "document.readyState").await {
                Ok(state) if state == "complete" => return,
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    }

    /// What a page dialog said since the last time this was asked.
    pub fn take_dialog(&self, id: &str) -> Option<String> {
        lock(&self.happened).get_mut(id)?.dialog.take()
    }

    /// Addresses the last action would have opened in new tabs.
    pub fn take_opened(&self, id: &str) -> Vec<String> {
        lock(&self.happened)
            .get_mut(id)
            .map(|h| std::mem::take(&mut h.opened))
            .unwrap_or_default()
    }

    /// Names of files whose download was refused since the last time.
    pub fn take_refused(&self, id: &str) -> Vec<String> {
        lock(&self.happened)
            .get_mut(id)
            .map(|h| std::mem::take(&mut h.refused))
            .unwrap_or_default()
    }

    // ─── Whose turn it is ──────────────────────────────────────────

    /// Wait until the person has been still in tab `id` (ADR-163 D5).
    async fn turn(&self, id: &str) -> Result<()> {
        if !self.windows {
            return Ok(());
        }
        // Taking hold of the tab starts the listening.
        self.tab(id).await?;
        let until = Instant::now() + turns::GIVE_UP;
        loop {
            let now = Instant::now();
            let wait = lock(&self.hands).get(id).and_then(|hand| hand.wait(now));
            let Some(wait) = wait else { return Ok(()) };
            if now >= until {
                bail!(
                    "your owner is using tab `{id}`; nothing was done. Work in a tab of your \
                     own, or go on with something else and try again later"
                );
            }
            tokio::time::sleep(wait.min(until - now)).await;
        }
    }

    /// Get ready to act: keep what it opens out of the person's sight,
    /// and remember where their cursor is. `key` puts the peko's own
    /// cursor back first.
    async fn begin(&self, id: &str, session: &str, key: bool) -> Option<String> {
        if !self.windows {
            return None;
        }
        // A click in a page that has not been drawn yet is lost. Once is
        // enough: a page nobody sees is soon drawn only once a second.
        let drawn = "globalThis.__pekoDrawn ??= Promise.race([new Promise(r => requestAnimationFrame(() => \
                     requestAnimationFrame(r))), new Promise(r => setTimeout(r, 500))]).then(() => 1)";
        let _ = self.eval(id, drawn).await;
        let _ = self
            .eval(id, &format!("({})({key})", turns::CURSOR_BEFORE_JS))
            .await;
        let quiet = self
            .cdp
            .call(
                Some(session),
                "Runtime.evaluate",
                json!({"expression": quiet::BEGIN_JS}),
            )
            .await
            .ok()?;
        quiet["result"]["objectId"].as_str().map(str::to_string)
    }

    /// The input is sent: give the person their cursor back.
    async fn give_back(&self, id: &str) {
        if !self.windows {
            return;
        }
        let used = lock(&self.hands).get(id).is_some_and(Hand::ever_used);
        let _ = self
            .eval(id, &format!("({})({used})", turns::CURSOR_AFTER_JS))
            .await;
    }

    /// The page has settled: let it open things itself again, and note
    /// what it wanted to.
    async fn end(&self, id: &str, session: &str, quiet: Option<String>) {
        let Some(object) = quiet else { return };
        let ended = self
            .cdp
            .call(
                Some(session),
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object, "returnByValue": true,
                    "functionDeclaration": "function () { return this.end(); }",
                }),
            )
            .await;
        // The page moved on, and what stood in for its functions with it.
        let Ok(ended) = ended else { return };
        let list = |key: &str| -> Vec<String> {
            let items = ended["result"]["value"][key].as_array();
            let texts = items.into_iter().flatten().filter_map(Value::as_str);
            texts.map(str::to_string).collect()
        };
        for said in list("said") {
            self.said(id, said_in_short(&said));
        }
        let mut happened = lock(&self.happened);
        let opened = &mut happened.entry(id.to_string()).or_default().opened;
        for url in list("open").into_iter().take(quiet::MAX_OPENED) {
            if !opened.contains(&url) {
                opened.push(url);
            }
        }
    }

    /// The engine is about to send `input`: it is not the person's.
    fn expect(&self, id: &str, input: Input) {
        if let Some(hand) = lock(&self.hands).get_mut(id) {
            hand.expect(input, Instant::now());
        }
    }

    // ─── What a peko does ──────────────────────────────────────────

    /// Open `url` in tab `id`, or in a new tab of `who`'s. Returns the tab.
    pub async fn open(&self, url: &str, id: Option<&str>, who: &Who) -> Result<String> {
        let parsed = url::Url::parse(url).map_err(|e| anyhow!("`{url}` is not an address: {e}"))?;
        anyhow::ensure!(
            matches!(parsed.scheme(), "http" | "https"),
            "only http and https addresses open in the browser"
        );
        if let Some(id) = id {
            self.turn(id).await?;
            self.go_to(id, url).await?;
            return Ok(id.to_string());
        }
        let id = self.new_tab(who).await?;
        let opened = self.go_to(&id, url).await;
        if opened.is_err() && self.windows {
            // Leave no empty tab where the person may find it.
            let _ = self.close(&id).await;
        }
        opened.map(|()| id)
    }

    async fn go_to(&self, id: &str, url: &str) -> Result<()> {
        let tab = self.tab(id).await?;
        let navigated = self
            .cdp
            .call(Some(&tab.session), "Page.navigate", json!({"url": url}))
            .await?;
        if let Some(error) = navigated["errorText"].as_str().filter(|e| !e.is_empty()) {
            if error == "net::ERR_ABORTED" {
                bail!(
                    "{url} is a file to download, not a page, or the site stopped the request. \
                     Pekos' downloads are refused here: your owner can download it in this \
                     browser, or `Bash` can when it needs no sign-in."
                );
            }
            bail!("{url} did not open: {error}");
        }
        self.set_world(id, None).await;
        self.settle(id).await;
        Ok(())
    }

    /// The page in tab `id` as text, from character `offset`, at most
    /// `max_chars`.
    pub async fn read(&self, id: &str, offset: usize, max_chars: usize) -> Result<Snapshot> {
        let value = self.eval(id, SNAPSHOT_JS).await?;
        let text = value["text"].as_str().unwrap_or_default();
        let total_chars = text.chars().count();
        let text: String = text.chars().skip(offset).take(max_chars).collect();
        Ok(Snapshot {
            url: value["url"].as_str().unwrap_or_default().to_string(),
            title: value["title"].as_str().unwrap_or_default().to_string(),
            text,
            total_chars,
        })
    }

    /// Where control `reference` is on the page, scrolled into view; at
    /// `point`, one it gave before, if that still does.
    async fn locate(&self, id: &str, reference: u64, point: &Value) -> Result<Value> {
        let found = self
            .eval(id, &format!("({LOCATE_JS})({reference}, {point})"))
            .await?;
        if let Some(error) = found["error"].as_str() {
            bail!(
                "{}",
                match error {
                    "stale" => format!("[{reference}] is not on the page any more"),
                    "hidden" => not_visible(reference),
                    other => other.to_string(),
                }
            );
        }
        Ok(found)
    }

    /// Click control `reference`.
    pub async fn click(&self, id: &str, reference: u64) -> Result<()> {
        self.turn(id).await?;
        self.locate(id, reference, &Value::Null).await?;
        let tab = self.tab(id).await?;
        let quiet = self.begin(id, &tab.session, false).await;
        let clicked = self.press_control(&tab, reference, UNCOVERED_WITHIN).await;
        self.give_back(id).await;
        self.settle(id).await;
        self.end(id, &tab.session, quiet).await;
        match clicked? {
            Some(why) => bail!("{why}"),
            None => Ok(()),
        }
    }

    /// Press control `reference` once it is what lies under the mouse. The
    /// mouse goes there first: a page may show something else in that place
    /// then. What covers the control has `within` to go away, and the mouse
    /// is taken off it: it may be a menu that is open only for that. Returns
    /// why nothing was pressed, when that is so.
    async fn press_control(
        &self,
        tab: &Attached,
        reference: u64,
        within: Duration,
    ) -> Result<Option<String>> {
        let until = Instant::now() + within;
        let mut mouse = Value::Null;
        let mut away = false;
        loop {
            // The person may have come back to the page meanwhile.
            self.turn(&tab.id).await?;
            let at = self.locate(&tab.id, reference, &mouse).await?;
            let late = Instant::now() >= until;
            if at["point"].is_null() {
                if late {
                    return Ok(Some(not_pressed(reference, &at, !mouse.is_null())));
                }
                if mouse.is_null() && !away && at["away"].is_object() {
                    self.mouse_to(tab, point(&at["away"])).await?;
                    away = true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            } else if at["point"] == mouse {
                let (x, y) = point(&at);
                return self.mouse_click(tab, x, y).await.map(|()| None);
            } else if late && !mouse.is_null() {
                return Ok(Some(format!(
                    "[{reference}] does not stay under the mouse; nothing was clicked. Try again, \
                     or use another control"
                )));
            } else {
                self.mouse_to(tab, point(&at)).await?;
                mouse = at["point"].clone();
            }
        }
    }

    /// Put `text` into control `reference`, replacing what it holds; for
    /// a list, choose the option `text` names.
    pub async fn type_text(
        &self,
        id: &str,
        reference: u64,
        text: &str,
        submit: bool,
    ) -> Result<()> {
        self.turn(id).await?;
        let at = self.locate(id, reference, &Value::Null).await?;
        let tab = self.tab(id).await?;
        let quiet = self.begin(id, &tab.session, false).await;
        let typed = self.put_text(&tab, &at, reference, text, submit).await;
        self.give_back(id).await;
        if submit {
            self.settle(id).await;
        }
        self.end(id, &tab.session, quiet).await;
        typed
    }

    async fn put_text(
        &self,
        tab: &Attached,
        at: &Value,
        reference: u64,
        text: &str,
        submit: bool,
    ) -> Result<()> {
        if at["tag"] == "select" {
            let chosen = self
                .eval(
                    &tab.id,
                    &format!("({SELECT_JS})({reference}, {})", json!(text)),
                )
                .await?;
            if let Some(error) = chosen["error"].as_str() {
                bail!("{error}");
            }
        } else if at["tag"] == "input" && SET_TYPES.contains(&at["type"].as_str().unwrap_or("")) {
            let set = self
                .eval(
                    &tab.id,
                    &format!("({SET_JS})({reference}, {})", json!(text)),
                )
                .await?;
            if let Some(error) = set["error"].as_str() {
                bail!("{error}");
            }
        } else {
            // What covers a field would take the click; the script below
            // reaches the field anyway.
            self.press_control(tab, reference, FIELD_UNCOVERED_WITHIN)
                .await?;
            let focused = self
                .eval(&tab.id, &format!("({FOCUS_JS})({reference})"))
                .await?;
            if let Some(error) = focused["error"].as_str() {
                bail!("{error}");
            }
            self.cdp
                .call(
                    Some(&tab.session),
                    "Input.insertText",
                    json!({"text": text}),
                )
                .await?;
        }
        if submit {
            self.key(tab, "Enter").await?;
        }
        Ok(())
    }

    /// Press one key in tab `id`.
    pub async fn press(&self, id: &str, key: &str) -> Result<()> {
        self.turn(id).await?;
        let tab = self.tab(id).await?;
        let quiet = self.begin(id, &tab.session, true).await;
        let pressed = self.key(&tab, key).await;
        self.give_back(id).await;
        self.settle(id).await;
        self.end(id, &tab.session, quiet).await;
        pressed
    }

    /// Wait until tab `id` shows `text` (ignoring case and spacing), at
    /// most `within`.
    pub async fn wait_for_text(&self, id: &str, text: &str, within: Duration) -> Result<()> {
        let wanted = json!(text);
        let until = Instant::now() + within;
        loop {
            let found = self
                .eval(id, &format!("({SHOWS_JS})({wanted})"))
                .await
                .unwrap_or(Value::Bool(false));
            if found == Value::Bool(true) {
                return Ok(());
            }
            if Instant::now() >= until {
                bail!(
                    "the page did not show \"{text}\" within {} seconds",
                    within.as_secs()
                );
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// A JPEG of what tab `id` shows.
    pub async fn screenshot(&self, id: &str) -> Result<Vec<u8>> {
        use base64::Engine;
        let tab = self.tab(id).await?;
        let shot = self
            .cdp
            .call(
                Some(&tab.session),
                "Page.captureScreenshot",
                json!({"format": "jpeg", "quality": 70}),
            )
            .await?;
        base64::engine::general_purpose::STANDARD
            .decode(shot["data"].as_str().unwrap_or_default())
            .context("the browser returned no picture")
    }

    /// The tab's address and title.
    pub async fn after(&self, id: &str) -> Value {
        let info = self
            .eval(id, "({url: location.href, title: document.title})")
            .await
            .unwrap_or(Value::Null);
        json!({
            "tab": id,
            "url": info["url"].as_str().unwrap_or_default(),
            "title": info["title"].as_str().unwrap_or_default(),
        })
    }

    // ─── Input ─────────────────────────────────────────────────────

    async fn mouse(
        &self,
        tab: &Attached,
        kind: &str,
        (x, y): (f64, f64),
        extra: Value,
    ) -> Result<()> {
        let mut params = json!({"type": kind, "x": x, "y": y});
        if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            params.extend(extra.clone());
        }
        self.expect(
            &tab.id,
            match kind {
                "mousePressed" => Input::Down,
                "mouseReleased" => Input::Up,
                "mouseWheel" => Input::Wheel,
                _ => Input::Move,
            },
        );
        self.cdp
            .call(Some(&tab.session), "Input.dispatchMouseEvent", params)
            .await
            .map(|_| ())
    }

    /// Move the mouse and let the page answer that.
    async fn mouse_to(&self, tab: &Attached, (x, y): (f64, f64)) -> Result<()> {
        // A page nobody sees answers a move only when it next draws. A
        // release of no button behind it makes it answer at once, and is
        // no event of the page's.
        let (moved, _) = futures::join!(
            self.mouse(tab, "mouseMoved", (x, y), json!({})),
            self.cdp.call(
                Some(&tab.session),
                "Input.dispatchMouseEvent",
                json!({"type": "mouseReleased", "x": x, "y": y, "button": "none"}),
            ),
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        moved
    }

    async fn mouse_click(&self, tab: &Attached, x: f64, y: f64) -> Result<()> {
        let button = json!({"button": "left", "clickCount": 1});
        // A page nobody sees answers a move only when it next draws, up to a
        // second later; the press right behind it hurries it along.
        let (moved, pressed) = futures::join!(
            self.mouse(tab, "mouseMoved", (x, y), json!({})),
            self.mouse(tab, "mousePressed", (x, y), button.clone()),
        );
        moved.and(pressed)?;
        self.mouse(tab, "mouseReleased", (x, y), button).await
    }

    async fn key(&self, tab: &Attached, key: &str) -> Result<()> {
        let (code, key_code, text) = key_definition(key).ok_or_else(|| {
            anyhow!(
                "unknown key `{key}`; use one of: {}",
                KEYS.iter().map(|k| k.0).collect::<Vec<_>>().join(", ")
            )
        })?;
        // What the page is told was pressed: the key's own name, however
        // it was written.
        let key = if code == "Space" { " " } else { code };
        let mut event = json!({
            "type": if text.is_some() { "keyDown" } else { "rawKeyDown" },
            "key": key, "code": code,
            "windowsVirtualKeyCode": key_code,
        });
        if let Some(text) = text {
            event["text"] = json!(text);
        }
        self.expect(&tab.id, Input::Key);
        let session = Some(tab.session.as_str());
        self.cdp
            .call(session, "Input.dispatchKeyEvent", event)
            .await?;
        self.cdp
            .call(
                session,
                "Input.dispatchKeyEvent",
                json!({
                    "type": "keyUp", "key": key, "code": code,
                    "windowsVirtualKeyCode": key_code,
                }),
            )
            .await
            .map(|_| ())
    }

    /// Apply what a viewer did to tab `id`: pointer events, keys, and
    /// pieces of text (ADR-119 D5). Coordinates are in the size the
    /// viewer asked the tab to be laid out to.
    pub async fn input(&self, id: &str, events: &[Value]) -> Result<()> {
        let tab = self.tab(id).await?;
        for event in events {
            let number = |key: &str| event[key].as_f64().unwrap_or(0.0);
            let (x, y) = (number("x"), number("y"));
            let button = json!({"button": "left", "clickCount": 1});
            match event["t"].as_str().unwrap_or_default() {
                "click" => self.mouse_click(&tab, x, y).await?,
                "move" => {
                    let held = if event["held"].as_bool().unwrap_or(false) {
                        json!({"button": "left", "buttons": 1})
                    } else {
                        json!({})
                    };
                    self.mouse(&tab, "mouseMoved", (x, y), held).await?;
                }
                "down" => self.mouse(&tab, "mousePressed", (x, y), button).await?,
                "up" => self.mouse(&tab, "mouseReleased", (x, y), button).await?,
                "wheel" => {
                    self.mouse(
                        &tab,
                        "mouseWheel",
                        (x, y),
                        json!({"deltaX": number("dx"), "deltaY": number("dy")}),
                    )
                    .await?;
                }
                "key" => {
                    self.key(&tab, event["key"].as_str().unwrap_or_default())
                        .await?;
                }
                "text" => {
                    let text = event["text"].as_str().unwrap_or_default();
                    if !text.is_empty() {
                        self.cdp
                            .call(
                                Some(&tab.session),
                                "Input.insertText",
                                json!({"text": text}),
                            )
                            .await?;
                    }
                }
                "back" => {
                    self.eval(id, "history.back()").await?;
                }
                "reload" => {
                    self.cdp
                        .call(Some(&tab.session), "Page.reload", json!({}))
                        .await?;
                }
                other => bail!("unknown input `{other}`"),
            }
        }
        Ok(())
    }

    // ─── The picture a viewer watches ──────────────────────────────

    async fn start_screencast(
        &self,
        session: &str,
        width: u32,
        height: u32,
        quality: u32,
    ) -> Result<()> {
        let scale = pixel_ratio(width);
        self.cdp
            .call(
                Some(session),
                "Page.startScreencast",
                json!({
                    "format": "jpeg",
                    "quality": quality,
                    "maxWidth": width * scale,
                    "maxHeight": height * scale,
                    "everyNthFrame": 1,
                }),
            )
            .await
            .map(|_| ())
    }

    /// The newest picture of tab `id` laid out `width` × `height`, once
    /// there is one newer than `after`; `None` when `wait` passes first.
    /// Asking starts the watch; a watch nobody asks about is ended by
    /// [`Self::end_idle_watch`].
    pub async fn frame(
        &self,
        id: &str,
        width: u32,
        height: u32,
        after: u64,
        wait: Duration,
    ) -> Result<Option<Frame>> {
        let width = width.clamp(240, 1920);
        let height = height.clamp(240, 1920);
        let tab = self.tab(id).await?;
        // A page the person can see here keeps its size; what they look
        // at must not change because a phone watches it too (ADR-163 D8).
        let in_window = self.windows
            && self
                .window_of(&tab.target)
                .await
                .is_some_and(|(_, state)| state != "minimized");
        let same = {
            let mut watch = lock(&self.watch);
            match watch.as_mut() {
                Some(w)
                    if w.session == tab.session
                        && (w.width, w.height, w.in_window) == (width, height, in_window) =>
                {
                    w.last_asked = Instant::now();
                    true
                }
                _ => false,
            }
        };
        if !same {
            self.end_watch().await;
            if !in_window {
                self.cdp
                    .call(
                        Some(&tab.session),
                        "Emulation.setDeviceMetricsOverride",
                        json!({
                            "width": width, "height": height,
                            "deviceScaleFactor": pixel_ratio(width), "mobile": width < 600,
                        }),
                    )
                    .await?;
            }
            if !self.windows {
                let _ = self
                    .cdp
                    .call(Some(&tab.session), "Page.bringToFront", json!({}))
                    .await;
            }
            *lock(&self.watch) = Some(Watch {
                tab: id.to_string(),
                session: tab.session.clone(),
                width,
                height,
                in_window,
                quality: 60,
                latest: None,
                last_asked: Instant::now(),
            });
            self.start_screencast(&tab.session, width, height, 60)
                .await?;
        }
        let until = Instant::now() + wait;
        loop {
            let ready = self.frame_ready.notified();
            let newest = lock(&self.watch).as_ref().and_then(|w| w.latest.clone());
            if let Some(frame) = newest.filter(|f| f.seq > after) {
                return Ok(Some(frame));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() || tokio::time::timeout(left, ready).await.is_err() {
                return Ok(None);
            }
        }
    }

    /// Stop sending pictures and lay the tab out at its usual size again.
    pub async fn end_watch(&self) {
        let ended = lock(&self.watch).take();
        if let Some(watch) = ended {
            let _ = self
                .cdp
                .call(Some(&watch.session), "Page.stopScreencast", json!({}))
                .await;
            if !watch.in_window {
                let _ = self
                    .cdp
                    .call(
                        Some(&watch.session),
                        "Emulation.clearDeviceMetricsOverride",
                        json!({}),
                    )
                    .await;
            }
        }
    }

    /// End the watch when no viewer asked for a picture within `idle`.
    /// Returns whether a watch is still running.
    pub async fn end_idle_watch(&self, idle: Duration) -> bool {
        let state = lock(&self.watch)
            .as_ref()
            .map(|w| w.last_asked.elapsed() > idle);
        match state {
            Some(true) => {
                self.end_watch().await;
                false
            }
            Some(false) => true,
            None => false,
        }
    }
}

/// What the browser says of itself in client hints: the same Chrome,
/// without the headless name (overriding the name alone would leave
/// these empty).
fn client_hints(full_version: &str) -> Value {
    let major = full_version.split('.').next().unwrap_or_default();
    let brands = |version: &str| {
        json!([
            {"brand": "Chromium", "version": version},
            {"brand": "Google Chrome", "version": version},
            {"brand": "Not?A_Brand", "version": "99"},
        ])
    };
    json!({
        "brands": brands(major),
        "fullVersionList": brands(full_version),
        "platform": match std::env::consts::OS {
            "macos" => "macOS",
            "windows" => "Windows",
            _ => "Linux",
        },
        "platformVersion": "",
        "architecture": if std::env::consts::ARCH == "aarch64" { "arm" } else { "x86" },
        "model": "",
        "mobile": false,
    })
}

/// Pictures for a phone-sized view are sent at twice its size, so they
/// stay sharp on its screen.
fn pixel_ratio(width: u32) -> u32 {
    if width < 600 {
        2
    } else {
        1
    }
}

/// `(name, code, key code, text)` of the keys a peko or a viewer may press.
const KEYS: &[(&str, &str, u32, Option<&str>)] = &[
    ("Enter", "Enter", 13, Some("\r")),
    ("Tab", "Tab", 9, None),
    ("Escape", "Escape", 27, None),
    ("Backspace", "Backspace", 8, None),
    ("Delete", "Delete", 46, None),
    ("Space", "Space", 32, Some(" ")),
    ("ArrowUp", "ArrowUp", 38, None),
    ("ArrowDown", "ArrowDown", 40, None),
    ("ArrowLeft", "ArrowLeft", 37, None),
    ("ArrowRight", "ArrowRight", 39, None),
    ("PageUp", "PageUp", 33, None),
    ("PageDown", "PageDown", 34, None),
    ("Home", "Home", 36, None),
    ("End", "End", 35, None),
];

/// Other names for some of [`KEYS`], as `Computer` and people write them.
const KEY_ALIASES: &[(&str, &str)] = &[
    ("esc", "Escape"),
    ("return", "Enter"),
    ("del", "Delete"),
    ("up", "ArrowUp"),
    ("down", "ArrowDown"),
    ("left", "ArrowLeft"),
    ("right", "ArrowRight"),
    ("pgup", "PageUp"),
    ("pgdn", "PageDown"),
    ("spacebar", "Space"),
];

fn key_definition(key: &str) -> Option<(&'static str, u32, Option<&'static str>)> {
    let key = KEY_ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(key))
        .map_or(key, |(_, name)| name);
    KEYS.iter()
        .find(|k| k.0.eq_ignore_ascii_case(key))
        .map(|k| (k.1, k.2, k.3))
}

/// The names of the keys [`Browser::press`] takes.
#[must_use]
pub fn key_names() -> Vec<&'static str> {
    KEYS.iter().map(|k| k.0).collect()
}

fn point(at: &Value) -> (f64, f64) {
    let number = |key: &str| at[key].as_f64().unwrap_or(0.0);
    (number("x"), number("y"))
}

fn not_visible(reference: u64) -> String {
    format!(
        "[{reference}] is not visible on the page, so nothing was done. If it is in a closed \
         section or menu, open that first"
    )
}

/// Why control `reference` was not pressed, from what [`LOCATE_JS`] says.
/// `under_mouse`: it could be until the mouse was on it.
fn not_pressed(reference: u64, at: &Value, under_mouse: bool) -> String {
    let Some(covered) = at["covered"].as_str() else {
        return if at["off"] == true {
            format!("[{reference}] takes no clicks now; nothing was clicked")
        } else {
            not_visible(reference)
        };
    };
    match at["by"].as_u64() {
        _ if under_mouse => format!(
            "[{reference}] is covered by \"{covered}\" as soon as the mouse is on it; nothing was \
             clicked. Use what is shown there now, or another control"
        ),
        Some(by) => format!(
            "[{reference}] is covered by [{by}] \"{covered}\"; nothing was clicked. Click [{by}] if \
             that is what you want, or close it first"
        ),
        None => format!(
            "[{reference}] is covered by \"{covered}\"; nothing was clicked. Close or answer that \
             first"
        ),
    }
}

/// What a page's dialog says, cut when it is long.
fn said_in_short(message: &str) -> String {
    let mut said: String = message.chars().take(300).collect();
    if said.len() < message.len() {
        said.push('…');
    }
    said
}

fn no_tab(id: &str) -> anyhow::Error {
    anyhow!("no tab `{id}`; `tabs` lists the open ones, and `open` without `tab` opens a new one")
}

/// Whether `url` is Google saying it will not sign anyone in here: it
/// does that in any browser a program is connected to (ADR-163 D2a).
#[must_use]
pub fn refuses_sign_in(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.host_str() == Some("accounts.google.com") && url.path().contains("/signin/rejected")
    })
}

/// Where to sign in, given the pages that led there, the current one
/// last: that page, but where Google refused, the site before Google's
/// own pages (its *Continue with Google*), or the page Google was asked
/// to go on to.
fn sign_in_from(pages: &[&str]) -> String {
    let Some(last) = pages.last() else {
        return String::new();
    };
    if !refuses_sign_in(last) {
        return (*last).to_string();
    }
    let web = |url: &&str| url.starts_with("http");
    let site = |url: &str| url::Url::parse(url).ok()?.host_str().map(str::to_string);
    let before = pages
        .iter()
        .rev()
        .copied()
        .filter(web)
        .find(|url| site(url).is_some_and(|host| host != "accounts.google.com"));
    let goes_on = || {
        let url = url::Url::parse(last).ok()?;
        let to = url.query_pairs().find(|(key, _)| key == "continue")?.1;
        to.starts_with("https://").then(|| to.into_owned())
    };
    before
        .map(str::to_string)
        .or_else(goes_on)
        .unwrap_or_else(|| "https://accounts.google.com/".to_string())
}

/// The page as text, with a numbered reference on each control. Runs in
/// the tab's isolated context; the references live there until the page
/// navigates. A control keeps its number across reads of the same page,
/// so references from an earlier read stay good while their control is
/// still there.
const SNAPSHOT_JS: &str = r#"(() => {
  const refs = globalThis.__pekoRefs instanceof Map ? globalThis.__pekoRefs : new Map();
  const ids = globalThis.__pekoIds instanceof WeakMap ? globalThis.__pekoIds : new WeakMap();
  globalThis.__pekoRefs = refs;
  globalThis.__pekoIds = ids;
  for (const [n, el] of refs) if (!el.isConnected) refs.delete(n);
  const out = [];
  const push = s => { out.push(s); };
  const clean = s => (s || '').replace(/\s+/g, ' ').trim();
  const SKIP = new Set(['SCRIPT','STYLE','NOSCRIPT','TEMPLATE','HEAD','META','LINK','TITLE']);
  const BLOCK = new Set(['P','DIV','SECTION','ARTICLE','HEADER','FOOTER','MAIN','NAV','ASIDE','UL','OL','LI','TABLE','TR','FORM','FIELDSET','H1','H2','H3','H4','H5','H6','BLOCKQUOTE','PRE','DL','DT','DD','HR','BR','DETAILS','FIGURE']);
  const ROLES = new Set(['button','link','checkbox','radio','tab','menuitem','option','switch','combobox','textbox','searchbox']);
  const INNER = ['a[href]','button','summary','select','textarea','input:not([type=hidden])','[contenteditable]','[onclick]',...Array.from(ROLES, r => '[role=' + r + ']')].join(',');
  const visible = el => {
    const s = getComputedStyle(el);
    return s.display !== 'none' && s.visibility !== 'hidden';
  };
  const CELL = 'td,th,[role=cell],[role=gridcell],[role=columnheader],[role=rowheader]';
  globalThis.__pekoInner = INNER;
  // A box to tick, or a file to choose, that is drawn by its label.
  const byLabel = el => el.tagName === 'INPUT' && ['checkbox','radio','file'].includes(el.type);
  const drawnByLabel = el => byLabel(el) && Array.from(el.labels || []).some(l => l.getClientRects().length > 0);
  // Whether `walk` comes to a control and lists it.
  const listed = el => {
    if (!visible(el) && !drawnByLabel(el)) return false;
    for (let up = el.parentNode || el.host; up; up = up.parentNode || up.host) if (up.nodeType === 1 && !visible(up)) return false;
    return true;
  };
  const stoodFor = new Set();
  const cut = (s, most = 120) => s.length > most ? s.slice(0, most) + '…' : s;
  const quoted = (s, most) => '"' + (s.length > most ? s.slice(0, most) + '…" (' + s.length + ' characters)' : s + '"');
  const named = el => {
    const by = (el.getAttribute('aria-labelledby') || '').split(/\s+/).filter(Boolean).map(id => el.getRootNode().getElementById(id));
    return clean(el.getAttribute('aria-label')) || clean(by.map(e => e ? e.innerText : '').join(' '));
  };
  const labelOf = (el, kind) => {
    let label = named(el);
    if (!label && el.labels && el.labels.length) label = el.labels[0].innerText;
    if (!label && el.id) {
      const by = el.ownerDocument.querySelector('label[for="' + CSS.escape(el.id) + '"]');
      if (by) label = by.innerText;
    }
    if (!label && kind !== 'editable' && !['INPUT','TEXTAREA','SELECT'].includes(el.tagName)) label = el.innerText;
    if (!label) label = el.getAttribute('placeholder') || el.getAttribute('title') || el.getAttribute('alt') || el.getAttribute('name') || '';
    if (!label) { const img = el.querySelector && el.querySelector('img[alt]'); if (img) label = img.alt; }
    return cut(clean(label));
  };
  // Where a link goes: without the site when it is this one, and nothing
  // for a place on this page.
  const goesTo = el => {
    try {
      const u = new URL(el.href);
      if (!/^https?:$/.test(u.protocol)) return '';
      if (u.hash && u.href.split('#')[0] === location.href.split('#')[0]) return '';
      const to = u.origin === location.origin ? u.pathname + u.search + u.hash : u.href;
      return ' ' + cut(to, 200);
    } catch (_) { return ''; }
  };
  const site = src => {
    try { const u = new URL(src); return ' from ' + (/^https?:$/.test(u.protocol) ? cut(u.origin + u.pathname, 200) : u.protocol); }
    catch (_) { return ''; }
  };
  const describe = el => {
    const tag = el.tagName;
    const role = (el.getAttribute('role') || '').toLowerCase();
    if (tag === 'A' && el.hasAttribute('href')) return 'link';
    if (tag === 'BUTTON' || tag === 'SUMMARY') return 'button';
    if (tag === 'SELECT') return 'list';
    if (tag === 'TEXTAREA') return 'field';
    if (tag === 'INPUT') {
      const type = (el.type || 'text').toLowerCase();
      if (type === 'hidden') return null;
      if (['submit','button','reset','image'].includes(type)) return 'button';
      if (type === 'checkbox' || type === 'radio') return type;
      return type === 'text' ? 'field' : 'field (' + type + ')';
    }
    if (el.isContentEditable && !(el.parentElement && el.parentElement.isContentEditable)) return 'editable';
    if (ROLES.has(role)) return role;
    if (el.hasAttribute('onclick')) return 'clickable';
    // What the label is for is listed, and takes the click.
    if (tag === 'LABEL' && el.control && listed(el.control)) return null;
    if (getComputedStyle(el).cursor === 'pointer' && !(el.parentElement && getComputedStyle(el.parentElement).cursor === 'pointer')) return 'clickable';
    return null;
  };
  // `inside`: what it holds is listed after it, not in its label.
  const control = (el, kind, inside) => {
    let n = ids.get(el);
    if (n === undefined) {
      n = (globalThis.__pekoNext || 0) + 1;
      globalThis.__pekoNext = n;
      ids.set(el, n);
    }
    refs.set(n, el);
    let line = '[' + n + '] ' + kind;
    const label = inside ? cut(named(el)) : labelOf(el, kind);
    if (label) line += ' "' + label + '"';
    const tag = el.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA') {
      const type = (el.type || '').toLowerCase();
      if (type === 'checkbox' || type === 'radio') line += el.checked ? ' (checked)' : ' (not checked)';
      else if (type === 'password') line += el.value ? ' = (filled)' : ' = (empty)';
      else if (el.value) line += ' = ' + quoted(clean(el.value), 120);
      else line += ' = (empty)';
    } else if (tag === 'SELECT') {
      const chosen = el.selectedOptions[0];
      line += ' = "' + clean(chosen ? chosen.text : '') + '"';
      const options = Array.from(el.options).map(o => clean(o.text)).filter(Boolean);
      if (options.length) line += ' options: ' + options.slice(0, 30).join(' | ');
      if (options.length > 30) line += ' | … (' + (options.length - 30) + ' more; `type` one by name)';
    } else {
      if (tag === 'A') line += goesTo(el);
      if (kind === 'editable') { const held = clean(el.innerText); line += held ? ' = ' + quoted(held, 2000) : ' = (empty)'; }
      const aria = k => el.getAttribute('aria-' + k);
      if (aria('checked')) line += aria('checked') === 'true' ? ' (checked)' : aria('checked') === 'mixed' ? ' (partly checked)' : ' (not checked)';
      if (aria('selected') === 'true' || aria('pressed') === 'true') line += ' (selected)';
      if (aria('expanded')) line += aria('expanded') === 'true' ? ' (open)' : ' (closed)';
    }
    if (el.matches(':disabled') || el.getAttribute('aria-disabled') === 'true') line += ' (disabled)';
    push('\n' + line + '\n');
  };
  const within = el => {
    if (el.shadowRoot) for (const child of el.shadowRoot.childNodes) walk(child);
    for (const child of el.childNodes) walk(child);
  };
  const walk = node => {
    if (node.nodeType === 3) { if (node.nodeValue) push(node.nodeValue.replace(/\s+/g, ' ')); return; }
    if (node.nodeType !== 1) return;
    const el = node;
    if (SKIP.has(el.tagName)) return;
    if (!visible(el) && !drawnByLabel(el)) return;
    // The label of a box that lies in a part of the page that is not shown
    // is the box, as a person sees it.
    if (el.tagName === 'LABEL' && el.control && byLabel(el.control) && !listed(el.control)) {
      if (!stoodFor.has(el.control)) control(el.control, describe(el.control));
      stoodFor.add(el.control);
      within(el);
      push('\n');
      return;
    }
    const kind = describe(el);
    if (kind) {
      const shadow = el.shadowRoot;
      const inside = kind !== 'editable' && !['INPUT','TEXTAREA','SELECT'].includes(el.tagName)
        && (clean(el.innerText).length > 120 || el.querySelector(INNER + ',' + CELL) || (shadow && (shadow.querySelector(INNER) || !clean(el.innerText))));
      control(el, kind, inside);
      if (inside) { within(el); push('\n'); }
      return;
    }
    if (el.tagName === 'IMG') { const alt = clean(el.alt); if (alt) push(' (image: ' + cut(alt) + ') '); return; }
    if (el.tagName === 'SVG' || el.tagName === 'svg' || el.tagName === 'CANVAS' || el.tagName === 'VIDEO') return;
    if (el.tagName === 'IFRAME') {
      if (el.contentDocument) { if (el.contentDocument.body) { push('\n'); walk(el.contentDocument.body); push('\n'); } }
      else if (el.offsetWidth >= 30 && el.offsetHeight >= 30) push('\n(a frame' + site(el.src) + ' that cannot be read; `screenshot` shows it)\n');
      return;
    }
    const cell = el.matches(CELL);
    const block = (BLOCK.has(el.tagName) || el.matches('[role=row]')) && !cell;
    if (block) push('\n');
    if (/^H[1-6]$/.test(el.tagName)) push('#'.repeat(+el.tagName[1]) + ' ');
    if (el.tagName === 'LI') push('- ');
    within(el);
    if (cell && el.nextElementSibling) push(' | ');
    if (block) push('\n');
  };
  if (document.body) walk(document.body);
  const text = out.join('').replace(/[ \t]+\n/g, '\n').replace(/\n[ \t]+/g, '\n').replace(/\n{3,}/g, '\n\n').replace(/[ \t]{2,}/g, ' ').trim();
  return { url: location.href, title: document.title, text };
})()"#;

/// Scroll a control into view and say where a click presses it (`x`, `y`,
/// and `point`, to ask about that place again), or else what is in the way
/// (`covered`, and `away` from it), or that it cannot be seen (`unseen`) or
/// takes no clicks (`off`).
///
/// A click presses the nearest control that holds what lies on top there.
/// The first place where that is this one or its label is taken; one where it
/// is a button inside a card or a link in a label is passed over. Something
/// else on top there will do only when it is there for this control alone
/// (`standsForIt`), and covers all of it or leaves no place of its own.
const LOCATE_JS: &str = r#"(n, asked) => {
  const el = globalThis.__pekoRefs && globalThis.__pekoRefs.get(n);
  if (!el || !el.isConnected) return { error: 'stale' };
  const inner = globalThis.__pekoInner, ids = globalThis.__pekoIds;
  const clean = s => (s || '').replace(/\s+/g, ' ').trim();
  const up = node => node.assignedSlot || node.parentNode || node.host || null;
  const holds = (outer, node) => {
    for (; node; node = up(node)) if (node === outer) return true;
    return false;
  };
  const its = [el, ...(el.labels || [])];
  if (el.tagName === 'LABEL' && el.control) its.push(el.control);
  const isIts = e => its.includes(e);
  const isControl = e => ids.has(e) || e.matches(inner);
  const presses = node => {
    for (; node; node = up(node)) if (isIts(node) || (node.nodeType === 1 && isControl(node))) return node;
    return null;
  };
  const sized = e => { const r = e.getBoundingClientRect(); return (r.width > 0 || r.height > 0) && getComputedStyle(e).visibility !== 'hidden'; };
  // What lies on top at a point, in shadow trees too.
  const onTop = (doc, x, y) => {
    let hit = doc.elementFromPoint(x, y);
    while (hit && hit.shadowRoot) {
      const within = hit.shadowRoot.elementFromPoint(x, y);
      if (!within || within === hit || !holds(hit, within)) break;
      hit = within;
    }
    return hit;
  };
  // A point of the control's document as one of the window's, and what lies
  // on top there: also what lies over the frames it is in.
  const reach = ({ x, y }) => {
    let hit = onTop(el.ownerDocument, x, y);
    for (let win = el.ownerDocument.defaultView; win && win !== win.top && win.frameElement; win = win.parent) {
      const frame = win.frameElement, r = frame.getBoundingClientRect(), s = getComputedStyle(frame);
      x = r.left + (frame.clientLeft + parseFloat(s.paddingLeft) + x) * (r.width / frame.offsetWidth || 1);
      y = r.top + (frame.clientTop + parseFloat(s.paddingTop) + y) * (r.height / frame.offsetHeight || 1);
      const over = onTop(frame.ownerDocument, x, y);
      if (!over || !holds(over, frame)) hit = over;
    }
    return { x, y, hit };
  };
  // Its middle, then along its edges; of each line, for a link over several.
  const points = box => [box.getBoundingClientRect(), ...box.getClientRects()].flatMap(r => {
    const along = (from, size) => [from + size / 2, from + Math.min(4, size / 2), from + size - Math.min(4, size / 2)];
    return along(r.top, r.height).flatMap(y => along(r.left, r.width).map(x => ({ x, y })));
  });
  const show = box => box.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const find = (boxes, right) => {
    const at = point => { const { x, y, hit } = reach(point); return hit && right(hit) ? { x, y, point } : null; };
    let found = asked && at(asked);
    for (const box of boxes) {
      if (found) break;
      show(box);
      for (const point of points(box)) if ((found = at(point))) break;
    }
    return found;
  };
  // Whether every control in a box is one `right` says yes to.
  const only = (box, right) => [box, box.shadowRoot].every(root => !root || Array.from(root.querySelectorAll('*'))
    .every(e => (!isControl(e) || right(e) || !sized(e)) && (!e.shadowRoot || only(e.shadowRoot, right))));
  const shows = (box, but) => {
    if (getComputedStyle(box).backgroundImage !== 'none') return true;
    if (Array.from(box.querySelectorAll('img,svg,canvas,video')).some(e => sized(e) && !holds(but, e))) return true;
    const texts = document.createTreeWalker(box, NodeFilter.SHOW_TEXT);
    while (texts.nextNode()) if (clean(texts.currentNode.data) && !holds(but, texts.currentNode) && sized(texts.currentNode.parentElement)) return true;
    return false;
  };
  const inside = (r, all) => r.left >= all.left - 8 && r.right <= all.right + 8 && r.top >= all.top - 8 && r.bottom <= all.bottom + 8;
  // Whether it lies on (nearly) all of the control.
  const covers = e => {
    const r = e.getBoundingClientRect(), mine = el.getBoundingClientRect();
    const both = Math.max(0, Math.min(r.right, mine.right) - Math.max(r.left, mine.left)) * Math.max(0, Math.min(r.bottom, mine.bottom) - Math.max(r.top, mine.top));
    return both >= mine.width * mine.height * 0.9;
  };
  // A field, a box to tick: pages hide the real one and draw their own.
  const field = el.matches('input,select,textarea,[role=checkbox],[role=radio],[role=switch],[role=combobox]');
  const standsForIt = hit => {
    const to = presses(hit), mine = el.getBoundingClientRect();
    // Around one control and nothing else: that one is all of it.
    if (to && holds(el, to)) {
      const all = to.getBoundingClientRect();
      return all.width * 2 >= mine.width && all.height * 2 >= mine.height && !shows(el, to) && only(el, c => holds(to, c));
    }
    // A link over the whole card its own link is in, to the same page.
    if (to && el.tagName === 'A' && to.tagName === 'A' && to.href === el.href && to.target === el.target && /^http/.test(el.href)
      && el.href.split('#')[0] !== el.ownerDocument.location.href.split('#')[0]) return true;
    // The box a field is in, with no other control: the page draws it there.
    if (holds(hit, el)) return field && only(to || hit, isIts);
    // Drawn over it, in a box with it: no control, and nothing that stays in
    // place when the page scrolls. What has a number of its own covers it
    // whole.
    let both = el;
    while (both && !holds(both, hit)) both = up(both);
    if (both && both.nodeType === 11) both = both.host;
    if (!both || both.nodeType !== 1 || both === both.ownerDocument.body || both === both.ownerDocument.documentElement) return false;
    let drawn = hit;
    for (let e = hit; e && e !== both; e = up(e)) {
      if (e.nodeType !== 1) continue;
      if (e.matches(inner) || /fixed|sticky/.test(getComputedStyle(e).position)) return false;
      if (ids.has(e) && !covers(e)) return false;
      drawn = e;
    }
    if (!only(drawn, c => !c.matches(inner))) return false;
    const alone = () => only(both, c => isIts(c) || holds(drawn, c));
    // Words over a field that is not drawn itself are what it holds.
    if (clean(drawn.innerText)) {
      let drawnItself = true;
      for (let e = el; e !== both; e = up(e)) {
        if (e.nodeType !== 1) continue;
        const r = e.getBoundingClientRect();
        if (getComputedStyle(e).opacity === '0' || Math.min(r.width, r.height) <= 2) drawnItself = false;
      }
      return field && !drawnItself && alone();
    }
    const over = hit.getBoundingClientRect(), small = box => box.height <= Math.max(64, mine.height * 1.5);
    return small(over) && (inside(over, mine) || (small(both.getBoundingClientRect()) && alone()));
  };
  // Whether the boxes it is in cut off all of it, as a closed section does.
  const cutOff = box => {
    let seen = box.getBoundingClientRect(), place = getComputedStyle(box).position;
    for (let e = up(box); e; e = up(e)) {
      if (e.nodeType !== 1 || e === e.ownerDocument.body || e === e.ownerDocument.documentElement) continue;
      const s = getComputedStyle(e);
      if (place === 'fixed' ? s.transform === 'none' : place === 'absolute' && s.position === 'static' && s.transform === 'none') continue;
      place = s.position;
      if (s.overflow === 'visible' || /^(inline|contents)$/.test(s.display)) continue;
      const r = e.getBoundingClientRect();
      seen = { left: Math.max(seen.left, r.left), right: Math.min(seen.right, r.right), top: Math.max(seen.top, r.top), bottom: Math.min(seen.bottom, r.bottom) };
      if (seen.left >= seen.right || seen.top >= seen.bottom) return true;
    }
    return false;
  };
  const about = { tag: el.tagName.toLowerCase(), type: (el.type || '').toLowerCase() };
  const boxes = its.filter(sized);
  const direct = hit => isIts(presses(hit)) || (!holds(hit, el) && covers(hit) && standsForIt(hit));
  let at = find(boxes, direct);
  if (at) return { ...about, ...at };
  // What it holds may have room of its own, where it has none itself.
  const parts = Array.from(el.querySelectorAll('*')).filter(e => presses(e) === el && sized(e)).slice(0, 50);
  if (!boxes.length && !parts.length) return { error: 'hidden' };
  if (!boxes.length) boxes.push(parts[0]);
  at = find(parts, direct);
  if (!at && boxes.every(cutOff)) return { ...about, unseen: true };
  at = at || find([...boxes, ...parts], standsForIt);
  if (at) return { ...about, ...at };
  show(boxes[0]);
  const over = reach(points(boxes[0])[0]).hit;
  if (!over) return { ...about, unseen: true };
  const to = presses(over);
  if (!to && holds(over, el)) return getComputedStyle(el).pointerEvents === 'none' ? { ...about, off: true } : { ...about, unseen: true };
  const name = clean((to || over).innerText) || clean((to || over).getAttribute('aria-label')) || (to || over).id || (to || over).tagName.toLowerCase();
  const number = globalThis.__pekoRefs.get(ids.get(to)) === to ? ids.get(to) : null;
  // A corner of the window with nothing there but what holds them both.
  const corners = [0, innerHeight - 1].flatMap(y => [0, innerWidth - 1].map(x => ({ x, y })));
  const away = corners.find(({ x, y }) => { const hit = onTop(document, x, y); return hit && holds(hit, el) && holds(hit, over); }) || corners[0];
  return { ...about, covered: name.length > 80 ? name.slice(0, 80) + '…' : name, by: number, away };
}"#;

/// Fields that take no typed text: their value is set whole.
const SET_TYPES: [&str; 7] = [
    "date",
    "time",
    "datetime-local",
    "month",
    "week",
    "color",
    "range",
];

/// Give one of [`SET_TYPES`] the value `wanted`. The error does not repeat
/// it: it may be a secret.
const SET_JS: &str = r#"(n, wanted) => {
  const el = globalThis.__pekoRefs && globalThis.__pekoRefs.get(n);
  if (!el) return { error: 'the field is not on the page any more' };
  if (el.matches(':disabled') || el.readOnly) return { error: 'this ' + el.type + ' field cannot be changed' };
  const before = el.value;
  wanted = wanted.trim();
  el.focus();
  el.value = wanted;
  const took = el.type === 'range' ? el.value !== '' && Number(el.value) === Number(wanted)
    : el.type === 'color' ? el.value.toLowerCase() === wanted.toLowerCase() : el.value !== '';
  if (wanted && !took) {
    el.value = before;
    const takes = { date: '2027-01-05', time: '14:30', 'datetime-local': '2027-01-05T14:30', month: '2027-01', week: '2027-W01', color: '#aabbcc',
      range: 'a number from ' + (el.min || 0) + ' to ' + (el.max || 100) + (el.step ? ' in steps of ' + el.step : '') };
    return { error: 'this ' + el.type + ' field did not take that text; it takes ' + takes[el.type] };
  }
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
  return { ok: true };
}"#;

/// Focus a field and select what it holds, so typed text replaces it.
const FOCUS_JS: &str = r#"(n) => {
  const el = globalThis.__pekoRefs && globalThis.__pekoRefs.get(n);
  if (!el) return { error: 'the field is not on the page any more' };
  if (el.matches(':disabled') || el.readOnly) return { error: 'this field cannot be changed' };
  el.focus();
  if (typeof el.select === 'function') { try { el.select(); } catch (_) {} }
  else if (el.isContentEditable) {
    const range = el.ownerDocument.createRange();
    range.selectNodeContents(el);
    const selection = el.ownerDocument.defaultView.getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
  }
  return { ok: true };
}"#;

/// Whether the page shows `wanted`, ignoring case and spacing: its text,
/// what its fields hold, and same-origin frames.
const SHOWS_JS: &str = r#"(wanted) => {
  const norm = s => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
  const target = norm(wanted);
  if (!target) return true;
  const look = doc => {
    if (!doc || !doc.body) return false;
    if (norm(doc.body.innerText).includes(target)) return true;
    for (const el of doc.querySelectorAll('input:not([type=password]), textarea')) if (norm(el.value).includes(target)) return true;
    for (const frame of doc.querySelectorAll('iframe')) { try { if (look(frame.contentDocument)) return true; } catch (_) {} }
    return false;
  };
  return look(document);
}"#;

/// Choose the option of a list whose text or value is `wanted`.
const SELECT_JS: &str = r#"(n, wanted) => {
  const el = globalThis.__pekoRefs && globalThis.__pekoRefs.get(n);
  if (!el) return { error: 'the list is not on the page any more' };
  if (el.matches(':disabled')) return { error: 'this list cannot be changed' };
  const norm = s => (s || '').replace(/\s+/g, ' ').trim().toLowerCase();
  const option = Array.from(el.options).find(o => norm(o.text) === norm(wanted) || o.value === wanted);
  if (!option) return { error: 'the list has no such option; nothing was chosen' };
  el.value = option.value;
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
  return { ok: true };
}"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_found_whatever_their_case() {
        assert_eq!(key_definition("enter"), Some(("Enter", 13, Some("\r"))));
        assert_eq!(key_definition("PageDown"), Some(("PageDown", 34, None)));
        assert!(key_definition("F13").is_none());
        for (alias, code) in [
            ("esc", "Escape"),
            ("Return", "Enter"),
            ("Down", "ArrowDown"),
            ("pgdn", "PageDown"),
        ] {
            assert_eq!(key_definition(alias).unwrap().0, code);
        }
    }

    #[test]
    fn a_refused_sign_in_starts_again_from_the_site_that_asked_for_it() {
        let refused = "https://accounts.google.com/v3/signin/rejected?continue=https%3A%2F%2Fmail.google.com%2F&rrk=46";
        assert!(refuses_sign_in(refused));
        assert!(!refuses_sign_in("https://evil.example/signin/rejected"));
        assert_eq!(
            sign_in_from(&["about:blank", "https://shop.example/login"]),
            "https://shop.example/login"
        );
        assert_eq!(
            sign_in_from(&[
                "https://shop.example/login",
                "https://accounts.google.com/v3/signin/identifier",
                refused
            ]),
            "https://shop.example/login"
        );
        assert_eq!(
            sign_in_from(&["about:blank", refused]),
            "https://mail.google.com/"
        );
        assert_eq!(
            sign_in_from(&["https://accounts.google.com/signin/rejected"]),
            "https://accounts.google.com/"
        );
    }

    #[test]
    fn a_phone_sized_view_gets_sharper_pictures() {
        assert_eq!(pixel_ratio(390), 2);
        assert_eq!(pixel_ratio(1280), 1);
    }
}
