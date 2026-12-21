//! Opt-in half of the Hub's community pilot test. The other half runs a
//! disposable HTTP Hub and supplies its synthetic computer identity.
use super::*;
use crate::tunnel::{hub_call, registration, PekoHubCredential};
use peko_providers::{InMemorySecretStore, LlmResolver, ModelCatalog};
use std::io::Write;

#[path = "../../../../tests/common/real_llm.rs"]
mod real_llm;

#[derive(Deserialize)]
struct Pilot {
    origin: String,
    account: String,
    did: String,
    key: [u8; 32],
    spaces: [Uuid; 2],
    peko: Uuid,
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "started by the isolated PekoHub community benchmark"]
#[serial_test::serial]
async fn hosted_pilot() -> Result<()> {
    let setup: Pilot = serde_json::from_str(&std::env::var("PEKO_COMMUNITY_PILOT")?)?;
    ensure!(setup
        .origin
        .strip_prefix("http://127.0.0.1:")
        .is_some_and(|port| port.parse::<u16>().is_ok()));
    let tmp = tempfile::tempdir()?;
    let _restore = PekoHome(std::env::var_os("PEKO_HOME"));
    std::env::set_var("PEKO_HOME", tmp.path());
    peko_identity::init_test_env();
    let catalog = tmp.path().join("models.toml");
    let (resolver, mock, model) = if std::env::var("PEKO_PILOT_TRACK").as_deref() == Ok("live") {
        let real = real_llm::RealLlm::from_env()
            .ok_or_else(|| anyhow::anyhow!(real_llm::RealLlm::missing_env()))?;
        let catalog = ModelCatalog::load_or_init(&catalog).await?;
        let mut entry = real.catalog_entry();
        entry.max_output_tokens = Some(256);
        catalog.upsert(entry).await?;
        (
            Arc::new(
                LlmResolver::new(catalog, Arc::new(InMemorySecretStore::default()))
                    .with_env_bootstrap(),
            ),
            None,
            real_llm::REAL_LLM_MODEL_ID,
        )
    } else {
        let (llm, adapter) = LlmResolver::mock(peko_providers::MockAdapter::new(), catalog).await;
        (llm, Some(adapter), "mock")
    };
    let (manager, peko, port, paths) = fixture(tmp.path(), resolver, model).await;
    let actors = registration::actor_store(&paths);
    actors.ensure_local_user(&setup.did).await?;
    actors.link_local_user(&setup.did, &setup.account).await?;
    PekoHubCredential {
        url: format!("{}/v1/tunnel", setup.origin.replacen("http:", "ws:", 1)),
        runtime_id: String::new(),
        tls: None,
    }
    .save_to_file(&paths.pekohub_config())?;
    hub_call::install(Arc::new(hub_call::HubCaller::new(
        paths,
        setup.did,
        Arc::new(ed25519_dalek::SigningKey::from_bytes(&setup.key)),
    )));
    port.register_actor(
        &ActorRef::from(&peko.id),
        Some(&setup.peko.to_string()),
        None,
        None,
        Some("ada"),
        peko_channel::Registration::Public,
    )
    .await?;
    let runs = StreamingRuns::default();
    let roots = setup.spaces.map(|community_id| CommunityBinding {
        hub: setup.origin.clone(),
        community_id,
        peko_id: setup.peko,
        channel_id: None,
    });
    let decide = |enabled| {
        Some(HostingChange {
            peko_id: setup.peko,
            enabled,
            invite: None,
        })
    };
    for root in &roots {
        let (_, rows) = hosting(&manager, &root.hub, root.community_id, None).await?;
        // The pilot's Hub brought it in; this computer has not chosen yet.
        ensure!(rows.len() == 1 && rows[0].member && !rows[0].enabled);
        hosting(&manager, &root.hub, root.community_id, decide(true)).await?;
        poll(&manager, &runs, &peko, root, None).await?;
    }
    let turns = manager
        .peer_child_turns_for(&peko)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let counts = || async {
        let rows = turns
            .session_manager()
            .write()
            .await
            .list_all_sessions(false)
            .await
            .unwrap();
        rows.iter().filter(|row| row.community.is_some()).count()
    };
    ensure!(counts().await == 2);
    println!("PILOT ready");
    std::io::stdout().flush()?;
    for line in std::io::stdin().lines().take(16) {
        let line = line?;
        if line == "stop" {
            break;
        }
        let (index, answer) = line.split_once(' ').unwrap_or((&line, ""));
        let root = &roots[index.parse::<usize>()?];
        if let Some(adapter) = mock.as_ref().filter(|_| !answer.is_empty()) {
            adapter.queue_text(answer);
        }
        let start = std::time::Instant::now();
        poll(&manager, &runs, &peko, root, None).await?;
        println!("PILOT {} {}", start.elapsed().as_millis(), counts().await);
        std::io::stdout().flush()?;
    }
    for root in &roots {
        hosting(&manager, &root.hub, root.community_id, decide(false)).await?;
        ensure!(poll(&manager, &runs, &peko, root, None).await.is_err());
    }
    ensure!(permissions(&peko).await?.is_empty());
    Ok(())
}
