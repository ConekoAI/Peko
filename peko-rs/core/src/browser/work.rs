//! A peko at work in a browser: every action goes through here, and is
//! checked before it is done and before what a page holds is handed back
//! (ADR-163 D4, D5).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Result};
use serde_json::{json, Value};

use super::engine::{Browser, Snapshot, TabInfo};
use super::{lock, BrowserDesk, PekoBrowser};

/// One call of the tool. The browser stays connected while it lives.
pub struct Work {
    desk: Arc<BrowserDesk>,
    peko: Arc<PekoBrowser>,
    browser: Arc<Browser>,
    _held: tokio::sync::OwnedRwLockReadGuard<()>,
}

impl BrowserDesk {
    /// Have the peko's browser ready for it to work in.
    pub async fn work(self: &Arc<Self>, peko: &Arc<PekoBrowser>) -> Result<Work> {
        self.not_held(peko, None)?;
        let held = peko.seat().hold().await?;
        Ok(Work {
            desk: Arc::clone(self),
            peko: Arc::clone(peko),
            browser: self.start(peko).await?,
            _held: held,
        })
    }

    /// Refuse a peko what its owner has control of (ADR-119 D4): one tab,
    /// for every peko, or all the tabs of one of them.
    pub(super) fn not_held(&self, peko: &PekoBrowser, tab: Option<&TabInfo>) -> Result<()> {
        let seat = peko.seat();
        let pekos: Vec<Arc<PekoBrowser>> = lock(&self.pekos).values().cloned().collect();
        let at_this_seat = |other: &&Arc<PekoBrowser>| Arc::ptr_eq(&other.seat(), &seat);
        let others = pekos.iter().filter(at_this_seat).map(AsRef::as_ref);
        for holder in others.chain([peko]) {
            let state = holder.state();
            let Some(controller) = state.controller.as_ref() else {
                continue;
            };
            let its_owner = |tab: &TabInfo| {
                let who = tab.opened_by.as_ref().or(tab.used_by.as_ref());
                who.is_some_and(|who| who.id == holder.who.id)
            };
            let held = match (&controller.tab, tab) {
                (Some(held), Some(tab)) => *held == tab.tab,
                (Some(_), None) => false,
                (None, tab) => holder.who.id == peko.who.id || tab.is_some_and(its_owner),
            };
            if held {
                bail!(
                    "your owner is using {} (since {}); nothing was done. End your turn: you \
                     are told when they are finished.",
                    if controller.tab.is_some() {
                        "this tab"
                    } else {
                        "the browser"
                    },
                    controller.since.format("%H:%M UTC")
                );
            }
        }
        Ok(())
    }

    /// Refuse a peko a page it may not use: one that is not a web page,
    /// or on a site its owner keeps to themselves.
    pub(super) fn open_to_pekos(&self, address: &str) -> Result<()> {
        let empty = address.is_empty() || address.starts_with("about:blank");
        let web = ["http://", "https://", "blob:http"]
            .iter()
            .any(|scheme| address.starts_with(scheme));
        anyhow::ensure!(
            empty || web,
            "that is a page of the browser itself or a file, not a web page; nothing was done"
        );
        if let Some(site) = self.settings.kept(address) {
            bail!(
                "your owner keeps {site} to themselves, so you cannot open, read or use it here. \
                 Tell them if you need it. They can allow it at any time, so when they ask you \
                 to use {site} later, try it"
            );
        }
        Ok(())
    }
}

impl Work {
    /// Whether the peko may use tab `id` now, noting that it does.
    pub async fn may_use(&self, id: &str) -> Result<()> {
        self.peko.seat().ready()?;
        let tab = self.browser.info(id).await?;
        self.desk.not_held(&self.peko, Some(&tab))?;
        self.desk.open_to_pekos(&tab.url)?;
        self.browser.claim(id, &self.peko.who).await
    }

