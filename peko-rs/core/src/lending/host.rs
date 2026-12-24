//! The host's side (ADR-145 D4, D5, D7, D9): what the owner's other
//! computers lend the pekos hosted here, which computer each run is
//! attached to, and the calls sent there.

#[cfg(test)]
use std::collections::HashMap;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::oneshot;

use super::wire::{
    self, AskStatement, CallStatement, CancelStatement, OfferStatement, ReceiptStatement,
    ResultStatement,
};
use super::{Heard, LendingService, Map};
use crate::tunnel::TunnelMessage;

/// The tools that follow a run's attachment (D5). Every other tool runs
/// on the host.
pub const ROUTED_TOOLS: &[&str] = &["Read", "Write", "Edit", "Glob", "Grep", "Bash", "Computer"];

/// A lending computer sends its offer this often (`lender::OFFER_EVERY`);
/// one not heard from for this long counts as offline.
pub const OFFER_FRESH: Duration = Duration::from_secs(75);
/// A lending computer sends a receipt naming a call, or a withdrawal it
/// applied, at once; one that does not within this long is taken to be
/// offline (D9).
pub const RECEIPT_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(10)
};
/// How long `use` waits for a computer that has not offered yet.
const ASK_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(5)
};
/// While a call waits, how often the lending computer's offers are
/// checked for staleness.
const WATCH_EVERY: Duration = if cfg!(test) {
    Duration::from_millis(50)
} else {
    Duration::from_secs(5)
};

/// The name a run attached to the host goes by.
pub const HERE: &str = "here";

/// Which computer a run uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// The lending computer's runtime id.
    pub runtime: String,
    /// Its name, as shown.
    pub name: String,
}

#[derive(Debug, Clone)]
struct HeardOffer {
    statement: OfferStatement,
    at: Heard,
}

/// One row of `Machines list`.
#[derive(Debug, Clone, Serialize)]
pub struct MachineRow {
    pub machine: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// `here`, `online`, `offline`, `lends nothing to you`, or
    /// `not heard from` (offline, or too old to lend).
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_seen_secs_ago: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ask: Vec<String>,
    /// The run uses this computer now.
    pub current: bool,
}

/// Why `use` or a call failed (D9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: &'static str,
    pub message: String,
}

impl Refusal {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            reason,
            message: message.into(),
        }
    }
}

#[derive(Default)]
pub(crate) struct HostState {
    offers: Map<String, HeardOffer>,
    attached: Map<String, Attachment>,
    /// The session each attached run is in, for the tail's note.
    run_sessions: Map<String, String>,
    sessions: Map<String, String>,
    /// Runs that used another computer at some point.
    used_elsewhere: std::sync::Mutex<HashSet<String>>,
    waiting: Map<String, oneshot::Sender<ResultStatement>>,
    asked: Map<String, Vec<oneshot::Sender<()>>>,
    /// Receipts waited for, by `(computer, of, id)`.
    receipts: Map<(String, String, String), oneshot::Sender<ReceiptStatement>>,
}

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl HostState {
    pub(crate) fn forget_run(&self, run: &str) {
        lock(&self.attached).remove(run);
        lock(&self.used_elsewhere).remove(run);
        if let Some(session) = lock(&self.run_sessions).remove(run) {
            lock(&self.sessions).remove(&session);
        }
    }
}

fn fresh(at: Heard) -> bool {
    at.0.elapsed() < OFFER_FRESH
}

fn same_name(a: &str, b: &str) -> bool {
    // macOS writes a curly apostrophe in a computer's name.
    let plain = |s: &str| s.trim().replace('\u{2019}', "'").to_lowercase();
    plain(a) == plain(b)
}

impl LendingService {
    // ---- offers ---------------------------------------------------------

