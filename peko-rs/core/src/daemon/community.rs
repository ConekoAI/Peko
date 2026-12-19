//! ADR-159. Only an explicitly enrolled public peko polls the Hub.
//! A claim authorizes one text-only visitor turn in one channel.
use super::channel_binding::{register_run, StreamingRuns};
use super::state::AppState;
use crate::principal::child_turns::PeerChildTurns;
use crate::principal::manager::PrincipalManager;
use crate::principal::{config::Status, paused, quiet_reply, Principal};
use crate::tunnel::hub_call::{caller, Method};
use anyhow::{ensure, Result};
use peko_session::manager::CommunityBinding;
use peko_tools_core::{ActingFor, Origin, Trust};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const INTERVAL: Duration = Duration::from_secs(10);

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
    sequence: u64,
    kind: Kind,
    text: String,
}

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

async fn reserve(dir: PathBuf, root: &CommunityBinding, event: &Event, now: i64) -> Result<bool> {
    let key = Uuid::new_v5(&Uuid::NAMESPACE_URL, &serde_json::to_vec(root)?);
    let path = dir.join(format!("community-wakes-{key}.json"));
    let mut log: Vec<Wake> = match tokio::fs::read(&path).await {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        result => serde_json::from_slice(&result?)?,
    };
    log.retain(|w| w.at > now - 86400);
    let author = Uuid::new_v5(&Uuid::NAMESPACE_URL, event.author.as_bytes());
    let hour = log.iter().filter(|w| w.at > now - 3600);
    if log.len() >= 300
        || hour.clone().count() >= 60
        || hour.filter(|w| w.author == author).count() >= 6
        || log.iter().any(|w| {
            w.post == event.id || (w.channel == event.channel_id && w.sequence >= event.sequence)
        })
    {
        return Ok(false);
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
    Ok(true)
}

async fn drive(
    turns: &PeerChildTurns,
    runs: &StreamingRuns,
    root: &CommunityBinding,
    event: &Event,
    cancel: CancellationToken,
) -> Result<Option<String>> {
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
        actor: format!(
            "visitor:community-{}",
            Uuid::new_v5(&Uuid::NAMESPACE_URL, event.author.as_bytes())
        ),
        name: Some(format!("@{}", event.author)),
        origin_actor: Some("visitor".into()),
        trust: Trust::Untrusted,
        origin: Origin::Ingress {
            channel: compartment.channel().map(str::to_owned),
        },
        compartment,
        owner_request: false,
    };
    let text = serde_json::json!({
        "author": event.author,
        "channel": event.channel_slug,
        "kind": event.kind,
        "text": event.text,
    })
    .to_string()
    .replace('<', "\\u003c")
    .replace('>', "\\u003e");
    let (stop, registration) = register_run(runs, &session, turns.agent_name());
    ensure!(
        registration.is_some() && !cancel.is_cancelled(),
        "Community session unavailable"
    );
    let _stop_on_drop = stop.clone().drop_guard();
    let result = tokio::select! {
        () = cancel.cancelled() => return Ok(None),
        result = turns.drive_turn_streaming(&session, &text, Arc::new(|_| {}), Some(stop.clone()), None, stamp) => result?,
    };
    Ok(quiet_reply::postable(&result.final_text, true)
        .filter(|s| !stop.is_cancelled() && s.encode_utf16().count() <= 4000)
        .map(str::to_string))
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
    ensure!(
        (200..300).contains(&answer.status),
        "Community request failed ({})",
        answer.status
    );
    Ok(answer.text)
}

