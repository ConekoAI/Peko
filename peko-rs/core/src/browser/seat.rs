//! A browser and the pekos that sit at it (ADR-163 D1, D2a).
//!
//! One seat is the person's: a browser with windows, which their pekos
//! share. A peko may have one of its own instead, hidden.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use tokio::sync::Notify;

use super::engine::{Browser, Kept};
use super::launch::{has_screen, Launch, Transport, QUIT_WAIT};
use super::{helper, install, lock, BrowserDesk, PekoBrowser};

/// How long a sign-in waits for what a peko is doing to end.
const LET_FINISH: Duration = Duration::from_secs(30);

/// What a peko is told while its owner signs in.
pub const SIGNING_IN: &str = "your owner is signing in to a site, and the browser is \
     disconnected while they do; nothing was done. Go on with something else, or end your turn \
     and use it later";

/// A person signing in, in a browser with nothing connected.
struct SignIn {
    /// They said they are done.
    done: Arc<Notify>,
}

/// One browser and its profile.
pub struct Seat {
    profile: PathBuf,
    /// The person's own, with windows; else a peko's hidden one.
    pub shared: bool,
    running: tokio::sync::Mutex<Option<Arc<Browser>>>,
    /// Held to read by everything a peko does, and to write to
    /// disconnect the browser.
    busy: Arc<tokio::sync::RwLock<()>>,
    /// Someone waits to disconnect it: a peko stops at its next step.
    wanted: AtomicBool,
    signing_in: Mutex<Option<SignIn>>,
    /// Pages to open again when it next starts.
    kept: Mutex<Option<Kept>>,
    /// When the person last opened it.
    opened: Mutex<Option<Instant>>,
}

impl Seat {
    pub(super) fn new(profile: PathBuf, shared: bool) -> Arc<Self> {
        Arc::new(Self {
            profile,
            shared,
            running: tokio::sync::Mutex::default(),
            busy: Arc::default(),
            wanted: AtomicBool::new(false),
            signing_in: Mutex::default(),
            kept: Mutex::default(),
            opened: Mutex::default(),
        })
    }

    /// The running browser, if any.
    pub async fn running(&self) -> Option<Arc<Browser>> {
        self.running.lock().await.clone()
    }

    /// Whether no browser runs or is starting here.
    #[cfg(target_os = "macos")]
    pub(super) fn is_idle(&self) -> bool {
        lock(&self.signing_in).is_none() && self.running.try_lock().is_ok_and(|slot| slot.is_none())
    }

    /// Whether the person is signing in, with nothing connected.
    pub fn signing_in(&self) -> bool {
        lock(&self.signing_in).is_some()
    }

    /// Refuse a peko while its owner signs in, or is about to.
    pub(super) fn ready(&self) -> Result<()> {
        if self.signing_in() || self.wanted.load(Ordering::Relaxed) {
            bail!(SIGNING_IN);
        }
        Ok(())
    }

    /// Hold the browser connected while a peko does something.
    pub(super) async fn hold(&self) -> Result<tokio::sync::OwnedRwLockReadGuard<()>> {
        self.ready()?;
        let held = Arc::clone(&self.busy).read_owned().await;
        self.ready()?;
        Ok(held)
    }

    pub(super) fn touch(&self) {
        *lock(&self.opened) = Some(Instant::now());
    }

    pub(super) fn opened_within(&self, span: Duration) -> bool {
        lock(&self.opened).is_some_and(|at| at.elapsed() <= span)
    }

    /// Quit the browser, and open pekos' pages again when it next starts.
    /// The person's stay closed.
    pub(super) async fn put_away(&self) {
        let mut slot = self.running.lock().await;
        let Some(browser) = slot.take() else { return };
        // Learn of the pages as they are now.
        let _ = browser.tabs().await;
        let mut kept = browser.kept().await;
        kept.persons.clear();
        *lock(&self.kept) = Some(kept);
        browser.quit().await;
    }

    /// Have `browser` run here, as one started for the seat does.
    #[cfg(test)]
    pub(super) async fn run_for_tests(&self, browser: Arc<Browser>) {
        let kept = lock(&self.kept).take();
        if let Some(kept) = kept {
            browser.take_over(kept).await;
        }
        *self.running.lock().await = Some(browser);
    }

    /// Whether pekos have pages to open again when it next starts.
    pub fn has_kept(&self) -> bool {
        lock(&self.kept).as_ref().is_some_and(Kept::has_pekos)
    }