    /// A lending computer's offer arrived.
    pub async fn on_offer(&self, source: &str, statement: &str) {
        if !self.is_own_computer(source).await {
            tracing::info!(
                source,
                "lending offer from a computer not on this account's list; dropped"
            );
            return;
        }
        let offer: OfferStatement = match wire::verify(statement, source, &self.me) {
            Ok(offer) => offer,
            Err(e) => {
                tracing::warn!(source, "lending offer failed verification: {e}");
                return;
            }
        };
        self.remember(source, &offer.name, offer.hosted.clone());
        lock(&self.host.offers).insert(
            source.to_string(),
            HeardOffer {
                statement: offer,
                at: Heard(Instant::now()),
            },
        );
        for waiter in lock(&self.host.asked).remove(source).unwrap_or_default() {
            let _ = waiter.send(());
        }
    }

    /// Ask the account's other computers what they lend (at start, and
    /// for `use` of one not heard from).
    pub async fn ask_offers(&self, only: Option<&str>) {
        let Some(computers) = self.env.own_computers().await else {
            return;
        };
        let name = self.my_name().await;
        let hosted = self.hosted().await;
        for (id, _) in computers {
            if id == self.me || only.is_some_and(|o| o != id) {
                continue;
            }
            let statement = wire::sign(
                &self.key,
                &AskStatement {
                    v: wire::ASK_VERSION.into(),
                    runtime_id: self.me.clone(),
                    recipient: id.clone(),
                    name: name.clone(),
                    hosted: hosted.clone(),
                    iat: chrono::Utc::now().timestamp(),
                },
            );
            let _ = self
                .send(TunnelMessage::TunnelLendingAsk {
                    request_id: Self::request_id(),
                    source_runtime_id: self.me.clone(),
                    recipient_runtime_id: id,
                    statement,
                })
                .await;
        }
    }

    fn offer_for(&self, runtime: &str) -> Option<HeardOffer> {
        lock(&self.host.offers).get(runtime).cloned()
    }

    // ---- Machines -------------------------------------------------------

    /// The key of the peko hosted here with local id `id`.
    pub async fn peko_key(&self, id: &str) -> Option<String> {
        self.env.peko_key(id).await
    }

    /// What `Machines list` answers for the peko `peko` (its key), as the
    /// run `run` sees it.
    pub async fn list(&self, peko: &str, run: &str) -> Vec<MachineRow> {
        let current = lock(&self.host.attached).get(run).cloned();
        let mut rows = vec![MachineRow {
            machine: HERE.into(),
            id: self.me.clone(),
            system: Some(wire::system_name().into()),
            status: HERE.into(),
            last_seen_secs_ago: None,
            tools: ROUTED_TOOLS.iter().map(|t| (*t).to_string()).collect(),
            roots: Vec::new(),
            ask: Vec::new(),
            current: current.is_none(),
        }];
        let computers = self.env.own_computers().await.unwrap_or_default();
        for (id, listed_name) in computers {
            if id == self.me {
                continue;
            }
            let offer = self.offer_for(&id);
            let name = listed_name
                .or_else(|| offer.as_ref().map(|o| o.statement.name.clone()))
                .unwrap_or_else(|| id.clone());
            let mine = offer
                .as_ref()
                .and_then(|o| o.statement.pekos.iter().find(|p| p.peko == peko).cloned());
            let (status, last_seen) = match &offer {
                None => ("not heard from".to_string(), None),
                // Its last word: a computer that lends nothing here sends
                // no heartbeat, so that word stands.
                Some(_) if mine.is_none() => ("lends nothing to you".to_string(), None),
                Some(o) if !fresh(o.at) => {
                    ("offline".to_string(), Some(o.at.0.elapsed().as_secs()))
                }
                Some(_) => ("online".to_string(), None),
            };
            rows.push(MachineRow {
                machine: name,
                id: id.clone(),
                system: offer.as_ref().map(|o| o.statement.system.clone()),
                status,
                last_seen_secs_ago: last_seen,
                tools: mine.as_ref().map(|m| m.tools.clone()).unwrap_or_default(),
                roots: mine.as_ref().map(|m| m.roots.clone()).unwrap_or_default(),
                ask: mine.map(|m| m.ask).unwrap_or_default(),
                current: current.as_ref().is_some_and(|c| c.runtime == id),
            });
        }
        rows
    }