    pub async fn open(&self, url: &str, tab: Option<&str>) -> Result<String> {
        self.desk.open_to_pekos(url)?;
        if let Some(tab) = tab {
            self.may_use(tab).await?;
        }
        let tab = self.browser.open(url, tab, &self.peko.who).await?;
        self.browser.claim(&tab, &self.peko.who).await?;
        Ok(tab)
    }

    pub async fn read(&self, id: &str, offset: usize, max_chars: usize) -> Result<Snapshot> {
        self.may_use(id).await?;
        let page = self.browser.read(id, offset, max_chars).await?;
        // Where the text itself was read, whatever happened since.
        self.desk.open_to_pekos(&page.url)?;
        Ok(page)
    }

    pub async fn click(&self, id: &str, reference: u64) -> Result<()> {
        self.may_use(id).await?;
        self.browser.click(id, reference).await
    }

    pub async fn type_text(
        &self,
        id: &str,
        reference: u64,
        text: &str,
        submit: bool,
    ) -> Result<()> {
        self.may_use(id).await?;
        self.browser.type_text(id, reference, text, submit).await
    }

    pub async fn press(&self, id: &str, key: &str) -> Result<()> {
        self.may_use(id).await?;
        self.browser.press(id, key).await
    }

    pub async fn wait_for_text(&self, id: &str, text: &str, within: Duration) -> Result<()> {
        self.may_use(id).await?;
        let shown = self.browser.wait_for_text(id, text, within).await;
        self.may_use(id).await?;
        shown
    }

    /// A picture of the page. The page may have moved on as it was taken.
    pub async fn screenshot(&self, id: &str) -> Result<Vec<u8>> {
        self.may_use(id).await?;
        let picture = self.browser.screenshot(id).await?;
        self.may_use(id).await?;
        Ok(picture)
    }

    /// Where the tab is.
    pub async fn place(&self, id: &str) -> Result<Value> {
        self.may_use(id).await?;
        let place = self.browser.after(id).await;
        self.desk
            .open_to_pekos(place["url"].as_str().unwrap_or_default())?;
        Ok(place)
    }

    /// The tabs this peko may use, and how many others are open.
    pub async fn tabs(&self) -> Result<(Vec<Value>, usize)> {
        self.peko.seat().ready()?;
        let all = self.browser.tabs().await?;
        let open = all.len();
        let mut may_use = Vec::new();
        for tab in all {
            if self.desk.not_held(&self.peko, Some(&tab)).is_err()
                || self.desk.open_to_pekos(&tab.url).is_err()
            {
                continue;
            }
            let mut listed = json!({"tab": tab.tab, "url": tab.url, "title": tab.title});
            if self.peko.seat().shared {
                listed["opened_by"] = match tab.opened_by {
                    Some(who) => json!(who.name),
                    None => json!("your owner"),
                };
            }
            may_use.push(listed);
        }
        let others = open - may_use.len();
        Ok((may_use, others))
    }

    pub async fn close(&self, id: &str) -> Result<()> {
        self.may_use(id).await?;
        self.browser.close(id).await
    }

    /// What the page did besides change, for the peko to know: what a
    /// dialog said, downloads that were refused, and the tabs a click
    /// opened (opened now, out of its owner's sight).
    pub async fn note_happened(&self, id: &str, result: &mut Value) {
        if let Some(dialog) = self.browser.take_dialog(id) {
            result["dialog"] = json!(dialog);
        }
        let refused = self.browser.take_refused(id);
        if !refused.is_empty() {
            result["refused_downloads"] = json!(refused);
        }
        let mut opened = Vec::new();
        for url in self.browser.take_opened(id) {
            opened.push(match self.open(&url, None).await {
                Ok(tab) => json!({"tab": tab, "url": url}),
                Err(e) => json!({"url": url, "not_opened": e.to_string()}),
            });
        }
        if !opened.is_empty() {
            result["opened"] = json!(opened);
        }
    }
}
