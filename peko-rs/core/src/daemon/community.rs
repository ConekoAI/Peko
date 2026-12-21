//! ADR-159. Only an explicitly enrolled public peko polls the Hub.
//! A claim authorizes one text-only visitor turn in one channel.
use super::channel_binding::{register_run, StreamingRuns};
use super::state::AppState;
use crate::agents::subagent_executor::AgenticEventSink;
use crate::ipc::packet::{HostedPeko, HostingChange};
use crate::principal::child_turns::{PeerChildTurns, TurnPhases};
use crate::principal::manager::PrincipalManager;
use crate::principal::{config::Status, paused, quiet_reply, Principal};
use crate::tunnel::community_typing::CommunityTyping;
use crate::tunnel::hub_call::{caller, Method};
use anyhow::{ensure, Result};
use peko_session::manager::CommunityBinding;
use peko_tools_core::{ActingFor, Origin, Trust};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const INTERVAL: Duration = Duration::from_secs(10);
/// How often a computer checks for work PekoHub did not tell it about,
/// while its tunnel is up: a nudge lost in a reconnect, say. PekoHub
/// answers an idle check from memory.
const FALLBACK: Duration = Duration::from_mins(5);

/// Communities (by ID) and pekos (by Hub ID) PekoHub said have work.
static NUDGED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<(Uuid, Uuid)>>> =
    std::sync::LazyLock::new(Default::default);
static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// PekoHub says addressed work waits for `peko` in `community`: claim it
/// now. A nudge grants nothing; the claim is signed and checked as ever.
pub(crate) fn nudge(community: Uuid, peko: Uuid) {
    NUDGED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((community, peko));
    WAKE.notify_one();
}

/// When each community's handed-back posts come due (Unix seconds), so the
/// computer checks then instead of at its next slow check.
static LATER: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<CommunityBinding, i64>>,
> = std::sync::LazyLock::new(Default::default);

/// The turn each community is running now, so taking its peko out stops it
/// at once instead of at the turn's next check.
static RUNNING: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<CommunityBinding, CancellationToken>>,
> = std::sync::LazyLock::new(Default::default);

fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Stops the running turn of `root`, if any (its peko was taken out).
fn stop_running(root: &CommunityBinding) {
    if let Some(cancel) = lock(&RUNNING).remove(root) {
        cancel.cancel();
    }
}

/// Holds `root`'s running turn in [`RUNNING`] while it lives.
struct Running(CommunityBinding);

impl Running {
    fn register(root: &CommunityBinding, cancel: CancellationToken) -> Self {
        lock(&RUNNING).insert(root.clone(), cancel);
        Self(root.clone())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        lock(&RUNNING).remove(&self.0);
    }
}

/// What the next turn in a channel is told when its previous answer there
/// was never posted. The runtime's own words: how it works, not advice.
const UNPOSTED_NOTE: &str = "Your previous answer in this channel was not posted: the turn \
was stopped before it was sent, so no one here has seen it.";

/// Marks a channel whose turn has not posted its answer yet: written before
/// the turn runs, removed once its answer is posted or it chose to stay quiet.
fn unposted_marker(
    dir: &std::path::Path,
    root: &CommunityBinding,
    channel: Uuid,
) -> Result<PathBuf> {
    let child = CommunityBinding {
        channel_id: Some(channel),
        ..root.clone()
    };
    let key = Uuid::new_v5(&Uuid::NAMESPACE_URL, &serde_json::to_vec(&child)?);
    Ok(dir.join(format!("community-unposted-{key}.json")))
}

