//! The browser a person and their pekos share (ADR-119, ADR-163).
//!
//! One Chrome per person, in a profile of its own, started on first use
//! and stopped when idle. Pekos work in it with the `Browser` tool, in
//! tabs behind the person's or in a minimised window; the person opens
//! the window when they want to, and uses it like any other. A peko may
//! have a hidden browser of its own instead.
//!
//! Its owner can also watch a tab and take control of it from any of
//! their devices, to sign in or pass a check; while they hold control
//! pekos' calls change nothing there, and nothing from that time reaches
//! the model or the ledger.

pub mod cdp;
pub mod engine;
mod helper;
pub mod install;
mod launch;
#[cfg(target_os = "macos")]
mod own_copy;
mod quiet;
mod seat;
pub mod settings;
mod turns;
pub mod verbs;
mod work;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

use crate::principal::manager::PrincipalManager;
use crate::principal::Principal;
pub use engine::{Browser, Frame, Snapshot, TabInfo, Who};
pub use launch::{Launch, Transport};
pub use seat::Seat;
use settings::{Settings, Uses};
pub use work::Work;

/// The tool's wire name.
pub const BROWSER_TOOL_NAME: &str = "Browser";

/// How a peko's request for its owner's hand starts, in the owner's
/// conversation with it.
pub const BROWSER_NOTICE_PREFIX: &str = "🌐 Browser needs you";

/// A browser nobody has used or watched for this long is stopped.
pub const IDLE_STOP: Duration = Duration::from_mins(15);

/// A viewer the runtime has not heard from for this long is gone
/// (ADR-108 D4's rule for a phone's watch).
pub const VIEWER_GONE: Duration = Duration::from_secs(90);

/// The person at this computer, as a viewer.
pub const LOCAL_VIEWER: &str = "local";

/// How long a request for the owner's hand waits.
pub const HANDOFF_TTL_HOURS: i64 = 24;

/// Longest reason a hand-off may give.
pub const MAX_WHY_CHARS: usize = 300;