    /// Attach run `run` (in `session`) of peko `peko` to `machine`;
    /// [`HERE`] goes back to the host.
    ///
    /// # Errors
    ///
    /// D9's reasons: the computer is unknown, lends nothing to this
    /// peko, or does not answer.
    pub async fn use_machine(
        &self,
        peko: &str,
        run: &str,
        session: &str,
        machine: &str,
    ) -> Result<MachineRow, Refusal> {
        if run.is_empty() {
            return Err(Refusal::new(
                "refused",
                "only a turn can use another computer",
            ));
        }
        if same_name(machine, HERE) || machine == self.me {
            lock(&self.host.attached).remove(run);
            if let Some(session) = lock(&self.host.run_sessions).remove(run) {
                lock(&self.host.sessions).remove(&session);
            }
            let rows = self.list(peko, run).await;
            return Ok(rows.into_iter().next().expect("here is always listed"));
        }
        let computers = self.env.own_computers().await.unwrap_or_default();
        let called = |id: &str, name: Option<&str>| {
            name.is_some_and(|n| same_name(n, machine))
                || self
                    .offer_for(id)
                    .is_some_and(|o| same_name(&o.statement.name, machine))
        };
        let mut found: Vec<&str> = computers
            .iter()
            .map(|(id, _)| id.as_str())
            .filter(|id| *id == machine.trim())
            .collect();
        if found.is_empty() {
            found.extend(
                computers
                    .iter()
                    .filter(|(id, name)| called(id, name.as_deref()))
                    .map(|(id, _)| id.as_str()),
            );
        }
        if found.len() > 1 {
            return Err(Refusal::new(
                "unknown",
                format!(
                    "More than one computer is called {machine:?}: pass its `id` from `list` ({}).",
                    found.join(", ")
                ),
            ));
        }
        let Some(id) = found.first().map(ToString::to_string) else {
            let known: Vec<String> = self
                .list(peko, run)
                .await
                .into_iter()
                .map(|r| r.machine)
                .collect();
            return Err(Refusal::new(
                "unknown",
                format!(
                    "No computer of your owner's is called {machine:?}. Known: {}.",
                    known.join(", ")
                ),
            ));
        };
        if id == self.me {
            return Box::pin(self.use_machine(peko, run, session, HERE)).await;
        }
        if !self.offer_for(&id).is_some_and(|o| fresh(o.at)) {
            let (tx, rx) = oneshot::channel();
            lock(&self.host.asked)
                .entry(id.clone())
                .or_default()
                .push(tx);
            self.ask_offers(Some(&id)).await;
            let _ = tokio::time::timeout(ASK_WAIT, rx).await;
        }
        let row = self
            .list(peko, run)
            .await
            .into_iter()
            .find(|r| r.id == id)
            .expect("an own computer is listed");
        match row.status.as_str() {
            "online" => {}
            "lends nothing to you" => {
                return Err(Refusal::new(
                    "not_lent",
                    format!(
                        "{} lends nothing to you. Your owner can lend it tools there with \
                         `peko computer lend`.",
                        row.machine
                    ),
                ))
            }
            _ => {
                return Err(Refusal::new(
                    "offline",
                    format!(
                        "{} does not answer: it is offline, or its Peko is too old to lend \
                         tools.",
                        row.machine
                    ),
                ))
            }
        }
        lock(&self.host.attached).insert(
            run.to_string(),
            Attachment {
                runtime: id.clone(),
                name: row.machine.clone(),
            },
        );
        lock(&self.host.used_elsewhere).insert(run.to_string());
        if !session.is_empty() {
            lock(&self.host.run_sessions).insert(run.to_string(), session.to_string());
            lock(&self.host.sessions).insert(session.to_string(), row.machine.clone());
        }
        Ok(MachineRow {
            current: true,
            ..row
        })
    }