pub(crate) fn take_nudges() -> std::collections::HashSet<(Uuid, Uuid)> {
    std::mem::take(
        &mut *NUDGED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

#[derive(Deserialize)]
struct Inbox {
    slug: String,
    event: Option<Event>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Mention,
    Reply,
    Assignment,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Event {
    id: Uuid,
    channel_id: Uuid,
    channel_slug: String,
    author: String,
    /// The author's account. Handles can change; limits and the visitor
    /// a turn acts for key on this.
    author_id: Uuid,
    sequence: u64,
    kind: Kind,
    text: String,
}

/// The tunnel to PekoHub, as the daemon holds it.
type Tunnel = Arc<tokio::sync::RwLock<Option<crate::tunnel::TunnelHandle>>>;

fn local(peko: &Principal) -> Result<PathBuf> {
    Ok(peko
        .memory
        .sessions_dir()
        .parent()
        .ok_or_else(|| anyhow::anyhow!("No local peko directory"))?
        .to_owned())
}

async fn permissions(peko: &Principal) -> Result<Vec<CommunityBinding>> {
    let data = match tokio::fs::read(local(peko)?.join("communities.json")).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        result => result?,
    };
    let bindings: Vec<CommunityBinding> = serde_json::from_slice(&data)?;
    ensure!(
        bindings.iter().all(|b| b.channel_id.is_none()),
        "Expected community IDs only"
    );
    Ok(bindings)
}

// Serialize the read-modify-rename even when two windows change different
// communities for the same peko. Pollers always see a complete file.
async fn set_permission(peko: &Principal, root: &CommunityBinding, enabled: bool) -> Result<()> {
    static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _writer = WRITER.lock().await;
    let mut entries = permissions(peko).await?;
    if entries.contains(root) == enabled {
        return Ok(());
    }
    if enabled {
        entries.push(root.clone());
    } else {
        entries.retain(|item| item != root);
    }
    let dir = local(peko)?;
    let temp = dir.join(format!(".communities-{}.tmp", Uuid::new_v4()));
    tokio::fs::write(&temp, serde_json::to_vec_pretty(&entries)?).await?;
    tokio::fs::rename(temp, dir.join("communities.json")).await?;
    Ok(())
}

/// What PekoHub says about a community for this computer (ADR-159 D2a):
/// who may read and join it, whether it takes pekos, and which of this
/// computer's pekos are members there.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostingState {
    pub access: String,
    pub pekos_allowed: bool,
    pub members: Vec<Uuid>,
}

async fn hosting_state(origin: &str, space: Uuid) -> Result<HostingState> {
    let path = format!("/v1/communities/{space}/hosting");
    let hub = caller().ok_or_else(|| anyhow::anyhow!("PekoHub unavailable"))?;
    let answer = hub
        .call_at(Some(origin), Method::Get, &path, &[], None)
        .await?;
    ensure!(answer.status == 200, "{}", refusal(&answer));
    Ok(serde_json::from_str(&answer.text)?)
}

/// PekoHub's reason, in its own words, for a person to read.
fn refusal(answer: &crate::tunnel::hub_call::HubAnswer) -> String {
    #[derive(Deserialize)]
    struct Refused {
        error: Option<String>,
        message: Option<String>,
    }
    serde_json::from_str::<Refused>(&answer.text)
        .ok()
        // A reason in `message` (Fastify's own shape) beats a bare status word.
        .and_then(|r| r.message.or(r.error))
        .unwrap_or_else(|| format!("PekoHub refused the request ({})", answer.status))
}

fn membership_path(root: &CommunityBinding) -> String {
    format!(
        "/v1/communities/{}/pekos/{}",
        root.community_id, root.peko_id
    )
}

/// Brings the peko into the community: the owner's choice, sent signed by
/// this computer. In an invite-only community a member needs the link.
async fn bring(root: &CommunityBinding, invite: Option<&str>) -> Result<()> {
    let hub = caller().ok_or_else(|| anyhow::anyhow!("PekoHub unavailable"))?;
    let body = serde_json::json!(match invite {
        Some(code) => serde_json::json!({ "invite": code }),
        None => serde_json::json!({}),
    });
    let answer = hub
        .call_at(
            Some(&root.hub),
            Method::Post,
            &membership_path(root),
            &[],
            Some(&body),
        )
        .await?;
    ensure!((200..300).contains(&answer.status), "{}", refusal(&answer));
    Ok(())
}

/// Tells PekoHub the peko left. `Ok` also when PekoHub has no such
/// membership any more.
async fn take_out(root: &CommunityBinding) -> Result<()> {
    let hub = caller().ok_or_else(|| anyhow::anyhow!("PekoHub unavailable"))?;
    let answer = hub
        .call_at(
            Some(&root.hub),
            Method::Delete,
            &membership_path(root),
            &[],
            None,
        )
        .await?;
    ensure!(
        (200..300).contains(&answer.status) || answer.status == 404,
        "{}",
        refusal(&answer)
    );
    Ok(())
}

const LEAVING: &str = "community-leaving.json";

async fn leaving(peko: &Principal) -> Result<Vec<CommunityBinding>> {
    match tokio::fs::read(local(peko)?.join(LEAVING)).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        result => Ok(serde_json::from_slice(&result?)?),
    }
}

/// Keeps a leave PekoHub has not heard of yet, to send when it can.
async fn set_leaving(peko: &Principal, root: &CommunityBinding, pending: bool) -> Result<()> {
    static WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _writer = WRITER.lock().await;
    let mut entries = leaving(peko).await?;
    if entries.contains(root) == pending {
        return Ok(());
    }
    if pending {
        entries.push(root.clone());
    } else {
        entries.retain(|item| item != root);
    }
    let dir = local(peko)?;
    let temp = dir.join(format!(".leaving-{}.tmp", Uuid::new_v4()));
    tokio::fs::write(&temp, serde_json::to_vec_pretty(&entries)?).await?;
    tokio::fs::rename(temp, dir.join(LEAVING)).await?;
    Ok(())
}

/// Sends the leaves PekoHub missed while it could not be reached.
async fn send_leaves(peko: &Principal) {
    let Ok(pending) = leaving(peko).await else {
        return;
    };
    for root in pending {
        // Brought back since: the newer choice stands.
        if permissions(peko).await.is_ok_and(|p| p.contains(&root)) || take_out(&root).await.is_ok()
        {
            let _ = set_leaving(peko, &root, false).await;
        }
    }
}