/// A peko's request that its owner step in.
#[derive(Debug, Clone)]
pub struct Handoff {
    pub why: String,
    pub tab: String,
    pub url: String,
    /// The session that asked, woken when the owner is done.
    pub session_id: Option<String>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
struct Controller {
    viewer: String,
    /// The tab they hold, for every peko; `None` holds all of this
    /// peko's.
    tab: Option<String>,
    since: DateTime<Utc>,
    last_seen: Instant,
}

#[derive(Default)]
struct State {
    controller: Option<Controller>,
    handoff: Option<Handoff>,
    /// Secrets the peko typed, taken out of what it reads back.
    typed: Vec<(String, String)>,
    /// What each run knows of a page, by run and tab: its address and its
    /// text.
    shown: HashMap<(String, String), (String, String)>,
    last_used: Option<Instant>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// One peko at a browser, and its owner's hand on what it does there.
pub struct PekoBrowser {
    who: Who,
    /// Its own hidden browser, used when it does not share.
    own: Arc<Seat>,
    /// The browser it uses now.
    seat: RwLock<Arc<Seat>>,
    state: Mutex<State>,
}

impl PekoBrowser {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// The browser this peko uses.
    #[must_use]
    pub fn seat(&self) -> Arc<Seat> {
        Arc::clone(&self.seat.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// Whether `tab` is one this peko works in: a viewer of the peko's
    /// browser sees those.
    fn works_in(&self, tab: &TabInfo) -> bool {
        let is_it = |who: &Option<Who>| who.as_ref().is_some_and(|who| who.id == self.who.id);
        !self.seat().shared || is_it(&tab.opened_by) || is_it(&tab.used_by)
    }

    /// The tabs it works in; `None` while its browser is not running.
    pub async fn tabs(&self) -> Option<Vec<TabInfo>> {
        let browser = self.seat().running().await?;
        let mut tabs = browser.tabs().await.ok()?;
        tabs.retain(|tab| self.works_in(tab));
        Some(tabs)
    }

    /// Whether it has a browser open: in a shared one, whether it has a
    /// tab there.
    pub async fn is_open(&self) -> bool {
        let shared = self.seat().shared;
        self.tabs()
            .await
            .is_some_and(|tabs| !shared || !tabs.is_empty())
    }

    fn touch(&self) {
        self.state().last_used = Some(Instant::now());
    }

    /// Whether `viewer` has control of `tab`, or of everything the peko
    /// has open.
    fn holds(&self, viewer: &str, tab: Option<&str>) -> bool {
        self.state()
            .controller
            .as_ref()
            .is_some_and(|c| c.viewer == viewer && (c.tab.is_none() || c.tab.as_deref() == tab))
    }

    /// Remember a secret the peko typed, so it is taken out of what the
    /// page shows back.
    pub fn remember_typed(&self, name: &str, value: &str) {
        if value.len() < crate::principal::secret_requests::MIN_REDACTED_LEN {
            return;
        }
        let mut state = self.state();
        if !state.typed.iter().any(|(n, v)| n == name && v == value) {
            state.typed.push((name.to_string(), value.to_string()));
        }
    }

    /// The text `run` knows of the page at `url` in `tab`.
    #[must_use]
    pub fn shown(&self, run: &str, tab: &str, url: &str) -> Option<String> {
        let state = self.state();
        let known = state.shown.get(&(run.to_string(), tab.to_string()));
        known
            .filter(|(at, _)| at == url)
            .map(|(_, text)| text.clone())
    }

    /// `run` was shown the page at `url` in `tab`, and knows it as `text`
    /// now; `None` when it has to be shown all of it again. Calls from a
    /// workflow, a hook or a client name no run: each may be another
    /// caller, so nothing is kept for them.
    pub fn note_shown(&self, run: &str, tab: &str, url: &str, text: Option<String>) {
        if run.is_empty() {
            return;
        }
        let key = (run.to_string(), tab.to_string());
        let mut state = self.state();
        match text {
            Some(text) => state.shown.insert(key, (url.to_string(), text)),
            None => state.shown.remove(&key),
        };
    }

    /// Forget what was shown of `tab`: it is closed.
    pub fn forget_shown(&self, tab: &str) {
        self.state().shown.retain(|(_, of), _| of != tab);
    }

    /// Text of a page as the peko may read it: its secrets taken out, and
    /// nothing in it that reads as the runtime's.
    #[must_use]
    pub fn clean(&self, text: &str) -> String {
        peko_tools_core::neutralize_runtime_tags(&self.scrub(text))
    }

    /// `text` with every secret the peko typed replaced by its name.
    #[must_use]
    pub fn scrub(&self, text: &str) -> String {
        // Not under the lock: a page may be long.
        let typed = self.state().typed.clone();
        crate::principal::typed_secrets::scrub(text, &typed)
    }

    /// The hand-off waiting for the owner, if it has not lapsed.
    #[must_use]
    pub fn handoff(&self) -> Option<Handoff> {
        let mut state = self.state();
        let lapsed = state
            .handoff
            .as_ref()
            .is_some_and(|h| h.at + chrono::Duration::hours(HANDOFF_TTL_HOURS) < Utc::now());
        if lapsed {
            state.handoff = None;
        }
        state.handoff.clone()
    }

    /// Who holds control, and since when.
    #[must_use]
    pub fn controller(&self) -> Option<(String, DateTime<Utc>)> {
        self.state()
            .controller
            .as_ref()
            .map(|c| (c.viewer.clone(), c.since))
    }
}

/// What the daemon lends the browsers: where they live, and how a
/// waiting session is woken.
pub struct BrowserDesk {
    browser_dir: PathBuf,
    /// The browser the person and their pekos share.
    shared: Arc<Seat>,
    settings: Settings,
    inbox: Arc<peko_session::InboxRegistry>,
    manager: Weak<PrincipalManager>,
    pekos: Mutex<HashMap<String, Arc<PekoBrowser>>>,
    installing: Mutex<InstallState>,
    /// Held while the installed browser is copied (macOS).
    #[cfg(target_os = "macos")]
    copying: tokio::sync::Mutex<()>,
    audit: Option<Arc<peko_observability::Observability>>,
}

/// Where a download of the runtime's own browser stands.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct InstallState {
    pub running: bool,
    pub done_bytes: u64,
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

static DESK: OnceLock<RwLock<Option<Arc<BrowserDesk>>>> = OnceLock::new();

fn desk_slot() -> &'static RwLock<Option<Arc<BrowserDesk>>> {
    DESK.get_or_init(|| RwLock::new(None))
}

/// Install the desk; the daemon calls this once its inboxes and
/// principals exist, and it starts the idle watch.
pub fn install_browser_desk(
    runtime_dir: &std::path::Path,
    inbox: Arc<peko_session::InboxRegistry>,
    manager: Weak<PrincipalManager>,
    audit: Arc<peko_observability::Observability>,
) -> Arc<BrowserDesk> {
    let mut desk = BrowserDesk::new(runtime_dir, inbox, manager);
    desk.audit = Some(audit);
    let desk = Arc::new(desk);
    *desk_slot().write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&desk));
    let weak = Arc::downgrade(&desk);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let Some(desk) = weak.upgrade() else { break };
            desk.tidy().await;
        }
    });
    desk
}

