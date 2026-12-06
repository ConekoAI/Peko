//! A peko uses tools on its owner's other computers (ADR-145).
//!
//! One service plays both parts:
//!
//! - **Lending** ([`lender`]): this computer runs the calls a peko on
//!   another of the owner's computers sends it, within what
//!   `lending.toml` lends ([`settings`]), and tells each host what it
//!   lends ([`wire::OfferStatement`]).
//! - **Using** ([`host`]): a peko hosted here lists the computers lending
//!   to it and attaches a run to one (the `Machines` tool); the
//!   dispatcher then sends that run's file, `Bash` and `Computer` calls
//!   there and waits for the answer.
//!
//! What crosses between the two is one signed statement per frame
//! ([`wire`]), sealed like every frame between computers (ADR-110).

pub mod host;
pub mod lender;
pub mod settings;
pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Instant;

use async_trait::async_trait;
use ed25519_dalek::SigningKey;

use crate::tunnel::{TunnelHandle, TunnelMessage};

pub use host::{Attachment, MachineRow, ROUTED_TOOLS};
pub use settings::{Lending, LendingFile, Lent, Withdrawal, LENDABLE};

/// What the service needs from the runtime around it. The daemon
/// implements it; tests fake it.
#[async_trait]
pub trait LendingEnv: Send + Sync {
    /// The computers on this computer's own account's device list, with
    /// their names there; `None` when this computer is not signed in.
    async fn own_computers(&self) -> Option<Vec<(String, Option<String>)>>;
    /// The name of a peko hosted here, by its key.
    async fn hosted_peko(&self, peko: &str) -> Option<String>;
    /// The key (`did:key:…`) of the peko hosted here with local id `id`.
    async fn peko_key(&self, id: &str) -> Option<String>;
    /// Every peko hosted here that has a key: `(key, name)`.
    async fn hosted_pekos(&self) -> Vec<(String, String)>;
    /// Run one call here, through this computer's own dispatcher.
    async fn run_here(
        &self,
        call: peko_engine::tooling::ToolCallSpec,
    ) -> (String, serde_json::Value, bool);
}

/// The service. One per runtime ([`install`], [`service`]).
pub struct LendingService {
    me: String,
    key: Arc<SigningKey>,
    /// This computer's display name, used when the device list has none.
    name: String,
    file: LendingFile,
    /// `<runtime>/lent/`: the record of calls run here (D10).
    log_dir: PathBuf,
    tunnel: Arc<tokio::sync::RwLock<Option<TunnelHandle>>>,
    env: Arc<dyn LendingEnv>,
    host: host::HostState,
    lender: lender::LenderState,
    /// What each of the owner's other computers said it is called and
    /// hosts (from asks and offers).
    known: Map<String, Known>,
}

/// Another of the owner's computers, as it last described itself.
#[derive(Debug, Clone)]
pub(crate) struct Known {
    pub name: String,
    pub hosted: Vec<wire::HostedPeko>,
}

impl LendingService {
    #[must_use]
    pub fn new(
        me: String,
        key: Arc<SigningKey>,
        name: String,
        runtime_dir: &std::path::Path,
        tunnel: Arc<tokio::sync::RwLock<Option<TunnelHandle>>>,
        env: Arc<dyn LendingEnv>,
    ) -> Self {
        Self {
            me,
            key,
            name,
            file: LendingFile::new(runtime_dir.join("lending.toml")),
            log_dir: runtime_dir.join("lent"),
            tunnel,
            env,
            host: host::HostState::default(),
            lender: lender::LenderState::default(),
            known: Mutex::new(HashMap::new()),
        }
    }

    /// This computer's runtime id.
    #[must_use]
    pub fn me(&self) -> &str {
        &self.me
    }

    #[must_use]
    pub fn file(&self) -> &LendingFile {
        &self.file
    }

    async fn send(&self, msg: TunnelMessage) -> Result<(), String> {
        let handle = self.tunnel.read().await.clone();
        match handle {
            Some(handle) => handle.send(msg).map_err(|e| e.to_string()),
            None => Err("this computer is not connected to PekoHub".into()),
        }
    }

    /// Whether `runtime` is another computer on this computer's own
    /// account's device list (ADR-145 D2). Strict: a computer that is not
    /// signed in has none.
    async fn is_own_computer(&self, runtime: &str) -> bool {
        runtime != self.me
            && self
                .env
                .own_computers()
                .await
                .is_some_and(|list| list.iter().any(|(id, _)| id == runtime))
    }

    /// This computer's name as the account's list gives it.
    async fn my_name(&self) -> String {
        self.env
            .own_computers()
            .await
            .and_then(|list| list.into_iter().find(|(id, _)| *id == self.me))
            .and_then(|(_, name)| name)
            .unwrap_or_else(|| self.name.clone())
    }

    /// Another of the owner's computers' name, as the list or it gives it.
    async fn computer_name(&self, runtime: &str) -> String {
        let listed = self
            .env
            .own_computers()
            .await
            .and_then(|list| list.into_iter().find(|(id, _)| id == runtime))
            .and_then(|(_, name)| name);
        listed
            .or_else(|| {
                self.known
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(runtime)
                    .map(|k| k.name.clone())
            })
            .unwrap_or_else(|| runtime.to_string())
    }