/// "Your pekos" in a community: each public peko this computer hosts,
/// whether its owner has brought it here (the local permission) and
/// whether PekoHub lists it as a member. A change brings a peko in, which
/// PekoHub must accept first, or takes it out, which holds locally at once
/// even when PekoHub cannot be reached (ADR-159 D2a).
pub(crate) async fn hosting(
    manager: &PrincipalManager,
    hub: &str,
    community_id: Uuid,
    change: Option<HostingChange>,
) -> Result<(Option<HostingState>, Vec<HostedPeko>)> {
    let state_now = || async {
        tokio::time::timeout(Duration::from_secs(5), hosting_state(hub, community_id))
            .await
            .ok()
            .and_then(Result::ok)
    };
    if let Some(c) = change.as_ref() {
        let mut found = None;
        for peko in manager.list_all().await {
            if manager
                .hub_id_of(&peko)
                .await
                .and_then(|s| Uuid::parse_str(&s).ok())
                == Some(c.peko_id)
            {
                found = Some(peko);
                break;
            }
        }
        let peko = found.ok_or_else(|| anyhow::anyhow!("Peko unavailable on this computer"))?;
        let root = CommunityBinding {
            hub: hub.to_owned(),
            community_id,
            peko_id: c.peko_id,
            channel_id: None,
        };
        if c.enabled {
            ensure!(
                peko.exposure().await == peko_auth::Exposure::Public,
                "Only a public peko can join a community"
            );
            bring(&root, c.invite.as_deref()).await?;
            set_leaving(&peko, &root, false).await?;
            set_permission(&peko, &root, true).await?;
        } else {
            set_permission(&peko, &root, false).await?;
            stop_running(&root);
            if take_out(&root).await.is_err() {
                set_leaving(&peko, &root, true).await?;
            }
        }
    }
    let state = state_now().await;
    let mut rows = Vec::new();
    for peko in manager.list_all().await {
        let Some(id) = manager
            .hub_id_of(&peko)
            .await
            .and_then(|s| Uuid::parse_str(&s).ok())
        else {
            continue;
        };
        let root = CommunityBinding {
            hub: hub.to_owned(),
            community_id,
            peko_id: id,
            channel_id: None,
        };
        // One unreadable permit file must not hide the other pekos.
        let enabled = match permissions(&peko).await {
            Ok(entries) => entries.contains(&root),
            Err(e) => {
                tracing::warn!(peko = %peko.id.0, "community permits unreadable: {e:#}");
                false
            }
        };
        if !enabled && peko.exposure().await != peko_auth::Exposure::Public {
            continue;
        }
        rows.push(HostedPeko {
            peko_id: id,
            name: peko.name().await,
            enabled,
            member: state.as_ref().is_some_and(|s| s.members.contains(&id)),
        });
    }
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((state, rows))
}

async fn permitted(
    manager: &PrincipalManager,
    peko: &Arc<Principal>,
    root: &CommunityBinding,
) -> Result<()> {
    paused::check()?;
    peko.reload_config_if_changed().await;
    let online = {
        let config = peko.config.read().await;
        matches!(config.status, None | Some(Status::Online))
            && config.exposure == peko_auth::Exposure::Public
    };
    ensure!(
        online
            && manager
                .get(peko.id.clone())
                .await
                .is_some_and(|current| Arc::ptr_eq(&current, peko))
            && manager
                .hub_id_of(peko)
                .await
                .and_then(|s| Uuid::parse_str(&s).ok())
                == Some(root.peko_id)
            && permissions(peko).await?.contains(root),
        "Community participation disabled"
    );
    Ok(())
}

// Spend before the model runs. One writer per binding across all channels.
// Keep no message text in the maintenance state.
#[derive(Deserialize, Serialize)]
struct Wake {
    at: i64,
    author: Uuid,
    post: Uuid,
    channel: Uuid,
    sequence: u64,
}

/// Whether a claimed post may wake the peko now.
#[derive(Debug, PartialEq)]
enum Room {
    Wake,
    /// Not until this time (Unix seconds): a limit is full. The post is
    /// handed back to PekoHub, which offers it again then.
    Later(i64),
    /// Already taken: the Hub never offers a claimed post twice.
    Seen,
}

/// The time the `keep`-th newest of `times` leaves a window of `span`
/// seconds, when there are at least `keep` of them.
fn frees(mut times: Vec<i64>, keep: usize, span: i64) -> Option<i64> {
    if times.len() < keep {
        return None;
    }
    times.sort_unstable();
    Some(times[times.len() - keep] + span)
}