    /// Where `tool` called by run `run` goes: `Some` for a routed tool of
    /// a run attached elsewhere.
    #[must_use]
    pub fn route(&self, run: Option<&str>, tool: &str) -> Option<Attachment> {
        let run = run.filter(|r| !r.is_empty())?;
        if !ROUTED_TOOLS.contains(&tool) {
            return None;
        }
        lock(&self.host.attached).get(run).cloned()
    }

    /// Whether run `run` used another computer, so its host results name
    /// where they ran too.
    #[must_use]
    pub fn used_elsewhere(&self, run: Option<&str>) -> bool {
        run.is_some_and(|r| lock(&self.host.used_elsewhere).contains(r))
    }

    /// The tail's note for `session`: the computer its run uses, when not
    /// the host.
    #[must_use]
    pub fn session_note(&self, session: &str) -> Option<String> {
        lock(&self.host.sessions).get(session).cloned()
    }

    // ---- calls ----------------------------------------------------------

    /// Send one call to `to` and wait for its answer. Returns the
    /// dispatcher's `(text, json, success)`.
    ///
    /// # Errors
    ///
    /// The call could not be sent, or the computer went quiet (`lost`).
    #[allow(clippy::too_many_arguments)]
    pub async fn call(
        &self,
        to: &Attachment,
        peko: &str,
        run: &str,
        tool: &str,
        params: serde_json::Value,
        stamp: &peko_tools_core::ActingFor,
        mut abort: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<ResultStatement, Refusal> {
        if !self.offer_for(&to.runtime).is_some_and(|o| fresh(o.at)) {
            return Err(Refusal::new(
                "offline",
                format!("{} is offline; nothing was run.", to.name),
            ));
        }
        let call_id = format!("lc_{}", uuid::Uuid::new_v4().simple());
        let statement = wire::sign(
            &self.key,
            &CallStatement {
                v: wire::CALL_VERSION.into(),
                runtime_id: self.me.clone(),
                recipient: to.runtime.clone(),
                call_id: call_id.clone(),
                peko: peko.to_string(),
                run: run.to_string(),
                tool: tool.to_string(),
                params,
                acting_for: format!("{} ({})", stamp.actor, stamp.trust.as_str()),
                owner: stamp.is_owner(),
                iat: chrono::Utc::now().timestamp(),
            },
        );
        let (tx, mut rx) = oneshot::channel();
        lock(&self.host.waiting).insert(call_id.clone(), tx);
        let mut receipt = Some(self.expect_receipt(&to.runtime, wire::RECEIPT_CALL, &call_id));
        let sent_at = Instant::now();
        let sent = self
            .send(TunnelMessage::TunnelToolCall {
                request_id: call_id.clone(),
                source_runtime_id: self.me.clone(),
                recipient_runtime_id: to.runtime.clone(),
                statement,
            })
            .await;
        if let Err(e) = sent {
            lock(&self.host.waiting).remove(&call_id);
            self.forget_receipt(wire::RECEIPT_CALL, &call_id);
            return Err(Refusal::new(
                "offline",
                format!("{}: {e}; nothing was run.", to.name),
            ));
        }
        let mut watch = tokio::time::interval(WATCH_EVERY);
        watch.tick().await;
        let mut received = false;
        let result = loop {
            tokio::select! {
                answer = &mut rx => {
                    break answer.map_err(|_| Refusal::new("lost", format!("lost touch with {}", to.name)));
                }
                // Only a receipt naming this call says it arrived.
                Ok(_) = async { receipt.as_mut().expect("guarded").await }, if receipt.is_some() => {
                    receipt = None;
                    received = true;
                }
                () = aborted(abort.as_mut()) => {
                    lock(&self.host.waiting).remove(&call_id);
                    self.cancel(to, &call_id).await;
                    break Err(Refusal::new("stopped", format!("stopped; {} was told to stop it", to.name)));
                }
                _ = watch.tick() => {
                    if !received && sent_at.elapsed() >= RECEIPT_WAIT {
                        lock(&self.host.waiting).remove(&call_id);
                        break Err(Refusal::new(
                            "offline",
                            format!(
                                "{} did not answer; it is probably offline. If it comes back \
                                 soon, the call may still run there.",
                                to.name
                            ),
                        ));
                    }
                    // While it runs, the offers every 30 seconds say the
                    // computer is still there.
                    let heard = self.offer_for(&to.runtime).map(|o| o.at.0);
                    if !heard.is_some_and(|at| at.elapsed() < OFFER_FRESH) {
                        lock(&self.host.waiting).remove(&call_id);
                        break Err(Refusal::new(
                            "lost",
                            format!(
                                "lost touch with {} while the call ran; it may have finished \
                                 there. It was not sent again.",
                                to.name
                            ),
                        ));
                    }
                }
            }
        };
        self.forget_receipt(wire::RECEIPT_CALL, &call_id);
        result
    }

    /// Wait for `from`'s receipt for `id`.
    pub(crate) fn expect_receipt(
        &self,
        from: &str,
        of: &str,
        id: &str,
    ) -> oneshot::Receiver<ReceiptStatement> {
        let (tx, rx) = oneshot::channel();
        lock(&self.host.receipts).insert((from.to_string(), of.to_string(), id.to_string()), tx);
        rx
    }

    pub(crate) fn forget_receipt(&self, of: &str, id: &str) {
        lock(&self.host.receipts).retain(|(_, o, i), _| !(o == of && i == id));
    }

    /// A lending computer has a call, or applied a withdrawal. Believed
    /// only from the computer it was sent to.
    pub async fn on_receipt(&self, source: &str, statement: &str) {
        let receipt: ReceiptStatement = match wire::verify(statement, source, &self.me) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(source, "lending receipt failed verification: {e}");
                return;
            }
        };
        if let Some(offer) = lock(&self.host.offers).get_mut(source) {
            offer.at = Heard(Instant::now());
        }
        let key = (source.to_string(), receipt.of.clone(), receipt.id.clone());
        match lock(&self.host.receipts).remove(&key) {
            Some(waiter) => {
                let _ = waiter.send(receipt);
            }
            None => tracing::debug!(id = %receipt.id, "unrequested lending receipt dropped"),
        }
    }

    async fn cancel(&self, to: &Attachment, call_id: &str) {
        let statement = wire::sign(
            &self.key,
            &CancelStatement {
                v: wire::CANCEL_VERSION.into(),
                runtime_id: self.me.clone(),
                recipient: to.runtime.clone(),
                call_id: call_id.to_string(),
                iat: chrono::Utc::now().timestamp(),
            },
        );
        let _ = self
            .send(TunnelMessage::TunnelToolCancel {
                request_id: Self::request_id(),
                source_runtime_id: self.me.clone(),
                recipient_runtime_id: to.runtime.clone(),
                statement,
            })
            .await;
    }

    /// A lending computer answered a call.
    pub async fn on_result(&self, source: &str, statement: &str) {
        let result: ResultStatement = match wire::verify(statement, source, &self.me) {
            Ok(result) => result,
            Err(e) => {
                tracing::warn!(source, "lent call result failed verification: {e}");
                return;
            }
        };
        // Any answer shows the computer is there.
        if let Some(offer) = lock(&self.host.offers).get_mut(source) {
            offer.at = Heard(Instant::now());
        }
        let waiter = lock(&self.host.waiting).remove(&result.call_id);
        match waiter {
            Some(waiter) => {
                let _ = waiter.send(result);
            }
            None => tracing::debug!(call_id = %result.call_id, "unrequested lent result dropped"),
        }
    }

    /// The offers heard, for `lending_list` on the host: which computers
    /// lend what to the pekos hosted here.
    pub async fn lent_to_mine(&self) -> Vec<serde_json::Value> {
        let offers: Vec<(String, HeardOffer)> = lock(&self.host.offers)
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut rows = Vec::new();
        for (id, offer) in offers {
            for to in &offer.statement.pekos {
                let Some(peko) = self.env.hosted_peko(&to.peko).await else {
                    continue;
                };
                rows.push(serde_json::json!({
                    "computer": offer.statement.name,
                    "computer_id": id,
                    "system": offer.statement.system,
                    "online": fresh(offer.at),
                    "peko": peko,
                    "peko_key": to.peko,
                    "tools": to.tools,
                    "roots": to.roots,
                    "ask": to.ask,
                }));
            }
        }
        rows
    }

    #[cfg(test)]
    pub(crate) fn forget_run_for_test(&self, run: &str) {
        self.host.forget_run(run);
    }

    /// Hosts may ask what they are offered; the host keeps nothing else.
    #[cfg(test)]
    pub(crate) fn offers_heard(&self) -> HashMap<String, OfferStatement> {
        lock(&self.host.offers)
            .iter()
            .map(|(k, v)| (k.clone(), v.statement.clone()))
            .collect()
    }
}