/// Write a viewer's picture (base64 JPEG) where the app on this computer
/// reads it: one file per peko, replaced whole each time.
pub fn write_frame_file(
    browser_dir: &std::path::Path,
    principal_id: &str,
    base64_jpeg: &str,
) -> Result<PathBuf> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_jpeg)
        .map_err(|e| anyhow!("the picture is not base64: {e}"))?;
    let safe: String = principal_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    anyhow::ensure!(!safe.is_empty(), "no peko to name the picture after");
    let dir = browser_dir.join("view");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{safe}.jpg"));
    let tmp = dir.join(format!("{safe}.jpg.tmp"));
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Install a desk with nothing behind it but a folder (tests of the
/// paths that reach it).
#[cfg(test)]
pub(crate) fn install_test_desk(runtime_dir: &std::path::Path) -> Arc<BrowserDesk> {
    let desk = Arc::new(BrowserDesk::new(
        runtime_dir,
        Arc::new(peko_session::InboxRegistry::new(
            crate::async_exec::executor::executor::default_inbox_factory(),
        )),
        Weak::new(),
    ));
    *desk_slot().write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&desk));
    desk
}

/// The installed desk, if any (none in CLI one-shots and most tests).
#[must_use]
pub fn browser_desk() -> Option<Arc<BrowserDesk>> {
    desk_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Run `run_id` ended: what it was shown is forgotten.
pub fn run_ended(run_id: &str) {
    if let Some(desk) = browser_desk() {
        for peko in lock(&desk.pekos).values() {
            peko.state().shown.retain(|(run, _), _| run != run_id);
        }
    }
}

/// What `control` changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlChange {
    Took,
    Released,
    /// Nothing changed (already held by this viewer, or not held).
    Unchanged,
}

impl BrowserDesk {
    #[must_use]
    pub fn new(
        runtime_dir: &std::path::Path,
        inbox: Arc<peko_session::InboxRegistry>,
        manager: Weak<PrincipalManager>,
    ) -> Self {
        Self {
            browser_dir: install::browser_dir(runtime_dir),
            // Beside the browser folder: a download clears that one.
            shared: Seat::new(runtime_dir.join("browser-profile"), true),
            settings: Settings::load(runtime_dir),
            inbox,
            manager,
            pekos: Mutex::default(),
            installing: Mutex::default(),
            #[cfg(target_os = "macos")]
            copying: tokio::sync::Mutex::default(),
            audit: None,
        }
    }