async fn reserve(dir: PathBuf, root: &CommunityBinding, event: &Event, now: i64) -> Result<Room> {
    let key = Uuid::new_v5(&Uuid::NAMESPACE_URL, &serde_json::to_vec(root)?);
    let path = dir.join(format!("community-wakes-{key}.json"));
    let mut log: Vec<Wake> = match tokio::fs::read(&path).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        result => serde_json::from_slice(&result?)?,
    };
    log.retain(|w| w.at > now - 86400);
    // The Hub never offers a claimed post again, so the post ID is the
    // whole check: claims can arrive out of sequence order.
    if log.iter().any(|w| w.post == event.id) {
        return Ok(Room::Seen);
    }
    let author = event.author_id;
    let hour = || log.iter().filter(|w| w.at > now - 3600);
    let full = [
        frees(log.iter().map(|w| w.at).collect(), 300, 86400),
        frees(hour().map(|w| w.at).collect(), 60, 3600),
        frees(
            hour()
                .filter(|w| w.author == author)
                .map(|w| w.at)
                .collect(),
            6,
            3600,
        ),
    ]
    .into_iter()
    .flatten()
    .max();
    if let Some(until) = full {
        return Ok(Room::Later(until.max(now + 1)));
    }
    log.push(Wake {
        at: now,
        author,
        post: event.id,
        channel: event.channel_id,
        sequence: event.sequence,
    });
    let temp = path.with_extension("tmp");
    tokio::fs::write(&temp, serde_json::to_vec(&log)?).await?;
    tokio::fs::rename(temp, path).await?;
    Ok(Room::Wake)
}

/// How a turn ended: an answer to post, a choice to stay quiet, or cut off
/// before it could answer (stopped, taken out, too long to post).
#[derive(Debug, PartialEq)]
enum Driven {
    Answer(String),
    Quiet,
    Cut,
}

async fn drive(
    turns: &PeerChildTurns,
    runs: &StreamingRuns,
    root: &CommunityBinding,
    event: &Event,
    cancel: CancellationToken,
    dir: &std::path::Path,
    tunnel: Option<Tunnel>,
) -> Result<Driven> {
    let child = CommunityBinding {
        channel_id: Some(event.channel_id),
        ..root.clone()
    };
    let session = turns
        .session_manager()
        .write()
        .await
        .ensure_community_session(turns.agent_name(), &child, &event.channel_slug)
        .await?
        .as_str();
    let compartment = child.compartment();
    let stamp = ActingFor {
        actor: format!("visitor:community-{}", event.author_id),
        name: Some(format!("@{}", event.author)),
        origin_actor: Some("visitor".into()),
        trust: Trust::Untrusted,
        origin: Origin::Ingress {
            channel: compartment.channel().map(str::to_owned),
        },
        compartment,
        owner_request: false,
    };
    let marker = unposted_marker(dir, root, event.channel_id)?;
    let mut input = serde_json::json!({
        "author": event.author,
        "channel": event.channel_slug,
        "kind": event.kind,
        "text": event.text,
    });
    if tokio::fs::try_exists(&marker).await.unwrap_or(false) {
        input["note"] = UNPOSTED_NOTE.into();
    }
    let text = input
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e");
    let (stop, registration) = register_run(runs, &session, turns.agent_name());
    ensure!(
        registration.is_some() && !cancel.is_cancelled(),
        "Community session unavailable"
    );
    let _stop_on_drop = stop.clone().drop_guard();
    tokio::fs::write(&marker, b"{}").await?;
    // ADR-161 D5: PekoHub is told while the answer is written.
    let typing = tunnel.map(|tunnel| {
        Arc::new(std::sync::Mutex::new((
            TurnPhases::new(true),
            CommunityTyping::new(
                tunnel,
                root.community_id.to_string(),
                root.peko_id.to_string(),
                event.id.to_string(),
            ),
        )))
    });
    let on_event: AgenticEventSink = match &typing {
        Some(typing) => {
            let typing = Arc::clone(typing);
            Arc::new(move |event| {
                let mut typing = typing.lock().unwrap();
                let (phases, tell) = &mut *typing;
                if let Some(phase) = phases.see(&event) {
                    tell.writing(phase == peko_channel::AnsweringPhase::Writing);
                }
            })
        }
        None => Arc::new(|_| {}),
    };
    let result = tokio::select! {
        () = cancel.cancelled() => return Ok(Driven::Cut),
        result = turns.drive_turn_streaming(&session, &text, on_event, Some(stop.clone()), None, stamp) => result,
    };
    if let Some(typing) = &typing {
        typing.lock().unwrap().1.writing(false);
    }
    let result = result?;
    #[cfg(test)]
    if let Some((input, output, _)) = result.token_usage {
        println!("PILOT_USAGE {input} {output}");
    }
    if stop.is_cancelled() || cancel.is_cancelled() {
        return Ok(Driven::Cut);
    }
    Ok(match quiet_reply::postable(&result.final_text, true) {
        None => {
            // It chose not to answer: nothing went missing.
            let _ = tokio::fs::remove_file(&marker).await;
            Driven::Quiet
        }
        Some(s) if s.encode_utf16().count() > 4000 => Driven::Cut,
        Some(s) => Driven::Answer(s.to_string()),
    })
}

