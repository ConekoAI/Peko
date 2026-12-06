//! The lending computer's side (ADR-145 D3, D4, D7, D8, D10): offers to
//! each host, calls run within what is lent, `ask` calls held for the
//! person here, and the record of what was run.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::{oneshot, watch};

use super::settings::{Lending, Lent, Withdrawal};
use super::wire::{
    self, AskStatement, CallStatement, CancelStatement, OfferStatement, OfferedTo, ResultStatement,
    WithdrawStatement,
};
use super::{push_recent, LendingService, Map, RecentCall};
use crate::tunnel::TunnelMessage;

/// Offers go to every host lent to this often, so each keeps knowing the
/// computer is there (`host::OFFER_FRESH`).
pub const OFFER_EVERY: Duration = Duration::from_secs(30);
/// A call's answer is kept this long for a repeat of it (D7 "run once").
const ANSWER_KEPT: Duration = Duration::from_mins(10);
/// How long an `ask` call waits for the person here.
const ASK_WAIT: Duration = Duration::from_mins(10);
/// The largest answer sent back (D7).
pub const MAX_RESULT_BYTES: usize = 4 * 1024 * 1024;

enum Answer {
    Running,
    Done(String, Instant),
}

/// A call waiting for the person here (`ask`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct WaitingCall {
    pub call_id: String,
    pub peko: String,
    pub host: String,
    pub tool: String,
    pub params: Value,
    pub since: chrono::DateTime<chrono::Utc>,
}

#[derive(Default)]
pub(crate) struct LenderState {
    answered: Map<String, Answer>,
    running: Map<String, watch::Sender<bool>>,
    waiting: Map<String, (WaitingCall, oneshot::Sender<bool>)>,
    pub(super) recent: std::sync::Mutex<VecDeque<RecentCall>>,
    /// Hosts sent a non-empty offer, so a host lent nothing any more is
    /// told so once.
    offered: std::sync::Mutex<HashSet<String>>,
}

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The folders no lent call reaches: this computer's Peko home (D8).
fn peko_homes() -> Vec<PathBuf> {
    [
        crate::common::paths::default_data_dir(),
        crate::common::paths::default_config_dir(),
    ]
    .iter()
    .map(|p| crate::security::floor::resolve(p))
    .collect()
}

fn path_param(tool: &str) -> Option<&'static str> {
    match tool {
        "Read" | "Write" | "Edit" => Some("file_path"),
        "Glob" | "Grep" => Some("path"),
        "Bash" => Some("cwd"),
        _ => None,
    }
}

/// Check `params` of `tool` against what `lent` lends, and make their
/// path absolute inside a root. Returns why not.
pub(crate) fn check_call(lent: &Lent, tool: &str, params: &mut Value) -> Result<(), String> {
    if !lent.tools.iter().any(|t| t == tool) {
        return Err(format!("this computer does not lend `{tool}` to you"));
    }
    let Some(obj) = params.as_object_mut() else {
        return Err("the call's parameters are not an object".into());
    };
    if tool == "Bash" {
        if obj.get("run_in_background").and_then(Value::as_bool) == Some(true) {
            return Err("`Bash` in the background does not run on another computer".into());
        }
        if obj
            .get("secrets")
            .and_then(Value::as_array)
            .is_some_and(|s| !s.is_empty())
        {
            return Err("secrets stay on your own computer; `Bash` `secrets` is not lent".into());
        }
    }
    if tool == "Glob" {
        let pattern = obj.get("pattern").and_then(Value::as_str).unwrap_or("");
        if Path::new(pattern).is_absolute() || pattern.split(['/', '\\']).any(|p| p == "..") {
            return Err("give the folder as `path` and a pattern inside it".into());
        }
    }
    let Some(key) = path_param(tool) else {
        return Ok(());
    };
    let first = lent
        .roots
        .first()
        .ok_or_else(|| format!("no folder is lent for `{tool}`"))?;
    let raw = obj.get(key).and_then(Value::as_str).unwrap_or("");
    let expanded = if raw.is_empty() {
        PathBuf::from(first)
    } else {
        let p = crate::tools::builtin::paths::expand_tilde(raw);
        if p.is_absolute() {
            p
        } else {
            Path::new(first).join(p)
        }
    };
    let target = crate::security::floor::resolve(&expanded);
    let roots: Vec<PathBuf> = lent
        .roots
        .iter()
        .map(|r| crate::security::floor::resolve(Path::new(r)))
        .collect();
    if !roots.iter().any(|r| target.starts_with(r)) {
        return Err(format!(
            "{} is outside the folders lent to you ({})",
            target.display(),
            lent.roots.join(", ")
        ));
    }
    let homes = peko_homes();
    if homes.iter().any(|h| target.starts_with(h)) {
        return Err(format!(
            "{} is this computer's own Peko folder, which is never lent",
            target.display()
        ));
    }
    if matches!(tool, "Glob" | "Grep") && homes.iter().any(|h| h.starts_with(&target)) {
        return Err(format!(
            "{} holds this computer's own Peko folder; search a folder inside it",
            target.display()
        ));
    }
    obj.insert(
        key.into(),
        Value::String(target.to_string_lossy().into_owned()),
    );
    Ok(())
}