    /// A loaded principal by id.
    pub async fn principal(&self, principal_id: &str) -> Option<Arc<Principal>> {
        let manager = self.manager.upgrade()?;
        crate::daemon::cron_engine::resolve_principal(
            &manager,
            &peko_subject::PrincipalId(principal_id.to_string()),
        )
        .await
    }

    /// The browser to start, if this computer has one.
    #[must_use]
    pub fn found(&self) -> Option<install::Found> {
        install::find(&self.browser_dir)
    }

    /// Where the runtime keeps its own browser and the pictures it
    /// hands a viewer on this computer.
    #[must_use]
    pub fn browser_dir(&self) -> &std::path::Path {
        &self.browser_dir
    }

    /// Where a download stands.
    #[must_use]
    pub fn install_state(&self) -> InstallState {
        self.installing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Start downloading Chrome for Testing into the runtime's folder,
    /// in the background (the owner's own action: `peko browser
    /// install`). Returns `false` when one is already running.
    pub fn start_install(self: &Arc<Self>) -> bool {
        {
            let mut state = self.installing.lock().unwrap_or_else(|e| e.into_inner());
            if state.running {
                return false;
            }
            *state = InstallState {
                running: true,
                ..InstallState::default()
            };
        }
        let desk = Arc::clone(self);
        tokio::spawn(async move {
            let progress = Arc::clone(&desk);
            let result = install::download(&desk.browser_dir, move |done, total| {
                let mut state = progress
                    .installing
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                state.done_bytes = done;
                state.total_bytes = total;
            })
            .await;
            let mut state = desk.installing.lock().unwrap_or_else(|e| e.into_inner());
            state.running = false;
            state.error = result.err().map(|e| format!("{e:#}"));
        });
        true
    }

    /// Record who took or released control of a peko's browser.
    pub async fn audit_control(&self, peko: &PekoBrowser, viewer: &str, change: &str) {
        let Some(audit) = self.audit.as_ref() else {
            return;
        };
        let _ = audit
            .audit_security(
                "browser.owner_control",
                Some(&peko.who.id),
                json!({ "viewer": viewer, "change": change }),
            )
            .await;
    }

    /// The peko's place at a browser (not started by this).
    pub async fn peko(&self, principal: &Principal) -> Arc<PekoBrowser> {
        let name = principal.name().await;
        let owner = principal.config.read().await.owner.clone();
        // `<local>/sessions` is the sessions dir; the profile sits
        // beside it and is in no snapshot.
        let sessions = principal.memory.sessions_dir();
        let local = sessions.parent().map_or(sessions.clone(), PathBuf::from);
        let profile = local.join("browser").join("profile");
        // A peko that already has a browser of its own keeps it, and the
        // sign-ins in it, until its owner says otherwise.
        let uses = if self.is_the_persons(&owner) {
            self.settings.uses(&principal.id.0).unwrap_or({
                if profile.exists() {
                    Uses::Own
                } else {
                    Uses::Shared
                }
            })
        } else {
            Uses::Own
        };
        let (peko, moved_from) = {
            let mut pekos = lock(&self.pekos);
            let known = pekos.get(&principal.id.0);
            let same_name = known.filter(|peko| peko.who.name == name).cloned();
            let peko = same_name.unwrap_or_else(|| {
                let own = known.map_or_else(
                    || Seat::new(profile.clone(), false),
                    |peko| Arc::clone(&peko.own),
                );
                let seat = known.map_or_else(|| Arc::clone(&own), |peko| peko.seat());
                let state = known.map(|peko| std::mem::take(&mut *peko.state()));
                Arc::new(PekoBrowser {
                    who: Who {
                        id: principal.id.0.clone(),
                        name,
                    },
                    own,
                    seat: RwLock::new(seat),
                    state: Mutex::new(state.unwrap_or_default()),
                })
            });
            pekos.insert(principal.id.0.clone(), Arc::clone(&peko));
            let wanted = match uses {
                Uses::Shared => &self.shared,
                Uses::Own => &peko.own,
            };
            let mut seat = peko.seat.write().unwrap_or_else(|e| e.into_inner());
            let moved = (!Arc::ptr_eq(&seat, wanted))
                .then(|| std::mem::replace(&mut *seat, Arc::clone(wanted)));
            drop(seat);
            (peko, moved)
        };
        if let Some(seat) = moved_from {
            self.leave(&peko, &seat).await;
        }
        peko
    }

    /// Whether `owner` is the person this computer's folder belongs to:
    /// the shared browser holds their sign-ins, and no one else's peko
    /// works in it.
    fn is_the_persons(&self, owner: &peko_subject::ActorRef) -> bool {
        let port = self
            .manager
            .upgrade()
            .and_then(|manager| manager.channel_port());
        let me = peko_subject::ActorRef::User("local".into());
        crate::security::shared_actor_keys(port).same_actor(owner, &me)
    }

    /// Whether a peko shares its owner's browser, set by that owner. Its
    /// tabs close where it was.
    pub async fn share(&self, principal: &Principal, shared: bool) -> Result<()> {
        let owner = principal.config.read().await.owner.clone();
        anyhow::ensure!(
            !shared || self.is_the_persons(&owner),
            "this peko belongs to someone else, so it cannot use your browser"
        );
        let uses = if shared { Uses::Shared } else { Uses::Own };
        self.settings.set_uses(&principal.id.0, uses)?;
        self.peko(principal).await;
        Ok(())
    }

    /// The browser the peko works in, started if it is not running.
    pub async fn start(&self, peko: &PekoBrowser) -> Result<Arc<Browser>> {
        let browser = self.start_seat(&peko.seat()).await?;
        peko.touch();
        Ok(browser)
    }

    /// ADR-142: the peko's folder moved (it was renamed): close what it
    /// has open and forget its profile path; the next use opens the
    /// profile in the new folder.
    pub async fn forget(&self, principal_id: &str) {
        let peko = lock(&self.pekos).remove(principal_id);
        if let Some(peko) = peko {
            self.stop(&peko).await;
        }
    }

    /// Close what the peko has open: its own browser, or its tabs in the
    /// shared one. Returns whether there was anything.
    pub async fn stop(&self, peko: &PekoBrowser) -> bool {
        let stopped = self.leave(peko, &peko.seat()).await;
        let released = peko.state().controller.take().is_some();
        if released {
            self.owner_done(peko, "The browser was stopped.").await;
        }
        stopped
    }

    /// Close what the peko has open at `seat`.
    async fn leave(&self, peko: &PekoBrowser, seat: &Seat) -> bool {
        if !seat.shared {
            return seat.quit().await;
        }
        let mut closed = false;
        let mut running = seat.running().await;
        if let Some(browser) = &running {
            if !browser.alive().await {
                // The person quit it, or it crashed: its pages open again
                // from where the seat keeps them.
                seat.put_away().await;
                running = None;
            }
        }
        let Some(browser) = running else {
            return seat.forget_pages_of(&peko.who.id);
        };
        for tab in browser.tabs().await.unwrap_or_default() {
            let its_own = tab.opened_by.is_some_and(|who| who.id == peko.who.id);
            closed |= its_own && browser.close(&tab.tab).await.is_ok();
        }
        closed
    }

    // ─── The peko asks for its owner's hand (D3) ───────────────────

    /// File a hand-off and tell the owner. Returns `false` when one was
    /// already waiting (it is replaced).
    pub async fn ask_owner(
        &self,
        principal: &Principal,
        peko: &PekoBrowser,
        handoff: Handoff,
    ) -> bool {
        let site = settings::site_of(&handoff.url).unwrap_or_else(|| handoff.url.clone());
        let why = handoff.why.clone();
        let fresh = peko.state().handoff.replace(handoff).is_none();
        let Some(messenger) = crate::principal::messenger::global_messenger() else {
            return fresh;
        };
        let name = principal.name().await;
        let note = format!(
            "{BROWSER_NOTICE_PREFIX}: {name} is on {site} and needs your hand. Why: {why}\n\n\
             Press Show page in Peko Chat, or open {name}'s browser on your phone and take \
             control. Hand it back when you are done."
        );
        let owner = principal.config.read().await.owner.clone();
        let delivered = messenger
            .deliver_note(
                &principal.id.0,
                &owner,
                &note,
                None,
                peko_session::events::MessageSource::Agent,
                Some("browser"),
            )
            .await;
        if !matches!(delivered, Ok(true)) {
            tracing::warn!(peko = %name, "browser hand-off stored; no owner conversation to announce it in");
        }
        fresh
    }

    /// The owner let go: wake the session that asked, if one did.
    async fn owner_done(&self, peko: &PekoBrowser, note: &str) {
        let Some(handoff) = peko.state().handoff.take() else {
            return;
        };
        let Some(session) = handoff.session_id else {
            return;
        };
        let task_id = format!("browser:{}", uuid::Uuid::new_v4().simple());
        let result = json!({
            "status": "owner_done",
            "tab": handoff.tab,
            "note": format!("{note} Read the page again before you go on."),
        });
        let event = peko_session::CompletionEvent {
            task_id: task_id.clone(),
            tool_name: BROWSER_TOOL_NAME.to_string(),
            result: result.clone(),
            status: peko_tools_core::AsyncTaskStatus::Completed {
                result: peko_tools_core::ToolResult::success(result),
            },
            completed_at: Utc::now(),
            parent_session_key: session.clone(),
            from_memory_run: false,
        };
        let inbox = self
            .inbox
            .get_or_create(&peko_session::inbox_key(&peko.who.id, &session))
            .await;
        inbox
            .push(peko_session::InboxItem::Completion(event).into())
            .await;
        crate::async_exec::executor::wake::notify_completion_wake(
            crate::async_exec::executor::wake::CompletionWakeNotice {
                session_key: session,
                task_id,
                tool_name: BROWSER_TOOL_NAME.to_string(),
                principal_id: Some(peko.who.id.clone()),
                via_steering: false,
            },
        );
    }

    // ─── What a viewer does (D4, D5) ───────────────────────────────

    /// The browser as a viewer sees it: whether it runs, the tabs this
    /// peko works in, who holds control, and whether the peko waits for
    /// its owner.
    pub async fn view(&self, peko: &PekoBrowser) -> Value {
        let seat = peko.seat();
        let running = seat.running().await;
        let controller = lock(&peko.state).controller.clone();
        let held = controller.as_ref().and_then(|c| c.tab.clone());
        // A page on a site kept back is shown to nobody but the person
        // holding it.
        let tabs: Vec<Value> = peko
            .tabs()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|tab| {
                self.settings.kept(&tab.url).is_none()
                    || controller.is_some() && held.as_ref().is_none_or(|held| *held == tab.tab)
            })
            .map(|tab| {
                let refused = engine::refuses_sign_in(&tab.url);
                let mut tab = json!(tab);
                if refused {
                    tab["refuses_sign_in"] = json!(true);
                }
                tab
            })
            .collect();
        json!({
            "running": running.is_some() && (!seat.shared || !tabs.is_empty()),
            "available": self.found().is_some(),
            "tabs": tabs,
            "shared": seat.shared,
            // Whether it can be shown in a window on this computer.
            "windows": seat.shared
                && running.map_or_else(launch::has_screen, |browser| browser.has_windows()),
            "signing_in": seat.signing_in(),
            "controller": controller.map(|c| json!({
                "viewer": c.viewer, "since": c.since.to_rfc3339(), "tab": c.tab,
            })),
            "handoff": peko.handoff().map(|h| json!({
                "why": h.why, "tab": h.tab, "url": h.url, "at": h.at.to_rfc3339(),
            })),
        })
    }