async fn aborted(abort: Option<&mut tokio::sync::watch::Receiver<bool>>) {
    match abort {
        Some(rx) => {
            if *rx.borrow() {
                return;
            }
            while rx.changed().await.is_ok() {
                if *rx.borrow() {
                    return;
                }
            }
            std::future::pending::<()>().await;
        }
        None => std::future::pending::<()>().await,
    }
}

/// The call the dispatcher runs in place of a routed tool: it sends the
/// call to the computer the run uses and returns its answer (D5, D7).
pub struct LentCall {
    pub service: std::sync::Arc<LendingService>,
    pub to: Attachment,
    pub peko: String,
    pub run: String,
    pub tool: &'static str,
    pub stamp: peko_tools_core::ActingFor,
}

#[async_trait::async_trait]
impl peko_tools_core::Tool for LentCall {
    fn name(&self) -> &'static str {
        self.tool
    }

    fn description(&self) -> String {
        format!("`{}` on {}", self.tool, self.to.name)
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(anyhow::anyhow!("a lent call needs a ToolContext"))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &peko_tools_core::ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        let answer = self
            .service
            .call(
                &self.to,
                &self.peko,
                &self.run,
                self.tool,
                params,
                &self.stamp,
                Some(ctx.abort_signal()),
            )
            .await
            .map_err(|r| anyhow::anyhow!("[{}] {}", r.reason, r.message))?;
        if let Some(reason) = &answer.refused {
            let text = answer.text.strip_prefix("Error: ").unwrap_or(&answer.text);
            anyhow::bail!("[{reason}] {text}");
        }
        if !answer.success && answer.json.is_string() {
            let text = answer.text.strip_prefix("Error: ").unwrap_or(&answer.text);
            anyhow::bail!("{text}");
        }
        Ok(answer.json)
    }
}