    /// Open none of the pages of peko `id` again when it next starts.
    /// Returns whether there were any.
    pub(super) fn forget_pages_of(&self, id: &str) -> bool {
        lock(&self.kept)
            .as_mut()
            .is_some_and(|kept| kept.forget_pages_of(id))
    }

    /// Quit the browser for good: no page of it opens again. Returns
    /// whether one was running or had pages to open.
    pub(super) async fn quit(&self) -> bool {
        let mut slot = self.running.lock().await;
        let had_pages = self.has_kept();
        *lock(&self.kept) = None;
        let stopped = slot.take();
        if let Some(browser) = stopped.as_ref() {
            browser.quit().await;
        }
        stopped.is_some() || had_pages
    }
}

impl BrowserDesk {
    /// The browser of a seat, started if it is not running.
    pub(super) async fn start_seat(&self, seat: &Seat) -> Result<Arc<Browser>> {
        if seat.signing_in() {
            bail!(SIGNING_IN);
        }
        let mut slot = seat.running.lock().await;
        // Someone may have begun to sign in while this waited.
        if seat.signing_in() {
            bail!(SIGNING_IN);
        }
        if let Some(browser) = slot.as_ref() {
            if browser.alive().await {
                return Ok(Arc::clone(browser));
            }
            // The person quit it, or it crashed: pekos carry on with
            // their pages, and the person's stay closed.
            let mut kept = browser.kept().await;
            kept.persons.clear();
            *lock(&seat.kept) = Some(kept);
            *slot = None;
        }
        let launch = self.launch_for(seat).await?;
        let browser = match Browser::launch(&launch).await {
            Ok(browser) => browser,
            Err(e) if launch.windows => {
                tracing::warn!("the browser did not start with windows, so it runs hidden: {e:#}");
                Browser::launch(&Launch {
                    windows: false,
                    helper: None,
                    ..launch
                })
                .await?
            }
            Err(e) => return Err(e),
        };
        let kept = lock(&seat.kept).take();
        if let Some(kept) = kept {
            browser.take_over(kept).await;
        }
        *slot = Some(Arc::clone(&browser));
        Ok(browser)
    }

    /// What to start for a seat.
    async fn launch_for(&self, seat: &Seat) -> Result<Launch> {
        let found = self.found().ok_or_else(|| {
            anyhow!(
                "this computer has no Chrome, Edge, Brave or Chromium to browse with. Ask your \
                 owner to install one, or to run `peko browser install` so Peko downloads its \
                 own (about 190 MB)."
            )
        })?;
        #[cfg(target_os = "macos")]
        let found = self.own_copy(seat, found).await;
        let windows = seat.shared && has_screen();
        let helper = windows
            .then(|| helper::write(&self.browser_dir))
            .transpose()
            .unwrap_or_else(|e| {
                tracing::warn!("pekos' tabs will not be in named groups: {e:#}");
                None
            });
        Ok(Launch {
            // The Keychain knows an installed browser by its maker's
            // signature. It would ask for the person's password each time
            // a downloaded one is updated (ADR-163 D1).
            keychain: windows && found.source == install::INSTALLED,
            executable: found.executable,
            profile: seat.profile.clone(),
            transport: Transport::from_env(),
            windows,
            helper,
        })
    }

    /// macOS: run an installed browser from a copy, so links the owner
    /// opens in other apps reach their own (see [`super::own_copy`]).
    /// `seat` is the one starting; its browser slot is held by the caller.
    #[cfg(target_os = "macos")]
    async fn own_copy(&self, seat: &Seat, found: install::Found) -> install::Found {
        use super::own_copy;
        if found.source != install::INSTALLED {
            return found;
        }
        let _one_at_a_time = self.copying.lock().await;
        match own_copy::of(&found.executable, &self.browser_dir).await {
            Ok(executable) => {
                let others_idle = self
                    .seats()
                    .iter()
                    .filter(|other| !std::ptr::eq(other.as_ref(), seat))
                    .all(|other| other.is_idle());
                if others_idle {
                    own_copy::sweep(&self.browser_dir, &executable);
                }
                install::Found {
                    executable,
                    ..found
                }
            }
            Err(e) => {
                tracing::warn!("could not copy the installed browser, so it runs from its own place; links opened in other apps may go to it: {e:#}");
                found
            }
        }
    }