    /// What the person decided about the browser they share, and where it
    /// stands (Settings, `peko browser status`).
    pub async fn overview(&self) -> Value {
        let mut pekos = Vec::new();
        if let Some(manager) = self.manager.upgrade() {
            for principal in manager.list_all().await {
                let owner = principal.config.read().await.owner.clone();
                if self.is_the_persons(&owner) {
                    let peko = self.peko(&principal).await;
                    pekos.push((peko.who.name.clone(), peko.seat().shared));
                }
            }
        }
        pekos.sort();
        let pekos: Vec<Value> = pekos
            .into_iter()
            .map(|(name, shared)| json!({"name": name, "shared": shared}))
            .collect();
        json!({
            "pekos": pekos,
            "kept_sites": self.settings.kept_sites(),
            "windows": launch::has_screen(),
            "open": self.shared.running().await.is_some(),
            "signing_in": self.shared.signing_in(),
        })
    }

    /// Keep a site back from pekos, or let them use it again. Returns the
    /// site as it is kept.
    pub fn keep_site(&self, site: &str, keep: bool) -> Result<String> {
        self.settings.keep(site, keep)
    }

    /// Show the person the page a peko has open, in the browser itself.
    pub async fn show_tab(&self, peko: &PekoBrowser, tab: &str) -> Result<()> {
        let browser = self.start(peko).await?;
        self.watched(peko, &browser, tab).await?;
        peko.seat().touch();
        browser.show(Some(tab)).await
    }