/// The note a result of `tool` starts with in run `run`: `Some` once the
/// run has used another computer (`[on <name>]`, or `[on here]`).
#[must_use]
pub fn result_note(run: Option<&str>, tool: &str, routed: Option<&Attachment>) -> Option<String> {
    if !ROUTED_TOOLS.contains(&tool) {
        return None;
    }
    if let Some(to) = routed {
        return Some(format!("[on {}]", to.name));
    }
    let service = super::service()?;
    service.used_elsewhere(run).then(|| format!("[on {HERE}]"))
}

/// The tail's one line while a turn uses another computer (D5); nothing
/// at home.
pub struct MachineNotePromptHandler;

#[async_trait::async_trait]
impl crate::tools::prompt_sections::PromptSectionProvider for MachineNotePromptHandler {
    fn section(&self) -> &'static str {
        "session_context"
    }

    fn priority(&self) -> i32 {
        // Above the session's own position (110).
        120
    }

    async fn render(
        &self,
        input: &crate::tools::prompt_sections::PromptSectionInput,
    ) -> Option<String> {
        let name = super::service()?.session_note(&input.session_id)?;
        Some(format!(
            "This turn uses {name}: Read, Write, Edit, Glob, Grep, Bash and Computer run there \
             (`Machines use here` comes back)."
        ))
    }
}