    /// Every seat there is.
    pub(super) fn seats(&self) -> Vec<Arc<Seat>> {
        let mut seats = vec![Arc::clone(&self.shared)];
        for peko in lock(&self.pekos).values() {
            seats.push(Arc::clone(&peko.own));
        }
        seats
    }

    /// Let the person sign in with nothing connected to the browser
    /// (ADR-163 D2a): some sites, Google among them, refuse a sign-in in
    /// one a program is connected to. Without `peko` it is the shared
    /// browser, on `address`.
    pub async fn sign_in(
        self: &Arc<Self>,
        peko: Option<&Arc<PekoBrowser>>,
        tab: Option<&str>,
        address: Option<&str>,
    ) -> Result<()> {
        anyhow::ensure!(
            has_screen(),
            "this computer has no screen to sign in on; watch the browser from another of your \
             devices instead"
        );
        let seat = peko.map_or_else(|| Arc::clone(&self.shared), |peko| peko.seat());
        anyhow::ensure!(
            !seat.signing_in(),
            "you are already signing in; press Done there first"
        );
        if let Some(address) = address {
            let web =
                url::Url::parse(address).is_ok_and(|url| matches!(url.scheme(), "http" | "https"));
            anyhow::ensure!(web, "`{address}` is not the address of a site");
        }

        seat.wanted.store(true, Ordering::Relaxed);
        let begun = self
            .disconnect(&seat, tab, address.map(str::to_string))
            .await;
        seat.wanted.store(false, Ordering::Relaxed);
        let (browser, done) = begun?;

        let desk = Arc::clone(self);
        let peko = peko.cloned();
        tokio::spawn(async move {
            browser.ended(&done).await;
            desk.signed_in(&seat, peko.as_deref()).await;
        });
        Ok(())
    }

    /// Quit the browser once no peko is in the middle of something, and
    /// start it again for the person alone.
    async fn disconnect(
        &self,
        seat: &Seat,
        tab: Option<&str>,
        mut address: Option<String>,
    ) -> Result<(super::launch::Unconnected, Arc<Notify>)> {
        let _no_peko = tokio::time::timeout(LET_FINISH, seat.busy.write())
            .await
            .map_err(|_| anyhow!("a peko is in the middle of something; try again in a moment"))?;
        let mut slot = seat.running.lock().await;
        let launch = Launch {
            windows: true,
            ..self.launch_for(seat).await?
        };
        if let Some(browser) = slot.as_ref() {
            if let (Some(tab), None) = (tab, address.as_ref()) {
                let from = browser.sign_in_address(tab).await?;
                browser.move_to(tab, &from).await;
                address = Some(from);
            }
            // Learn of the person's pages as they are now.
            let _ = browser.tabs().await;
            let kept = browser.kept().await;
            browser.quit().await;
            *lock(&seat.kept) = Some(kept);
            *slot = None;
        }
        let address = address
            .filter(|a| a.starts_with("http"))
            .unwrap_or_else(|| "chrome://newtab/".to_string());
        let browser = launch.unconnected(&address).await?;
        let done = Arc::new(Notify::new());
        *lock(&seat.signing_in) = Some(SignIn {
            done: Arc::clone(&done),
        });
        Ok((browser, done))
    }

    /// The person is done, or quit that browser: connect to it again.
    async fn signed_in(&self, seat: &Seat, peko: Option<&PekoBrowser>) {
        *lock(&seat.signing_in) = None;
        if let Err(e) = self.start_seat(seat).await {
            tracing::warn!("the browser did not start after a sign-in: {e:#}");
        }
        seat.touch();
        if let Some(peko) = peko {
            let held = peko.state().controller.take();
            if let Some(controller) = held {
                self.audit_control(peko, &controller.viewer, "released")
                    .await;
            }
            self.owner_done(peko, "Your owner signed in.").await;
        }
    }

    /// The person says they have signed in. Returns whether they were.
    pub async fn sign_in_done(&self, peko: Option<&PekoBrowser>) -> bool {
        let seat = peko.map_or_else(|| Arc::clone(&self.shared), PekoBrowser::seat);
        let done = lock(&seat.signing_in)
            .as_ref()
            .map(|signing_in| Arc::clone(&signing_in.done));
        let Some(done) = done else { return false };
        done.notify_one();
        let until = Instant::now() + QUIT_WAIT + Duration::from_secs(2);
        while seat.signing_in() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        true
    }

    /// Show the person the shared browser.
    pub async fn show(&self) -> Result<()> {
        self.shared.touch();
        self.start_seat(&self.shared).await?.show(None).await
    }
}