    /// A viewer of this peko's browser sees the tabs the peko works in.
    async fn watched(&self, peko: &PekoBrowser, browser: &Browser, tab: &str) -> Result<()> {
        let info = browser.info(tab).await?;
        anyhow::ensure!(
            peko.works_in(&info),
            "{} does not use tab `{tab}`",
            peko.who.name
        );
        Ok(())
    }

    /// `viewer` takes or releases control, of one `tab` or of everything
    /// the peko has open.
    pub async fn control(
        &self,
        peko: &PekoBrowser,
        viewer: &str,
        take: bool,
        tab: Option<&str>,
    ) -> Result<ControlChange> {
        if take {
            // A hand-off is for a page: have the browser up for it.
            let browser = self.start(peko).await?;
            if let Some(tab) = tab {
                self.watched(peko, &browser, tab).await?;
            }
            let mut state = peko.state();
            match state.controller.as_mut() {
                Some(c) if c.viewer == viewer => {
                    c.last_seen = Instant::now();
                    c.tab = tab.map(str::to_string);
                    Ok(ControlChange::Unchanged)
                }
                Some(c) => Err(anyhow!(
                    "another of your devices has control ({})",
                    c.viewer
                )),
                None => {
                    state.controller = Some(Controller {
                        viewer: viewer.to_string(),
                        tab: tab.map(str::to_string),
                        since: Utc::now(),
                        last_seen: Instant::now(),
                    });
                    Ok(ControlChange::Took)
                }
            }
        } else {
            let held = {
                let mut state = peko.state();
                if state
                    .controller
                    .as_ref()
                    .is_some_and(|c| c.viewer == viewer)
                {
                    state.controller = None;
                    true
                } else {
                    false
                }
            };
            if !held {
                return Ok(ControlChange::Unchanged);
            }
            self.forget_frame_file(peko);
            self.owner_done(peko, "Your owner is finished with the browser.")
                .await;
            Ok(ControlChange::Released)
        }
    }