fn secret_name(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["secret", "token", "password", "api_key", "apikey"]
        .iter()
        .any(|w| key.contains(w))
}

/// Shorten long strings so the record stays small.
fn trimmed(params: &Value) -> Value {
    match params {
        Value::String(s) if s.chars().count() > 200 => {
            Value::String(format!("{}…", s.chars().take(200).collect::<String>()))
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if secret_name(k) {
                        Value::String("[redacted]".into())
                    } else {
                        trimmed(v)
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(trimmed).collect()),
        other => other.clone(),
    }
}

impl LendingService {
    // ---- what is lent ---------------------------------------------------

    /// Lend `lent` to `peko` (the person at this computer, D3), and tell
    /// the hosts.
    ///
    /// # Errors
    ///
    /// See [`super::LendingFile::lend`].
    pub async fn lend(&self, peko: &str, lent: Lent) -> Result<Lending, String> {
        if lent.host == self.me {
            return Err("that peko lives on this computer; it uses its tools here already".into());
        }
        let lending = self.file.lend(peko, lent)?;
        self.send_offers().await;
        Ok(lending)
    }

    /// Take back what `withdrawal` names, and tell the hosts.
    ///
    /// # Errors
    ///
    /// The file cannot be written.
    pub async fn withdraw(&self, withdrawal: &Withdrawal) -> Result<Lending, String> {
        let lending = self.file.withdraw(withdrawal)?;
        // A call waiting for the person or running for a peko no longer
        // lent stops.
        let lent: HashSet<String> = lending.peko.keys().cloned().collect();
        let gone: Vec<String> = lock(&self.lender.waiting)
            .iter()
            .filter(|(_, (w, _))| !lent.contains(&w.peko))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            if let Some((_, decide)) = lock(&self.lender.waiting).remove(&id) {
                let _ = decide.send(false);
            }
        }
        self.send_offers().await;
        Ok(lending)
    }

    /// Ask another of the owner's computers to take something back
    /// (`tunnel_lending_withdraw`).
    ///
    /// # Errors
    ///
    /// It is not one of the owner's computers, or this one is not
    /// connected.
    pub async fn withdraw_on(&self, computer: &str, withdrawal: Withdrawal) -> Result<(), String> {
        if !self.is_own_computer(computer).await {
            return Err(format!("{computer} is not one of your other computers"));
        }
        let statement = wire::sign(
            &self.key,
            &WithdrawStatement {
                v: wire::WITHDRAW_VERSION.into(),
                runtime_id: self.me.clone(),
                recipient: computer.to_string(),
                withdrawal,
                iat: chrono::Utc::now().timestamp(),
            },
        );
        self.send(TunnelMessage::TunnelLendingWithdraw {
            request_id: Self::request_id(),
            source_runtime_id: self.me.clone(),
            recipient_runtime_id: computer.to_string(),
            statement,
        })
        .await
    }

    /// Tell each host what this computer lends its pekos; a host lent
    /// nothing any more is told so once.
    pub async fn send_offers(&self) {
        let lending = self.file.read();
        let mut by_host: BTreeMap<String, Vec<OfferedTo>> = BTreeMap::new();
        for (peko, lent) in &lending.peko {
            by_host
                .entry(lent.host.clone())
                .or_default()
                .push(OfferedTo {
                    peko: peko.clone(),
                    tools: lent.tools.clone(),
                    roots: lent.roots.clone(),
                    ask: lent.ask.clone(),
                });
        }
        let previously: HashSet<String> = lock(&self.lender.offered).clone();
        for host in previously {
            by_host.entry(host).or_default();
        }
        for (host, pekos) in by_host {
            self.send_offer(&host, pekos).await;
        }
    }

    async fn send_offer(&self, host: &str, pekos: Vec<OfferedTo>) {
        if pekos.is_empty() {
            lock(&self.lender.offered).remove(host);
        } else {
            lock(&self.lender.offered).insert(host.to_string());
        }
        let statement = wire::sign(
            &self.key,
            &OfferStatement {
                v: wire::OFFER_VERSION.into(),
                runtime_id: self.me.clone(),
                recipient: host.to_string(),
                name: self.my_name().await,
                system: wire::system_name().into(),
                pekos,
                hosted: self.hosted().await,
                iat: chrono::Utc::now().timestamp(),
            },
        );
        let _ = self
            .send(TunnelMessage::TunnelLendingOffer {
                request_id: Self::request_id(),
                source_runtime_id: self.me.clone(),
                recipient_runtime_id: host.to_string(),
                statement,
            })
            .await;
    }

    /// Send offers now and every [`OFFER_EVERY`], and ask the account's
    /// computers what they lend the pekos here.
    pub fn start(self: &Arc<Self>) {
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(OFFER_EVERY);
            loop {
                tick.tick().await;
                if me.tunnel.read().await.is_some() {
                    me.send_offers().await;
                    me.ask_unheard().await;
                }
            }
        });
    }

    /// The tunnel is (re)connected.
    pub async fn on_connected(&self) {
        self.send_offers().await;
        self.ask_offers(None).await;
    }

    // ---- frames ---------------------------------------------------------

    /// A host asks what this computer lends its pekos.
    pub async fn on_ask(&self, source: &str, statement: &str) {
        if !self.is_own_computer(source).await {
            return;
        }
        let ask = match wire::verify::<AskStatement>(statement, source, &self.me) {
            Ok(ask) => ask,
            Err(e) => {
                tracing::warn!(source, "lending ask failed verification: {e}");
                return;
            }
        };
        self.remember(source, &ask.name, ask.hosted);
        self.ack(source).await;
    }

    /// Another of the owner's computers takes something back.
    pub async fn on_withdraw(&self, source: &str, statement: &str) {
        if !self.is_own_computer(source).await {
            return;
        }
        match wire::verify::<WithdrawStatement>(statement, source, &self.me) {
            Ok(w) => {
                tracing::info!(
                    source,
                    "lending withdrawn from another of the owner's computers"
                );
                if let Err(e) = self.withdraw(&w.withdrawal).await {
                    tracing::warn!("could not withdraw lending: {e}");
                }
            }
            Err(e) => tracing::warn!(source, "lending withdrawal failed verification: {e}"),
        }
    }

    async fn ack(&self, host: &str) {
        let lending = self.file.read();
        let pekos = lending
            .peko
            .iter()
            .filter(|(_, lent)| lent.host == host)
            .map(|(peko, lent)| OfferedTo {
                peko: peko.clone(),
                tools: lent.tools.clone(),
                roots: lent.roots.clone(),
                ask: lent.ask.clone(),
            })
            .collect();
        self.send_offer(host, pekos).await;
    }

    /// A host stops a call.
    pub async fn on_cancel(&self, source: &str, statement: &str) {
        let Ok(cancel) = wire::verify::<CancelStatement>(statement, source, &self.me) else {
            return;
        };
        if let Some(stop) = lock(&self.lender.running).get(&cancel.call_id) {
            let _ = stop.send(true);
        }
        if let Some((_, decide)) = lock(&self.lender.waiting).remove(&cancel.call_id) {
            let _ = decide.send(false);
        }
    }

    /// A host sends a call. Answered once; a repeat gets the same answer.
    pub async fn on_call(self: &Arc<Self>, source: &str, statement: &str) {
        if !self.is_own_computer(source).await {
            tracing::info!(
                source,
                "lent call from a computer not on this account's list; dropped"
            );
            return;
        }
        let call: CallStatement = match wire::verify(statement, source, &self.me) {
            Ok(call) => call,
            Err(e) => {
                tracing::warn!(source, "lent call failed verification: {e}");
                return;
            }
        };
        let repeat = {
            let mut answered = lock(&self.lender.answered);
            answered.retain(|_, a| match a {
                Answer::Running => true,
                Answer::Done(_, at) => at.elapsed() < ANSWER_KEPT,
            });
            match answered.get(&call.call_id) {
                Some(Answer::Running) => return,
                Some(Answer::Done(compact, _)) => Some(compact.clone()),
                None => {
                    answered.insert(call.call_id.clone(), Answer::Running);
                    None
                }
            }
        };
        if let Some(compact) = repeat {
            self.send_result(source, &call.call_id, compact).await;
            return;
        }
        // The acknowledgement: a fresh offer tells the host this computer
        // has the call (D9: a host that hears nothing says offline).
        self.ack(source).await;
        let me = Arc::clone(self);
        let source = source.to_string();
        tokio::spawn(async move {
            let result = me.run_call(&source, call.clone()).await;
            let compact = wire::sign(&me.key, &result);
            lock(&me.lender.answered).insert(
                call.call_id.clone(),
                Answer::Done(compact.clone(), Instant::now()),
            );
            me.send_result(&source, &call.call_id, compact).await;
        });
    }

    async fn send_result(&self, host: &str, call_id: &str, statement: String) {
        let _ = self
            .send(TunnelMessage::TunnelToolResult {
                request_id: call_id.to_string(),
                source_runtime_id: self.me.clone(),
                recipient_runtime_id: host.to_string(),
                statement,
            })
            .await;
    }

    fn result(
        &self,
        call: &CallStatement,
        success: bool,
        text: String,
        json: Value,
        refused: Option<&str>,
    ) -> ResultStatement {
        ResultStatement {
            v: wire::RESULT_VERSION.into(),
            runtime_id: self.me.clone(),
            recipient: call.runtime_id.clone(),
            call_id: call.call_id.clone(),
            success,
            text,
            json,
            refused: refused.map(str::to_string),
            iat: chrono::Utc::now().timestamp(),
        }
    }

    fn refuse(&self, call: &CallStatement, reason: &str, message: String) -> ResultStatement {
        let text = format!("Error: {message}");
        self.result(call, false, text.clone(), Value::String(text), Some(reason))
    }

    fn note(&self, call: &CallStatement, state: &str) {
        push_recent(
            &self.lender.recent,
            RecentCall {
                call_id: call.call_id.clone(),
                peko: call.peko.clone(),
                host: call.runtime_id.clone(),
                tool: call.tool.clone(),
                at: chrono::Utc::now(),
                state: state.into(),
            },
        );
    }

    async fn run_call(&self, source: &str, call: CallStatement) -> ResultStatement {
        let started = Instant::now();
        let lending = self.file.read();
        let lent = lending.peko.get(&call.peko).filter(|l| l.host == source);
        let result = match lent {
            None => self.refuse(
                &call,
                "not_lent",
                "this computer lends nothing to you any more".into(),
            ),
            Some(_) if !call.owner => self.refuse(
                &call,
                "refused",
                "only work done for the owner uses another computer".into(),
            ),
            Some(lent) => {
                let mut params = call.params.clone();
                match check_call(lent, &call.tool, &mut params) {
                    Err(message) => self.refuse(&call, "not_lent", message),
                    Ok(()) => {
                        let allowed = if lent.ask.iter().any(|t| t == &call.tool) {
                            self.wait_for_person(&call, &lent.name, &params).await
                        } else {
                            true
                        };
                        if allowed {
                            self.run_allowed(&call, lent, params).await
                        } else {
                            self.refuse(
                                &call,
                                "denied",
                                "the owner did not allow this call on this computer".into(),
                            )
                        }
                    }
                }
            }
        };
        let state = match (&result.refused, result.success) {
            (Some(r), _) if r == "stopped" => "stopped",
            (Some(_), _) => "refused",
            (None, true) => "ok",
            (None, false) => "error",
        };
        self.note(&call, state);
        self.record(&call, &result, started.elapsed());
        result
    }

    async fn wait_for_person(&self, call: &CallStatement, name: &str, params: &Value) -> bool {
        let (tx, rx) = oneshot::channel();
        lock(&self.lender.waiting).insert(
            call.call_id.clone(),
            (
                WaitingCall {
                    call_id: call.call_id.clone(),
                    peko: if name.is_empty() {
                        call.peko.clone()
                    } else {
                        name.to_string()
                    },
                    host: call.runtime_id.clone(),
                    tool: call.tool.clone(),
                    params: trimmed(params),
                    since: chrono::Utc::now(),
                },
                tx,
            ),
        );
        self.note(call, "waiting");
        let decided = tokio::time::timeout(ASK_WAIT, rx).await;
        lock(&self.lender.waiting).remove(&call.call_id);
        matches!(decided, Ok(Ok(true)))
    }

    /// The person here allows or refuses a waiting call.
    ///
    /// # Errors
    ///
    /// No call with that id waits.
    pub fn decide(&self, call_id: &str, allow: bool) -> Result<(), String> {
        match lock(&self.lender.waiting).remove(call_id) {
            Some((_, decide)) => {
                let _ = decide.send(allow);
                Ok(())
            }
            None => Err(format!("no call {call_id} is waiting")),
        }
    }

    async fn run_allowed(
        &self,
        call: &CallStatement,
        lent: &Lent,
        params: Value,
    ) -> ResultStatement {
        let (stop, abort) = watch::channel(false);
        lock(&self.lender.running).insert(call.call_id.clone(), stop);
        self.note(call, "running");
        let name = if lent.name.is_empty() {
            call.peko.clone()
        } else {
            lent.name.clone()
        };
        let stamp = peko_tools_core::ActingFor {
            actor: format!("lent:{}", call.runtime_id),
            name: Some(name.clone()),
            trust: peko_tools_core::Trust::Owner,
            compartment: peko_tools_core::Compartment::Internal,
            origin: peko_tools_core::Origin::Runtime,
            owner_request: false,
            origin_actor: None,
        };
        let mut spec = peko_engine::tooling::ToolCallSpec::new(call.tool.clone(), params)
            .with_acting_for(stamp);
        spec.run_id = Some(format!("lent:{}:{}", call.runtime_id, call.run));
        spec.tool_call_id = Some(call.call_id.clone());
        spec.principal_id = Some(call.peko.clone());
        spec.principal_name = Some(name);
        spec.workspace = lent.roots.first().cloned();
        spec.abort_signal = Some(abort.clone());
        let (text, json, success) = self.env.run_here(spec).await;
        lock(&self.lender.running).remove(&call.call_id);
        if *abort.borrow() {
            return self.refuse(
                call,
                "stopped",
                "stopped by the computer that sent it".into(),
            );
        }
        let size = text.len() + json.to_string().len();
        if size > MAX_RESULT_BYTES {
            return self.refuse(
                call,
                "too_large",
                format!(
                    "the result is {} MB, more than the 4 MB a call may return from another \
                     computer; narrow the call (a line range, a smaller folder or region)",
                    size / (1024 * 1024)
                ),
            );
        }
        self.result(call, success, text, json, None)
    }

    fn record(&self, call: &CallStatement, result: &ResultStatement, took: Duration) {
        let line = json!({
            "at": chrono::Utc::now().to_rfc3339(),
            "call_id": call.call_id,
            "host": call.runtime_id,
            "peko": call.peko,
            "acting_for": call.acting_for,
            "tool": call.tool,
            "params": trimmed(&call.params),
            "outcome": match (&result.refused, result.success) {
                (Some(r), _) => r.as_str(),
                (None, true) => "ok",
                (None, false) => "error",
            },
            "ms": u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
        });
        let file = self
            .log_dir
            .join(format!("{}.jsonl", chrono::Utc::now().format("%Y-%m")));
        let write = || -> std::io::Result<()> {
            use std::io::Write as _;
            std::fs::create_dir_all(&self.log_dir)?;
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            let mut f = options.open(&file)?;
            writeln!(f, "{line}")
        };
        if let Err(e) = write() {
            tracing::warn!(path = %file.display(), "could not record a lent call: {e}");
        }
    }

    /// What `lending_list` answers: what is lent, calls waiting for the
    /// person, recent calls, and what other computers lend the pekos here.
    pub async fn status(&self) -> Value {
        let lending = self.file.read();
        let mut lent = Vec::new();
        for (peko, l) in &lending.peko {
            lent.push(json!({
                "peko": peko,
                "name": l.name,
                "host": l.host,
                "tools": l.tools,
                "roots": l.roots,
                "ask": l.ask,
            }));
        }
        let waiting: Vec<WaitingCall> = lock(&self.lender.waiting)
            .values()
            .map(|(w, _)| w.clone())
            .collect();
        let recent: Vec<RecentCall> = lock(&self.lender.recent).iter().cloned().collect();
        json!({
            "computer": self.my_name().await,
            "id": self.me,
            "lent": lent,
            "waiting": waiting,
            "recent": recent,
            "lent_to_mine": self.lent_to_mine().await,
            "file": self.file.path().display().to_string(),
        })
    }

    /// The record of lent calls, newest last (`peko computer lent --log`).
    #[must_use]
    pub fn log(&self, limit: usize) -> Vec<Value> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.log_dir)
            .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        files.sort();
        let mut lines = Vec::new();
        for f in files.iter().rev() {
            let Ok(text) = std::fs::read_to_string(f) else {
                continue;
            };
            let mut these: Vec<Value> = text
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            these.append(&mut lines);
            lines = these;
            if lines.len() >= limit {
                break;
            }
        }
        let skip = lines.len().saturating_sub(limit);
        lines.split_off(skip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lent(root: &Path, tools: &[&str]) -> Lent {
        Lent {
            name: "ada".into(),
            host: "did:key:host".into(),
            tools: tools.iter().map(|t| (*t).to_string()).collect(),
            roots: vec![root.canonicalize().unwrap().to_string_lossy().into_owned()],
            ask: vec![],
        }
    }

    #[test]
    fn calls_stay_inside_the_lent_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hi").unwrap();
        let l = lent(dir.path(), &["Read", "Glob", "Bash"]);
        let root = dir.path().canonicalize().unwrap();

        let mut p = json!({"file_path": "a.txt"});
        check_call(&l, "Read", &mut p).unwrap();
        assert_eq!(
            p["file_path"],
            root.join("a.txt").to_string_lossy().as_ref()
        );

        let mut p = json!({"file_path": "../outside.txt"});
        assert!(check_call(&l, "Read", &mut p)
            .unwrap_err()
            .contains("outside"));

        let mut p = json!({"file_path": "/etc/hosts"});
        assert!(check_call(&l, "Read", &mut p).is_err());

        let mut p = json!({"file_path": "a.txt"});
        assert!(check_call(&l, "Write", &mut p)
            .unwrap_err()
            .contains("does not lend"));

        let mut p = json!({"pattern": "**/*.txt"});
        check_call(&l, "Glob", &mut p).unwrap();
        assert_eq!(p["path"], root.to_string_lossy().as_ref());
        let mut p = json!({"pattern": "../**"});
        assert!(check_call(&l, "Glob", &mut p).is_err());

        let mut p = json!({"command": "ls"});
        check_call(&l, "Bash", &mut p).unwrap();
        assert_eq!(p["cwd"], root.to_string_lossy().as_ref());
        let mut p = json!({"command": "ls", "run_in_background": true});
        assert!(check_call(&l, "Bash", &mut p).is_err());
        let mut p = json!({"command": "ls", "secrets": ["TOKEN"]});
        assert!(check_call(&l, "Bash", &mut p).is_err());
    }

    #[test]
    fn the_peko_folder_is_never_lent() {
        let home = crate::common::paths::default_data_dir();
        std::fs::create_dir_all(&home).unwrap();
        let parent = home.parent().unwrap();
        let l = lent(parent, &["Read", "Grep"]);
        let mut p = json!({"file_path": home.join("x").to_string_lossy()});
        assert!(check_call(&l, "Read", &mut p)
            .unwrap_err()
            .contains("Peko folder"));
        let mut p = json!({"pattern": "x"});
        assert!(check_call(&l, "Grep", &mut p)
            .unwrap_err()
            .contains("Peko folder"));
    }

    #[test]
    fn long_and_secret_params_are_trimmed_in_the_record() {
        let long = "x".repeat(500);
        let t = trimmed(&json!({"content": long, "api_key": "sk-1"}));
        assert!(t["content"].as_str().unwrap().chars().count() <= 201);
        assert_eq!(t["api_key"], "[redacted]");
    }
}