    async fn hosted(&self) -> Vec<wire::HostedPeko> {
        self.env
            .hosted_pekos()
            .await
            .into_iter()
            .map(|(peko, name)| wire::HostedPeko { peko, name })
            .collect()
    }

    pub(crate) fn remember(&self, runtime: &str, name: &str, hosted: Vec<wire::HostedPeko>) {
        self.known.lock().unwrap_or_else(|e| e.into_inner()).insert(
            runtime.to_string(),
            Known {
                name: name.to_string(),
                hosted,
            },
        );
    }

    /// The pekos the owner's other computers host, as they last said:
    /// `(key, name, host id, host name)`.
    pub async fn account_pekos(&self) -> Vec<(String, String, String, String)> {
        let own: Vec<(String, Option<String>)> = self.env.own_computers().await.unwrap_or_default();
        let known = self.known.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut out = Vec::new();
        for (id, listed) in own {
            if id == self.me {
                continue;
            }
            let Some(k) = known.get(&id) else { continue };
            let host_name = listed.unwrap_or_else(|| k.name.clone());
            for p in &k.hosted {
                out.push((
                    p.peko.clone(),
                    p.name.clone(),
                    id.clone(),
                    host_name.clone(),
                ));
            }
        }
        out
    }

    /// Ask the account's computers this one has not heard from (one that
    /// joined the device list since, or came online).
    pub(crate) async fn ask_unheard(&self) {
        let Some(own) = self.env.own_computers().await else {
            return;
        };
        let known: Vec<String> = self
            .known
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for (id, _) in own {
            if id != self.me && !known.contains(&id) {
                self.ask_offers(Some(&id)).await;
            }
        }
    }

    /// Find the peko `peko` (a name or a key), on the computer `on` (a
    /// name or id) when given.
    ///
    /// # Errors
    ///
    /// None or more than one matches.
    pub async fn resolve_peko(
        &self,
        peko: &str,
        on: Option<&str>,
    ) -> Result<(String, String, String), String> {
        let mut all = self.account_pekos().await;
        if !all
            .iter()
            .any(|(key, name, ..)| key == peko || name.eq_ignore_ascii_case(peko))
        {
            // Not heard of yet: ask the account's computers, and wait a little.
            self.ask_offers(None).await;
            for _ in 0..10 {
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                all = self.account_pekos().await;
                if all
                    .iter()
                    .any(|(key, name, ..)| key == peko || name.eq_ignore_ascii_case(peko))
                {
                    break;
                }
            }
        }
        let matches: Vec<_> = all
            .iter()
            .filter(|(key, name, host, host_name)| {
                (key == peko || name.eq_ignore_ascii_case(peko))
                    && on.is_none_or(|on| host == on || host_name.eq_ignore_ascii_case(on))
            })
            .collect();
        match matches.as_slice() {
            [(key, name, host, _)] => Ok((key.clone(), name.clone(), host.clone())),
            [] if all.is_empty() => Err(
                "no peko on your other computers is known yet: they tell this one when they \
                 connect to PekoHub; try again in a minute"
                    .into(),
            ),
            [] => Err(format!(
                "no peko called {peko:?} on your other computers; known: {}",
                all.iter()
                    .map(|(_, n, _, h)| format!("{n} (on {h})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            _ => Err(format!(
                "more than one peko is called {peko:?}; say which computer it is on"
            )),
        }
    }

    fn request_id() -> String {
        format!("lend_{}", uuid::Uuid::new_v4().simple())
    }
}

static SERVICE: OnceLock<RwLock<Option<Arc<LendingService>>>> = OnceLock::new();

fn slot() -> &'static RwLock<Option<Arc<LendingService>>> {
    SERVICE.get_or_init(|| RwLock::new(None))
}

/// Install the runtime's service (the daemon, at start).
pub fn install(service: Arc<LendingService>) {
    *slot().write().unwrap_or_else(|e| e.into_inner()) = Some(service);
}

/// The installed service; none in CLI one-shots and most tests.
#[must_use]
pub fn service() -> Option<Arc<LendingService>> {
    slot().read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// A run ended: whatever it was attached to is forgotten.
pub fn run_ended(run_id: &str) {
    if let Some(service) = service() {
        service.host.forget_run(run_id);
    }
}

/// A call run here for a peko elsewhere, as the lending computer's owner
/// sees it (`lending_list`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct RecentCall {
    pub call_id: String,
    pub peko: String,
    pub host: String,
    pub tool: String,
    pub at: chrono::DateTime<chrono::Utc>,
    /// `running`, `waiting`, `ok`, `error`, `refused`, `stopped`,
    /// `withdrawn` (taken back while it waited or ran).
    pub state: String,
}

/// Calls kept for `lending_list`.
const RECENT_KEPT: usize = 20;

fn push_recent(recent: &Mutex<VecDeque<RecentCall>>, call: RecentCall) {
    let mut recent = recent.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = recent.iter_mut().find(|r| r.call_id == call.call_id) {
        *existing = call;
        return;
    }
    recent.push_front(call);
    recent.truncate(RECENT_KEPT);
}

/// When something was last heard, for staleness checks.
#[derive(Debug, Clone, Copy)]
struct Heard(Instant);

type Map<K, V> = Mutex<HashMap<K, V>>;