    /// Remove the picture handed to the app on this computer: nothing
    /// of a page stays on disk once nobody is looking at it.
    fn forget_frame_file(&self, peko: &PekoBrowser) {
        let safe: String = peko
            .who
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
        let _ = std::fs::remove_file(self.browser_dir.join("view").join(format!("{safe}.jpg")));
    }

    /// A viewer is still there: keep its control alive.
    fn seen(peko: &PekoBrowser, viewer: &str) {
        let mut state = peko.state();
        state.last_used = Some(Instant::now());
        if let Some(c) = state.controller.as_mut().filter(|c| c.viewer == viewer) {
            c.last_seen = Instant::now();
        }
    }

    /// The newest picture of a tab for `viewer` (see [`Browser::frame`]).
    pub async fn frame(
        &self,
        peko: &PekoBrowser,
        viewer: &str,
        tab: &str,
        size: (u32, u32),
        after: u64,
        wait: Duration,
    ) -> Result<Option<Frame>> {
        Self::seen(peko, viewer);
        let browser = self.start(peko).await?;
        self.watched(peko, &browser, tab).await?;
        browser.frame(tab, size.0, size.1, after, wait).await
    }

    /// Apply what `viewer` did to a tab; only the viewer holding control
    /// may.
    pub async fn input(
        &self,
        peko: &PekoBrowser,
        viewer: &str,
        tab: &str,
        events: &[Value],
    ) -> Result<()> {
        anyhow::ensure!(
            peko.holds(viewer, Some(tab)),
            "take control of the browser first"
        );
        Self::seen(peko, viewer);
        let browser = peko
            .seat()
            .running()
            .await
            .ok_or_else(|| anyhow!("the browser is not running"))?;
        self.watched(peko, &browser, tab).await?;
        browser.input(tab, events).await
    }