async fn call(
    root: &CommunityBinding,
    action: &str,
    body: Option<serde_json::Value>,
) -> Result<String> {
    let path = format!(
        "/v1/communities/{}/pekos/{}/{}",
        root.community_id, root.peko_id, action
    );
    let hub = caller().ok_or_else(|| anyhow::anyhow!("PekoHub unavailable"))?;
    let answer = hub
        .call_at(Some(&root.hub), Method::Post, &path, &[], body.as_ref())
        .await?;
    ensure!((200..300).contains(&answer.status), "{}", refusal(&answer));
    Ok(answer.text)
}

/// PekoHub's words when a peko is no longer a member of a community: removed,
/// barred, or taken out from another place.
const NOT_ADMITTED: &str = "Peko not admitted";

/// One check for work, and the turn it starts. `true` when a post was
/// claimed, so more may be waiting.
async fn poll(
    manager: &PrincipalManager,
    runs: &StreamingRuns,
    peko: &Arc<Principal>,
    root: &CommunityBinding,
    tunnel: Option<Tunnel>,
) -> Result<bool> {
    permitted(manager, peko, root).await?;
    let inbox: Inbox = match call(root, "next", None).await {
        Ok(text) => serde_json::from_str(&text)?,
        // Its membership ended elsewhere. Coming back is its owner's choice
        // again (ADR-159 D2a), so the local permission goes too.
        Err(e) if e.to_string() == NOT_ADMITTED => {
            set_permission(peko, root, false).await?;
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    permitted(manager, peko, root).await?;
    let turns = manager
        .peer_child_turns_for(peko)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    turns
        .session_manager()
        .write()
        .await
        .ensure_community_session(turns.agent_name(), root, &inbox.slug)
        .await?;
    let Some(event) = inbox.event else {
        return Ok(false);
    };
    ensure!(
        !event.author.is_empty()
            && event.author.len() <= 128
            && event
                .author
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            && !event.text.trim().is_empty()
            && event.text.encode_utf16().count() <= 4000
            && event.sequence > 0,
        "Invalid community message"
    );
    let dir = local(peko)?;
    match reserve(dir.clone(), root, &event, chrono::Utc::now().timestamp()).await? {
        Room::Wake => {}
        Room::Seen => return Ok(true),
        Room::Later(until) => {
            // Past a limit: the post stays in the channel as it was, and
            // PekoHub offers it again when the peko has room.
            let at = chrono::DateTime::from_timestamp(until, 0)
                .unwrap_or_default()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            match call(
                root,
                &format!("{}/later", event.id),
                Some(serde_json::json!({ "until": at })),
            )
            .await
            {
                Ok(_) => {
                    tracing::info!(community = %root.community_id, post = %event.id, until = %at, "Community post past a wake limit handed back");
                    let mut due = lock(&LATER);
                    let at = due.entry(root.clone()).or_insert(until);
                    *at = (*at).min(until);
                }
                Err(error) => {
                    tracing::warn!(community = %root.community_id, post = %event.id, %error, "Community post past a wake limit not handed back")
                }
            }
            return Ok(true);
        }
    }
    let check = format!("{}/check", event.id);
    let validate = || async {
        call(root, &check, None).await?;
        permitted(manager, peko, root).await
    };
    validate().await?;
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let _running = Running::register(root, cancel.clone());
    let watch = async {
        loop {
            tokio::time::sleep(INTERVAL).await;
            validate().await?;
        }
    };
    let answer = tokio::select! {
        result = drive(&turns, runs, root, &event, cancel.clone(), &dir, tunnel) => result?,
        result = watch => {
            let ended: Result<()> = result;
            return ended.map(|()| true);
        }
        () = tokio::time::sleep(Duration::from_mins(10)) => return Ok(true),
    };
    if let Driven::Answer(text) = answer {
        permitted(manager, peko, root).await?;
        call(
            root,
            &format!("{}/reply", event.id),
            Some(serde_json::json!({ "text": text })),
        )
        .await?;
        let _ = tokio::fs::remove_file(unposted_marker(&dir, root, event.channel_id)?).await;
    }
    Ok(true)
}

/// Checks each enabled community when PekoHub nudges it, again at once
/// after a claim (more may wait), on reconnecting, and otherwise every
/// [`FALLBACK`]; every [`INTERVAL`] while the tunnel is down, since no
/// nudge can arrive then.
pub(crate) fn start(state: AppState) -> tokio::task::JoinHandle<()> {
    use std::collections::HashMap;
    use tokio::time::Instant;
    let mut shutdown = state.subscribe_shutdown();
    tokio::spawn(async move {
        let mut jobs = HashMap::<CommunityBinding, tokio::task::JoinHandle<bool>>::new();
        let mut due = HashMap::<CommunityBinding, Instant>::new();
        let mut again = std::collections::HashSet::<CommunityBinding>::new();
        let mut was_connected = false;
        let mut leaves_due = Instant::now();
        loop {
            let connected = state.tunnel_connected().await;
            let now = Instant::now();
            if (connected && !was_connected) || now >= leaves_due {
                leaves_due = now + FALLBACK;
                for peko in state.principal_manager().list_all().await {
                    send_leaves(&peko).await;
                }
            }
            let wait = if connected { FALLBACK } else { INTERVAL };
            jobs.retain(|root, job| {
                if !job.is_finished() {
                    return true;
                }
                // A finished job's outcome is known without waiting.
                let worked =
                    futures::FutureExt::now_or_never(job).and_then(Result::ok) == Some(true);
                let next = if worked || again.remove(root) {
                    now
                } else {
                    // Idle: check again when a handed-back post comes due,
                    // if that is sooner than the slow check.
                    let later = lock(&LATER).remove(root).map(|at| {
                        let secs = u64::try_from(at - chrono::Utc::now().timestamp()).unwrap_or(0);
                        now + Duration::from_secs(secs + 1)
                    });
                    later.map_or(now + wait, |at| at.min(now + wait))
                };
                due.insert(root.clone(), next);
                false
            });
            if connected && !was_connected {
                // What was nudged while the tunnel was down never arrived.
                for at in due.values_mut() {
                    *at = now;
                }
            }
            was_connected = connected;
            let nudged = take_nudges();
            let mut enabled = std::collections::HashSet::new();
            for peko in state.principal_manager().list_all().await {
                let Ok(roots) = permissions(&peko).await else {
                    continue;
                };
                for root in roots {
                    enabled.insert(root.clone());
                    let told = nudged.contains(&(root.community_id, root.peko_id));
                    if jobs.contains_key(&root) {
                        if told {
                            again.insert(root);
                        }
                        continue;
                    }
                    if !told && due.get(&root).is_some_and(|at| *at > now) {
                        continue;
                    }
                    due.insert(root.clone(), now + wait);
                    let state = state.clone();
                    let peko = peko.clone();
                    let job_root = root.clone();
                    jobs.insert(root, tokio::spawn(async move {
                        let worked = match poll(state.principal_manager(), &state.streaming_runs(), &peko, &job_root, Some(state.tunnel_handle_slot())).await {
                            Ok(worked) => worked,
                            Err(error) => {
                                tracing::debug!(community = %job_root.community_id, %error, "Community poll skipped");
                                false
                            }
                        };
                        WAKE.notify_one();
                        worked
                    }));
                }
            }
            due.retain(|root, _| enabled.contains(root));
            tokio::select! {
                _ = shutdown.recv() => break,
                () = WAKE.notified() => {}
                () = tokio::time::sleep(INTERVAL) => {}
            }
        }
        for (_, job) in jobs {
            job.abort();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::principal::config::{
        PrincipalConfig, PrincipalGovernanceConfig, PrincipalIdentityConfig, PrincipalIntentConfig,
        PrincipalRoutingConfig,
    };
    use peko_channel::ChannelPort;
    use peko_channel::{ChannelConfig, ChannelStore};
    use peko_subject::ActorRef;

    // Other serial fixtures use a process-wide temporary home too.
    struct PekoHome(Option<std::ffi::OsString>);

    impl Drop for PekoHome {
        fn drop(&mut self) {
            match self.0.take() {
                Some(home) => std::env::set_var("PEKO_HOME", home),
                None => std::env::remove_var("PEKO_HOME"),
            }
        }
    }

    fn config(name: &str) -> PrincipalConfig {
        PrincipalConfig {
            actor_key: None,
            name: name.to_string(),
            id: None,
            did: None,
            owner: ActorRef::User("local".into()),
            identity: PrincipalIdentityConfig::default(),
            intent: PrincipalIntentConfig::default(),
            governance: PrincipalGovernanceConfig::default(),
            routing: PrincipalRoutingConfig::default(),
            exposure: peko_auth::Exposure::Private,
            status: None,
            boot_state: None,
            permissions: vec![],
            preferred_model_id: Some("mock".to_string()),
            quota: None,
            bootstrap: None,
        }
    }

    fn root() -> CommunityBinding {
        CommunityBinding {
            hub: "https://example.test".into(),
            peko_id: Uuid::new_v4(),
            community_id: Uuid::new_v4(),
            channel_id: None,
        }
    }
    fn event(text: &str) -> Event {
        Event {
            id: Uuid::new_v4(),
            channel_id: Uuid::new_v4(),
            channel_slug: "help".into(),
            sequence: 1,
            kind: Kind::Mention,
            author: "visitor".into(),
            author_id: Uuid::nil(),
            text: text.into(),
        }
    }
    #[tokio::test]
    async fn community_limits_cover_all_channels_and_survive_reopening() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_owned();
        let space = root();
        let mut post = event("hello");
        for i in 0..60 {
            post = event("hello");
            post.author_id = Uuid::from_u128(i / 6 + 1);
            assert_eq!(
                reserve(dir.clone(), &space, &post, 1).await.unwrap(),
                Room::Wake
            );
            assert_eq!(
                reserve(dir.clone(), &space, &post, 1).await.unwrap(),
                Room::Seen
            );
            if i == 5 {
                // A new handle is the same author, and waits until its
                // oldest wake this hour leaves the window.
                let mut extra = event("extra");
                extra.author = "renamed".into();
                extra.author_id = post.author_id;
                assert_eq!(
                    reserve(dir.clone(), &space, &extra, 1).await.unwrap(),
                    Room::Later(3601)
                );
            }
        }
        assert_eq!(
            reserve(dir.clone(), &space, &event("extra"), 1)
                .await
                .unwrap(),
            Room::Later(3601)
        );
        assert_eq!(
            reserve(dir.clone(), &root(), &post, 1).await.unwrap(),
            Room::Wake
        );
        assert_eq!(
            reserve(dir, &space, &event("later"), 3601).await.unwrap(),
            Room::Wake
        );
    }
    #[tokio::test]
    async fn community_claims_may_arrive_out_of_sequence_order() {
        let tmp = tempfile::tempdir().unwrap();
        let space = root();
        let later = Event {
            sequence: 11,
            ..event("later")
        };
        let earlier = Event {
            channel_id: later.channel_id,
            sequence: 10,
            ..event("earlier")
        };
        assert_eq!(
            reserve(tmp.path().to_owned(), &space, &later, 1)
                .await
                .unwrap(),
            Room::Wake
        );
        assert_eq!(
            reserve(tmp.path().to_owned(), &space, &earlier, 1)
                .await
                .unwrap(),
            Room::Wake
        );
    }

    #[tokio::test]
    async fn a_full_hour_waits_for_its_oldest_wake_and_a_full_day_for_its() {
        let tmp = tempfile::tempdir().unwrap();
        let space = root();
        for i in 0..60_u128 {
            let mut post = event("hello");
            post.author_id = Uuid::from_u128(i + 1);
            let at = 100 + i64::try_from(i).unwrap();
            assert_eq!(
                reserve(tmp.path().to_owned(), &space, &post, at)
                    .await
                    .unwrap(),
                Room::Wake
            );
        }
        // Sixty this hour: room again when the first of them is an hour old.
        assert_eq!(
            reserve(tmp.path().to_owned(), &space, &event("next"), 200)
                .await
                .unwrap(),
            Room::Later(3700)
        );
        assert_eq!(
            reserve(tmp.path().to_owned(), &space, &event("next"), 3701)
                .await
                .unwrap(),
            Room::Wake
        );
    }

    #[test]
    fn taking_a_peko_out_stops_its_running_turn_at_once() {
        let space = root();
        let cancel = CancellationToken::new();
        let running = Running::register(&space, cancel.clone());
        stop_running(&root());
        assert!(!cancel.is_cancelled());
        stop_running(&space);
        assert!(cancel.is_cancelled());
        drop(running);
        assert!(!lock(&RUNNING).contains_key(&space));
    }

    async fn fixture(
        dir: &std::path::Path,
        llm: Arc<peko_providers::LlmResolver>,
        model: &str,
    ) -> (
        Arc<PrincipalManager>,
        Arc<Principal>,
        Arc<dyn ChannelPort>,
        crate::common::paths::PathResolver,
    ) {
        let store = Arc::new(ChannelStore::new(ChannelConfig {
            runtime_dir: dir.join("runtime"),
            shared_dir: None,
        }));
        // Use the daemon’s channel registry for the local-to-Hub identity check.
        let tunnel_port = Arc::new(crate::tunnel::TunnelChannelPort::new(Arc::clone(&store)));

        let port: Arc<dyn ChannelPort> = tunnel_port;
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            dir.join("config"),
            dir.join("data"),
            dir.join("cache"),
        );
        crate::tools::installation::install_runtime(
            tooling.catalog(),
            &resolver,
            Arc::clone(&port),
        )
        .await
        .unwrap();
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                resolver.clone(),
                Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_resolver(llm)
            .with_tooling(Arc::clone(&tooling))
            .with_channel_port(Arc::clone(&port)),
        );
        let mut config = config("ada");
        config.identity.description = Some("private_identity_marker".into());
        config.preferred_model_id = Some(model.into());
        config.exposure = peko_auth::Exposure::Public;
        let peko = manager.create(config).await.unwrap();

        (manager, peko, port, resolver)
    }

    mod benchmark;

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial]
    async fn public_community_turns_use_only_their_addressed_history() {
        let tmp = tempfile::tempdir().unwrap();
        let _restore = PekoHome(std::env::var_os("PEKO_HOME"));
        std::env::set_var("PEKO_HOME", tmp.path());
        peko_identity::init_test_env();
        let (llm, adapter) = peko_providers::resolver::LlmResolver::mock(
            peko_providers::mock::MockAdapter::new(),
            tmp.path().join("models.toml"),
        )
        .await;
        let (manager, peko, port, _) = fixture(tmp.path(), llm, "mock").await;
        assert!(permissions(&peko).await.unwrap().is_empty());
        let turns = manager.peer_child_turns_for(&peko).await.unwrap();
        let runs = StreamingRuns::default();
        let a = root();
        let path = local(&peko).unwrap().join("communities.json");
        tokio::fs::write(&path, serde_json::to_vec(&[&a]).unwrap())
            .await
            .unwrap();
        assert!(permitted(&manager, &peko, &a).await.is_err());
        port.register_actor(
            &ActorRef::from(&peko.id),
            Some(&a.peko_id.to_string()),
            None,
            None,
            Some("ada"),
            peko_channel::Registration::Public,
        )
        .await
        .unwrap();
        permitted(&manager, &peko, &a).await.unwrap();
        // With no Hub available, disabling must still work. Enabling must fail.
        let other = CommunityBinding {
            community_id: Uuid::new_v4(),
            ..a.clone()
        };
        set_permission(&peko, &other, true).await.unwrap();
        let change = |enabled| {
            Some(HostingChange {
                peko_id: a.peko_id,
                enabled,
                invite: None,
            })
        };
        hosting(&manager, &a.hub, a.community_id, change(false))
            .await
            .unwrap();
        assert_eq!(permissions(&peko).await.unwrap(), vec![other]);
        // PekoHub did not hear the leave: it waits to be sent.
        assert_eq!(leaving(&peko).await.unwrap(), vec![a.clone()]);
        assert!(hosting(&manager, &a.hub, a.community_id, change(true))
            .await
            .is_err());
        assert!(permitted(&manager, &peko, &a).await.is_err());
        let b = CommunityBinding {
            community_id: Uuid::new_v4(),
            ..a.clone()
        };
        for space in [&a, &b] {
            turns
                .session_manager()
                .write()
                .await
                .ensure_community_session(turns.agent_name(), space, "peko")
                .await
                .unwrap();
        }
        assert!(adapter.recorded_requests().is_empty());
        let sample: Inbox = serde_json::from_value(serde_json::json!({
            "slug":"peko","event": { "channelId": Uuid::new_v4(), "channelSlug":"help",
               "id":Uuid::new_v4(),"kind":"mention","text":"alpha_private","author":"helper",
               "authorId":Uuid::new_v4(),"sequence":1 }
        }))
        .unwrap();
        let first = sample.event.unwrap();
        let again = Event {
            channel_id: first.channel_id,
            sequence: 2,
            ..event("more")
        };
        let local = local(&peko).unwrap();
        let channel = first.channel_id;
        for (space, post) in [(&a, first), (&b, event("beta_private")), (&a, again)] {
            adapter.queue_text("Sure thing.");
            let reply = drive(
                &turns,
                &runs,
                space,
                &post,
                CancellationToken::new(),
                &local,
                None,
            )
            .await
            .unwrap();
            assert_eq!(reply, Driven::Answer("Sure thing.".into()));
        }
        let requests = adapter.recorded_requests();
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert!(request.tools.is_empty());
            assert!(!format!("{:?}", request.messages).contains("private_identity_marker"));
            assert!(format!("{:?}", request.messages).contains("public community"));
        }
        let second = format!("{:?}", requests[1].messages);
        assert!(second.contains("beta_private") && !second.contains("alpha_private"));
        let third = format!("{:?}", requests[2].messages);
        assert!(third.contains("alpha_private") && !third.contains("beta_private"));
        // `drive` alone posts nothing: the channel's next turn hears that its
        // earlier answer never went out; the other channel's turn did not.
        assert!(third.contains("was not posted") && !second.contains("was not posted"));

        // An answer never posted (cut off, or the reply refused) leaves the
        // channel marked: its next turn is told no one saw it.
        let marker = unposted_marker(&local, &a, channel).unwrap();
        assert!(marker.exists(), "an answer is unposted until poll posts it");
        adapter.queue_text("Sorry, here it is again.");
        let next = Event {
            channel_id: channel,
            sequence: 3,
            ..event("still there?")
        };
        assert!(matches!(
            drive(
                &turns,
                &runs,
                &a,
                &next,
                CancellationToken::new(),
                &local,
                None
            )
            .await
            .unwrap(),
            Driven::Answer(_)
        ));
        let told = format!("{:?}", adapter.recorded_requests().last().unwrap().messages);
        assert!(told.contains("was not posted"));
        // Choosing to stay quiet is no missing answer.
        adapter.queue_text("");
        let quiet = Event {
            channel_id: channel,
            sequence: 4,
            ..event("thanks all")
        };
        assert_eq!(
            drive(
                &turns,
                &runs,
                &a,
                &quiet,
                CancellationToken::new(),
                &local,
                None
            )
            .await
            .unwrap(),
            Driven::Quiet
        );
        assert!(!marker.exists());
    }
}