async fn poll(state: &AppState, peko: &Arc<Principal>, root: &CommunityBinding) -> Result<()> {
    let manager = state.principal_manager();
    permitted(manager, peko, root).await?;
    let inbox: Inbox = serde_json::from_str(&call(root, "next", None).await?)?;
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
        return Ok(());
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
    if !reserve(local(peko)?, root, &event, chrono::Utc::now().timestamp()).await? {
        return Ok(());
    }
    let check = format!("{}/check", event.id);
    let validate = || async {
        call(root, &check, None).await?;
        permitted(manager, peko, root).await
    };
    validate().await?;
    let runs = state.streaming_runs();
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let watch = async {
        loop {
            tokio::time::sleep(INTERVAL).await;
            validate().await?;
        }
    };
    let answer = tokio::select! {
        result = drive(&turns, &runs, root, &event, cancel.clone()) => result?,
        result = watch => return result,
        () = tokio::time::sleep(Duration::from_mins(10)) => return Ok(()),
    };
    if let Some(text) = answer {
        permitted(manager, peko, root).await?;
        call(
            root,
            &format!("{}/reply", event.id),
            Some(serde_json::json!({ "text": text })),
        )
        .await?;
    }
    Ok(())
}

pub(crate) fn start(state: AppState) -> tokio::task::JoinHandle<()> {
    let mut shutdown = state.subscribe_shutdown();
    tokio::spawn(async move {
        let mut jobs = Vec::<(CommunityBinding, tokio::task::JoinHandle<()>)>::new();
        loop {
            jobs.retain(|(_, job)| !job.is_finished());
            for peko in state.principal_manager().list_all().await {
                let Ok(roots) = permissions(&peko).await else {
                    continue;
                };
                for root in roots {
                    if jobs.iter().any(|(active, _)| *active == root) {
                        continue;
                    }
                    let state = state.clone();
                    let peko = peko.clone();
                    jobs.push((root.clone(), tokio::spawn(async move {
                        if let Err(error) = poll(&state, &peko, &root).await {
                            tracing::debug!(community = %root.community_id, %error, "Community poll skipped");
                        }
                    })));
                }
            }
            tokio::select! {
                _ = shutdown.recv() => break,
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
            post.author = format!("visitor{}", i / 6);
            assert!(reserve(dir.clone(), &space, &post, 1).await.unwrap());
            assert!(!reserve(dir.clone(), &space, &post, 1).await.unwrap());
            if i == 5 {
                let mut extra = event("extra");
                extra.author.clone_from(&post.author);
                assert!(!reserve(dir.clone(), &space, &extra, 1).await.unwrap());
            }
        }
        assert!(!reserve(dir.clone(), &space, &event("extra"), 1)
            .await
            .unwrap());
        assert!(reserve(dir.clone(), &root(), &post, 1).await.unwrap());
        assert!(reserve(dir, &space, &event("later"), 3601).await.unwrap());
    }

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
        let store = Arc::new(ChannelStore::new(ChannelConfig {
            runtime_dir: tmp.path().join("runtime"),
            shared_dir: None,
        }));
        // Use the daemon’s channel registry for the local-to-Hub identity check.
        let tunnel_port = Arc::new(crate::tunnel::TunnelChannelPort::new(Arc::clone(&store)));

        let port: Arc<dyn ChannelPort> = tunnel_port;
        let tooling = crate::tools::runtime::ToolingRuntime::standalone();
        tooling.services().set_channel_port(Arc::clone(&port));
        let resolver = crate::common::paths::PathResolver::with_dirs(
            tmp.path().join("config"),
            tmp.path().join("data"),
            tmp.path().join("cache"),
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
                resolver,
                Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_resolver(llm.clone())
            .with_tooling(Arc::clone(&tooling))
            .with_channel_port(Arc::clone(&port)),
        );
        let mut config = config("ada");
        config.identity.description = Some("private_identity_marker".into());
        config.exposure = peko_auth::Exposure::Public;
        let peko = manager.create(config).await.unwrap();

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
        tokio::fs::remove_file(&path).await.unwrap();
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
               "id":Uuid::new_v4(),"kind":"mention","text":"alpha_private","author":"helper","sequence":1 }
        })).unwrap();
        let first = sample.event.unwrap();
        let again = Event {
            channel_id: first.channel_id,
            sequence: 2,
            ..event("more")
        };
        for (space, post) in [(&a, first), (&b, event("beta_private")), (&a, again)] {
            adapter.queue_text("Sure thing.");
            let reply = drive(&turns, &runs, space, &post, CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(reply.as_deref(), Some("Sure thing."));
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
    }
}