    /// Open `url` for a viewer holding control (its address bar).
    pub async fn navigate(
        &self,
        peko: &PekoBrowser,
        viewer: &str,
        tab: Option<&str>,
        url: &str,
    ) -> Result<String> {
        anyhow::ensure!(peko.holds(viewer, tab), "take control of the browser first");
        Self::seen(peko, viewer);
        let browser = self.start(peko).await?;
        if let Some(tab) = tab {
            self.watched(peko, &browser, tab).await?;
        }
        browser.open(url, tab, &peko.who).await
    }

    /// Release control of viewers that went away, end watches nobody
    /// asks about, and stop browsers nobody uses.
    pub async fn tidy(&self) {
        let pekos: Vec<Arc<PekoBrowser>> = lock(&self.pekos).values().cloned().collect();
        for peko in &pekos {
            let gone = self.left_control(peko).await;
            if let Some((viewer, note)) = gone {
                self.forget_frame_file(peko);
                self.audit_control(peko, &viewer, "viewer_gone").await;
                self.owner_done(peko, note).await;
            }
        }
        for seat in self.seats() {
            let Some(browser) = seat.running().await else {
                continue;
            };
            let here: Vec<&Arc<PekoBrowser>> = pekos
                .iter()
                .filter(|peko| Arc::ptr_eq(&peko.seat(), &seat))
                .collect();
            let watched = browser.end_idle_watch(Duration::from_secs(20)).await;
            if !watched {
                for peko in &here {
                    self.forget_frame_file(peko);
                }
            }
            let in_use = here.iter().any(|peko| {
                let waits = peko.handoff().is_some();
                let state = peko.state();
                waits
                    || state.controller.is_some()
                    || state.last_used.is_some_and(|at| at.elapsed() <= IDLE_STOP)
            });
            if !in_use
                && !watched
                && !seat.opened_within(IDLE_STOP)
                && !browser.person_is_here().await
            {
                tracing::info!(shared = seat.shared, "browser idle; stopping it");
                seat.put_away().await;
            }
        }
    }

    /// End the control of a viewer that went away, or of a tab that was
    /// closed. The person at this computer uses the window itself, so
    /// nothing is heard from them while they hold a tab.
    async fn left_control(&self, peko: &PekoBrowser) -> Option<(String, &'static str)> {
        let controller = lock(&peko.state).controller.clone()?;
        let in_window = match (&controller.tab, peko.seat().running().await) {
            (Some(tab), Some(browser)) => {
                if browser.info(tab).await.is_err() {
                    peko.state().controller = None;
                    return Some((controller.viewer, "Your owner closed the page."));
                }
                controller.viewer == LOCAL_VIEWER && browser.has_windows()
            }
            _ => false,
        };
        if in_window || controller.last_seen.elapsed() <= VIEWER_GONE {
            return None;
        }
        peko.state().controller = None;
        Some((
            controller.viewer,
            "Your owner's device went away while it had the browser.",
        ))
    }
}

#[cfg(test)]
mod tests;
