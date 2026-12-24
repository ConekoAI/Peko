use super::*;
use crate::tools::runtime::ToolingRuntime;
use peko_channel::{Binding, ChannelConfig, ChannelStore};
use peko_tools_core::{Compartment, Origin, Trust};

struct Fixture {
    _temp: tempfile::TempDir,
    /// Holds the services the tools reach through a weak handle.
    _tooling: Arc<ToolingRuntime>,
    port: Arc<dyn ChannelPort>,
    tool: ChannelTool,
    contacts: super::super::contacts::ContactsTool,
    caller: Arc<Principal>,
    friend: Arc<Principal>,
    stranger: Arc<Principal>,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let paths = crate::common::paths::PathResolver::with_dirs(
            temp.path().join("config"),
            temp.path().join("data"),
            temp.path().join("cache"),
        );
        let tooling = ToolingRuntime::standalone();
        let store = Arc::new(ChannelStore::new(ChannelConfig {
            runtime_dir: temp.path().join("runtime"),
            shared_dir: None,
        }));
        let tunnel_port = Arc::new(crate::tunnel::TunnelChannelPort::new(store));
        let port: Arc<dyn ChannelPort> = tunnel_port.clone();
        tooling.services().set_channel_port(tunnel_port.clone());
        let vault = Arc::new(crate::common::vault::Vault::for_test(
            temp.path(),
            "channel-tool-test-passphrase",
        ));
        let manager = Arc::new(
            PrincipalManager::with_path_resolver(
                paths,
                Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
                Arc::new(crate::principal::DefaultPrincipalRouterFactory),
                crate::async_exec::executor::standalone_inbox_registry(),
            )
            .with_identity_vault(vault)
            .with_tooling(tooling.clone())
            .with_channel_port(Arc::clone(&port)),
        );
        let mut principals = Vec::new();
        for name in ["caller", "friend", "stranger"] {
            let principal = manager
                .create(serde_json::from_value(json!({ "name": name })).unwrap())
                .await
                .unwrap();
            principals.push(principal);
        }
        tooling
            .services()
            .set_cross_runtime_a2a_ctx(Arc::new(CrossRuntimeA2aCtx {
                directory: Arc::new(crate::tunnel::local_directory::OfflineDirectory),
                caller_runtime_id: "local-runtime".into(),
                principal_manager: manager,
                channel_port: tunnel_port,
            }));
        let services = Arc::downgrade(tooling.services());
        let stranger = principals.pop().unwrap();
        let friend = principals.pop().unwrap();
        let caller = principals.pop().unwrap();
        Self {
            _temp: temp,
            _tooling: tooling,
            tool: ChannelTool::new(Arc::clone(&port), services.clone()),
            contacts: super::super::contacts::ContactsTool::new(Arc::clone(&port), services),
            port,
            caller,
            friend,
            stranger,
        }
    }

    fn owner_ctx(&self) -> ToolContext {
        let mut ctx =
            ToolContext::default_for_tool(CHANNEL_TOOL_NAME).with_acting_for(ActingFor::runtime());
        ctx.principal_id = Some(self.caller.id.0.clone());
        ctx
    }

    fn guest_ctx(&self, channel: &ChannelId, trust: Trust) -> ToolContext {
        let mut ctx = ToolContext::default_for_tool(CHANNEL_TOOL_NAME).with_acting_for(ActingFor {
            origin_actor: None,
            actor: "user:hub:guest".into(),
            name: None,
            trust,
            compartment: Compartment::Conversation {
                channel: channel.as_str().into(),
            },
            origin: Origin::Ingress { channel: None },
            owner_request: false,
        });
        ctx.principal_id = Some(self.caller.id.0.clone());
        ctx
    }

    async fn call(&self, params: Value) -> anyhow::Result<Value> {
        self.tool
            .execute_with_context(params, &self.owner_ctx())
            .await
    }

    async fn address(&self, principal: &Principal) -> String {
        self.port
            .actor_info(&ActorRef::from(&principal.id))
            .await
            .address
    }

    async fn owner_address(&self) -> String {
        let owner = self.caller.config.read().await.owner.clone();
        self.port.actor_info(&owner).await.address
    }

    /// The owner's run learns `principal` into the caller's contacts.
    async fn learn(&self, principal: &Principal) {
        let mut ctx = self.owner_ctx();
        ctx.tool_name = "Contacts".into();
        self.contacts
            .execute_with_context(
                json!({"action": "resolve", "reference": self.address(principal).await}),
                &ctx,
            )
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn the_owner_creates_a_group_with_its_owner_and_contacts() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    let owner = fx.owner_address().await;
    let friend = fx.address(&fx.friend).await;

    let created = fx
        .call(
            json!({"action": "create", "name": "launch", "slug": "launch",
            "members": [owner, friend]}),
        )
        .await
        .unwrap();
    assert_eq!(created["channel"], "group:launch");
    assert_eq!(created["invited"], json!([owner, friend]));

    let channel = ChannelId::for_group("launch");
    let members = fx.port.list_members(&channel).await.unwrap();
    assert_eq!(members.len(), 3, "{members:?}");
    // The creator's group session is provisioned and bound (D2).
    let binding = fx
        .port
        .binding_for(&channel, &fx.caller.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding.wake, WakePolicy::Mention);

    let info = fx
        .call(json!({"action": "info", "channel": "group:launch"}))
        .await
        .unwrap();
    assert_eq!(info["kind"], "group");
    assert_eq!(info["creator"], fx.address(&fx.caller).await);
    assert_eq!(info["participants"].as_array().unwrap().len(), 3);
    assert_eq!(info["you"]["wake"], "mention");
    assert_eq!(info["you"]["session"], binding.session);
}

#[tokio::test]
async fn invitees_are_the_owner_and_learned_principals_only() {
    let fx = Fixture::new().await;
    fx.call(json!({"action": "create", "name": "team", "slug": "team"}))
        .await
        .unwrap();

    let stranger = fx.address(&fx.stranger).await;
    let err = fx
        .call(json!({"action": "invite", "channel": "group:team", "actor": stranger}))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not in your contacts"), "{err}");

    let err = fx
        .call(json!({"action": "invite", "channel": "group:team", "actor": "user:local:someone"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("only its owner"), "{err}");

    fx.learn(&fx.stranger).await;
    let invited = fx
        .call(json!({"action": "invite", "channel": "group:team", "actor": stranger}))
        .await
        .unwrap();
    assert_eq!(invited["invited"], json!([stranger]));
}

#[tokio::test]
async fn wake_and_leave_change_only_the_callers_membership() {
    let fx = Fixture::new().await;
    fx.call(json!({"action": "create", "name": "ops", "slug": "ops"}))
        .await
        .unwrap();
    let channel = ChannelId::for_group("ops");

    let set = fx
        .call(json!({"action": "wake", "channel": "group:ops", "policy": "off"}))
        .await
        .unwrap();
    assert_eq!(set["wake"], "off");
    assert_eq!(
        fx.port
            .binding_for(&channel, &fx.caller.id)
            .await
            .unwrap()
            .map(|b: Binding| b.wake),
        Some(WakePolicy::Off)
    );

    fx.call(json!({"action": "leave", "channel": "group:ops"}))
        .await
        .unwrap();
    // The owner it was made for stays (ADR-082 + 2026-11-08 field test).
    let left: Vec<String> = futures::future::join_all(
        fx.port
            .list_members(&channel)
            .await
            .unwrap()
            .iter()
            .map(|m| fx.port.actor_info(m)),
    )
    .await
    .into_iter()
    .map(|info| info.address)
    .collect();
    assert_eq!(left, vec![fx.owner_address().await]);
    let err = fx
        .call(json!({"action": "info", "channel": "group:ops"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not a member"), "{err}");
}

#[tokio::test]
async fn a_dm_is_read_only_here() {
    let fx = Fixture::new().await;
    let dm = fx
        .port
        .ensure_dm(&fx.caller.id, &ActorRef::User("bob".into()), "/user-bob")
        .await
        .unwrap();
    let info = fx
        .call(json!({"action": "info", "channel": dm.as_str()}))
        .await
        .unwrap();
    assert_eq!(info["kind"], "dm");
    assert_eq!(info["you"]["wake"], "human");
    for params in [
        json!({"action": "leave", "channel": dm.as_str()}),
        json!({"action": "wake", "channel": dm.as_str(), "policy": "off"}),
        json!({"action": "invite", "channel": dm.as_str(), "actor": fx.owner_address().await}),
    ] {
        let err = fx.call(params).await.unwrap_err().to_string();
        assert!(err.contains("is a DM"), "{err}");
    }
}

/// D6: a non-owner run reaches only its own conversation's channel, and
/// its `info` never names the principal's session.
#[tokio::test]
async fn non_owner_runs_stay_in_their_conversation() {
    let fx = Fixture::new().await;
    for slug in ["here", "elsewhere"] {
        fx.call(json!({"action": "create", "name": slug, "slug": slug}))
            .await
            .unwrap();
    }
    let here = ChannelId::for_group("here");
    let ctx = fx.guest_ctx(&here, Trust::Untrusted);

    let err = fx
        .tool
        .execute_with_context(
            json!({"action": "info", "channel": "group:elsewhere"}),
            &ctx,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not found"), "{err}");

    let info = fx
        .tool
        .execute_with_context(json!({"action": "info", "channel": "group:here"}), &ctx)
        .await
        .unwrap();
    assert!(info["you"].get("session").is_none(), "{info}");

    fx.tool
        .execute_with_context(
            json!({"action": "wake", "channel": "group:here", "policy": "human"}),
            &ctx,
        )
        .await
        .unwrap();
    fx.tool
        .execute_with_context(json!({"action": "leave", "channel": "group:here"}), &ctx)
        .await
        .unwrap();
    let members = fx.port.list_members(&here).await.unwrap();
    assert_eq!(
        members.len(),
        1,
        "only the owner it was made for stays: {members:?}"
    );
}

/// ADR-128 D5: giving a peko the seeded `chair` role in a group also
/// makes it take people's posts that address no one; `info` shows how
/// many wakes by other pekos it has spent there (D2).
#[tokio::test]
async fn the_chair_role_takes_unaddressed_posts_and_info_shows_the_wake_limit() {
    let fx = Fixture::new().await;
    fx.call(json!({"action": "create", "name": "desk", "slug": "desk"}))
        .await
        .unwrap();
    let set = fx
        .call(json!({"action": "role", "channel": "group:desk", "role": "chair"}))
        .await
        .unwrap();
    assert_eq!(set["role"], "chair");
    assert_eq!(set["wake"], "human");
    let info = fx
        .call(json!({"action": "info", "channel": "group:desk"}))
        .await
        .unwrap();
    assert_eq!(info["you"]["wake"], "human");
    assert_eq!(
        info["you"]["wakes_by_pekos"],
        json!({"per_hour": "60", "per_day": "300", "spent_hour": 0, "spent_day": 0, "held": 0})
    );
}

/// ADR-087 D6: `role` sets the caller's binding role on a group or a DM,
/// refuses a role the principal does not have, and clears when omitted.
#[tokio::test]
async fn role_picks_a_conversation_role_on_either_kind() {
    let fx = Fixture::new().await;
    std::fs::write(
        fx.caller.workspace_path.join("roles").join("support.md"),
        "Help people with the product.\n",
    )
    .unwrap();
    fx.call(json!({"action": "create", "name": "desk", "slug": "desk"}))
        .await
        .unwrap();
    let set = fx
        .call(json!({"action": "role", "channel": "group:desk", "role": "support"}))
        .await
        .unwrap();
    assert_eq!(set["role"], "support");
    let info = fx
        .call(json!({"action": "info", "channel": "group:desk"}))
        .await
        .unwrap();
    assert_eq!(info["you"]["role"], "support");

    let err = fx
        .call(json!({"action": "role", "channel": "group:desk", "role": "wizard"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("no role wizard"), "{err}");

    let cleared = fx
        .call(json!({"action": "role", "channel": "group:desk"}))
        .await
        .unwrap();
    assert_eq!(cleared["role"], Value::Null);

    let dm = fx
        .port
        .ensure_dm(&fx.caller.id, &ActorRef::User("bob".into()), "/user-bob")
        .await
        .unwrap();
    fx.call(json!({"action": "role", "channel": dm.as_str(), "role": "conversation"}))
        .await
        .unwrap();
    assert_eq!(
        fx.port
            .binding_for(&dm, &fx.caller.id)
            .await
            .unwrap()
            .and_then(|b| b.role)
            .as_deref(),
        Some("conversation")
    );
}

impl Fixture {
    /// An owner run of `principal` (not the fixture's caller).
    fn owner_ctx_of(&self, principal: &Principal) -> ToolContext {
        let mut ctx =
            ToolContext::default_for_tool(CHANNEL_TOOL_NAME).with_acting_for(ActingFor::runtime());
        ctx.principal_id = Some(principal.id.0.clone());
        ctx
    }
}

#[tokio::test]
async fn the_owner_manages_a_group() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    let friend = fx.address(&fx.friend).await;
    let owner_of_friend = {
        let owner = fx.friend.config.read().await.owner.clone();
        fx.port.actor_info(&owner).await.address
    };
    fx.call(
        json!({"action": "create", "name": "crew", "slug": "crew", "members": [friend.clone()]}),
    )
    .await
    .unwrap();
    let as_friend = fx.owner_ctx_of(&fx.friend);

    // A member who is not the owner adds no one.
    let err = fx
        .tool
        .execute_with_context(
            json!({"action": "invite", "channel": "group:crew", "actor": owner_of_friend}),
            &as_friend,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Only the group's owner"), "{err}");
}

#[tokio::test]
async fn the_owner_removes_members() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    fx.learn(&fx.stranger).await;
    let friend = fx.address(&fx.friend).await;
    let stranger = fx.address(&fx.stranger).await;
    let owner = fx.address(&fx.caller).await;
    fx.call(json!({"action": "create", "name": "crew", "slug": "crew",
        "members": [friend.clone(), stranger.clone()]}))
        .await
        .unwrap();
    let channel = ChannelId::for_group("crew");
    let as_friend = fx.owner_ctx_of(&fx.friend);
    let remove = |actor: &str| json!({"action": "remove", "channel": "group:crew", "actor": actor});
    let members = || async {
        let mut out = Vec::new();
        for m in fx.port.list_members(&channel).await.unwrap() {
            out.push(fx.port.actor_info(&m).await.address);
        }
        out
    };

    // A member who is not the owner removes no one.
    let err = fx
        .tool
        .execute_with_context(remove(&stranger), &as_friend)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Only the group's owner"), "{err}");

    let out = fx.call(remove(&stranger)).await.unwrap();
    assert_eq!(out["removed"], stranger);
    assert!(!members().await.contains(&stranger));
    let events = fx
        .port
        .peek(&channel, &peko_channel::Checkpoint::default())
        .await
        .unwrap();
    assert!(matches!(
        events.last(),
        Some(peko_protocol::channel::ChannelEvent::MemberLeft { member, .. })
            if member.contains(&fx.stranger.id.0)
    ));
    // Not a member any more: removing again says so.
    let err = fx.call(remove(&stranger)).await.unwrap_err().to_string();
    assert!(err.contains("not a member"), "{err}");

    // Nobody removes the owner, or themself.
    let err = fx
        .tool
        .execute_with_context(remove(&owner), &as_friend)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("owner"), "{err}");
    let err = fx
        .tool
        .execute_with_context(remove(&friend), &as_friend)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("owner"), "{err}");
}

/// ADR-133 D11: a visitor's run never removes anyone, not even as a
/// request for the owner; other owner actions with `ask_owner` go to them.
#[tokio::test]
async fn a_visitors_run_never_removes_a_member() {
    let fx = Fixture::new().await;
    fx.call(json!({"action": "create", "name": "crew", "slug": "crew"}))
        .await
        .unwrap();
    let channel = ChannelId::for_group("crew");
    let stamp = fx.guest_ctx(&channel, Trust::Untrusted).acting_for();
    let remove = json!({"action": "remove", "channel": "group:crew", "actor": "x"});
    for ask_owner in [false, true] {
        let reason =
            crate::security::floor::action_refusal(&stamp, CHANNEL_TOOL_NAME, &remove, ask_owner)
                .expect("refused");
        assert!(reason.contains("Removing someone"), "{reason}");
    }
    assert!(crate::security::floor::channel_owner_action(CHANNEL_TOOL_NAME, &remove).is_some());
}

/// ADR-101: a group's board through `Channel board`: an item is added,
/// claimed, refused to another member, updated with a default check-in,
/// shown by `info`, and a DM has none.
#[tokio::test]
async fn the_board_is_changed_and_read_through_the_tool() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    let friend = fx.address(&fx.friend).await;
    fx.call(json!({"action": "create", "name": "stats", "slug": "stats", "members": [friend]}))
        .await
        .unwrap();
    let group = "group:stats";
    let added = fx
        .call(
            json!({"action": "board", "channel": group, "op": "add", "title": "run the tests",
            "for": "friend"}),
        )
        .await
        .unwrap();
    let item = added["item"]["id"].as_str().unwrap().to_string();
    assert_eq!(item.len(), peko_channel::board::SHORT_ID_CHARS, "{added}");
    assert_eq!(added["item"]["for"], json!(friend), "{added}");

    let claimed = fx
        .call(json!({"action": "board", "channel": group, "op": "claim", "item": item}))
        .await
        .unwrap();
    assert_eq!(claimed["item"]["state"], "doing", "{claimed}");

    // The friend, asked for the same work at the same time, adds its own
    // item: the reply shows the one already there.
    let dup = fx
        .tool
        .execute_with_context(
            json!({"action": "board", "channel": group, "op": "add",
                "title": "Run the tests"}),
            &fx.owner_ctx_of(&fx.friend),
        )
        .await
        .unwrap();
    assert_eq!(dup["similar"][0]["id"], json!(item), "{dup}");
    assert!(dup["note"].as_str().unwrap().contains("same work"), "{dup}");
    assert!(claimed.get("similar").is_none(), "{claimed}");

    // The friend sees it held.
    let err = fx
        .tool
        .execute_with_context(
            json!({"action": "board", "channel": group, "op": "claim", "item": item}),
            &fx.owner_ctx_of(&fx.friend),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("already claimed"), "{err}");

    let blocked = fx
        .call(
            json!({"action": "board", "channel": group, "op": "update", "item": item,
            "state": "blocked", "note": "waiting on the fixture"}),
        )
        .await
        .unwrap();
    assert_eq!(blocked["item"]["state"], "blocked", "{blocked}");
    assert!(
        blocked["item"]["check_at"].is_string(),
        "a default check-in: {blocked}"
    );

    let info = fx
        .call(json!({"action": "info", "channel": group}))
        .await
        .unwrap();
    assert_eq!(info["board"][0]["title"], "run the tests", "{info}");
    assert!(info.get("history").is_none(), "{info}");

    // The post's readable line was written from the op.
    let events = fx
        .port
        .peek(
            &ChannelId::for_group("stats"),
            &peko_channel::Checkpoint::zero(),
        )
        .await
        .unwrap();
    assert!(
        events.iter().any(|ev| matches!(ev,
            peko_channel::ChannelEvent::Posted { text, board: Some(_), .. }
                if text.contains("took “run the tests”"))),
        "{events:?}"
    );

    // Finishing an item asks for the follow-up nobody holds.
    let done = fx
        .call(
            json!({"action": "board", "channel": group, "op": "update", "item": item,
            "state": "done", "note": "4 tests, 1 failed"}),
        )
        .await
        .unwrap();
    assert!(
        done["note"].as_str().unwrap().contains("Follow-up"),
        "{done}"
    );

    let dm = fx
        .port
        .ensure_dm(&fx.caller.id, &ActorRef::User("bob".into()), "/user-bob")
        .await
        .unwrap();
    let err = fx
        .call(json!({"action": "board", "channel": dm.as_str(), "op": "add", "title": "x"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("boards are for groups"), "{err}");
}

/// People and pekos are named the way Contacts names them, or as `owner`;
/// when one cannot be resolved, no group is made.
#[tokio::test]
async fn a_group_is_made_with_members_by_name() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    let owner = fx.owner_address().await;
    let friend = fx.address(&fx.friend).await;
    crate::security::owners::register(
        &fx.caller.id.0,
        &fx.caller.config.read().await.owner.clone(),
    );

    let err = fx
        .call(
            json!({"action": "create", "name": "launch", "slug": "launch",
            "members": ["friend", "nobody"]}),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.starts_with("Channel: create: nothing was created. "),
        "{err}"
    );
    assert!(err.contains("nobody"), "{err}");
    let channel = ChannelId::for_group("launch");
    assert!(fx.port.list_members(&channel).await.is_err(), "not created");

    let created = fx
        .call(
            json!({"action": "create", "name": "launch", "slug": "launch",
            "members": ["owner", "@friend"]}),
        )
        .await
        .unwrap();
    assert_eq!(created["invited"], json!([owner, friend]));
    assert!(created.get("not_invited").is_none(), "{created}");
}

/// `invite` takes `members` as `create` does; without anyone to add it
/// says so.
#[tokio::test]
async fn invite_adds_several_by_name() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    fx.learn(&fx.stranger).await;
    fx.call(json!({"action": "create", "name": "team", "slug": "team"}))
        .await
        .unwrap();
    let invited = fx
        .call(json!({"action": "invite", "channel": "group:team",
            "members": ["friend", "stranger"]}))
        .await
        .unwrap();
    assert_eq!(
        invited["invited"],
        json!([fx.address(&fx.friend).await, fx.address(&fx.stranger).await])
    );
    let err = fx
        .call(json!({"action": "invite", "channel": "group:team"}))
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("name who to add in `members`"), "{err}");
}

/// A member is removed by name; the name is looked up in the group, not
/// among everyone the peko knows.
#[tokio::test]
async fn remove_looks_a_name_up_in_the_group() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    fx.learn(&fx.stranger).await;
    fx.call(json!({"action": "create", "name": "crew", "slug": "crew",
        "members": ["friend"]}))
        .await
        .unwrap();
    let remove = |actor: &str| json!({"action": "remove", "channel": "group:crew", "actor": actor});
    let err = fx.call(remove("stranger")).await.unwrap_err().to_string();
    assert!(
        err.contains("no member of group:crew is called stranger"),
        "{err}"
    );
    let out = fx.call(remove("@friend")).await.unwrap();
    assert_eq!(out["removed"], fx.address(&fx.friend).await);
}

/// An item added with a check-in, or as `doing`, is the caller's at once;
/// what an add cannot carry is refused before anything is posted.
#[tokio::test]
async fn an_item_can_be_added_and_taken_in_one_call() {
    let fx = Fixture::new().await;
    fx.learn(&fx.friend).await;
    fx.call(json!({"action": "create", "name": "stats", "slug": "stats",
        "members": ["friend"]}))
        .await
        .unwrap();
    let board = |more: Value| {
        let mut call = json!({"action": "board", "channel": "group:stats", "op": "add"});
        for (key, value) in more.as_object().unwrap() {
            call[key] = value.clone();
        }
        call
    };
    let me = fx.address(&fx.caller).await;

    // A length and a local date and time are both a check-in.
    let tomorrow = (chrono::Local::now() + chrono::Duration::days(1))
        .format("%Y-%m-%dT09:00")
        .to_string();
    for (title, check_at) in [("one", "90m"), ("two", tomorrow.as_str())] {
        let added = fx
            .call(board(json!({"title": title, "check_at": check_at})))
            .await
            .unwrap();
        assert_eq!(added["item"]["state"], "doing", "{added}");
        assert_eq!(added["item"]["claimant"], json!(me), "{added}");
        assert!(added["item"]["check_at"].is_string(), "{added}");
    }
    let doing = fx
        .call(board(json!({"title": "three", "state": "doing"})))
        .await
        .unwrap();
    assert_eq!(doing["item"]["claimant"], json!(me), "{doing}");

    let events = || async {
        fx.port
            .peek(
                &ChannelId::for_group("stats"),
                &peko_channel::Checkpoint::zero(),
            )
            .await
            .unwrap()
            .len()
    };
    let before = events().await;
    for (call, expected) in [
        (
            json!({"title": "x", "for": "friend", "check_at": "90m"}),
            "someone else",
        ),
        (json!({"title": "x", "state": "blocked"}), "`update` sets"),
        (json!({"title": "x", "note": "soon"}), "goes with `update`"),
        (json!({"title": "x", "check_at": "1m"}), "10 minutes"),
        (json!({"title": "x", "check_at": "9m"}), "10 minutes"),
        (json!({"title": "x".repeat(130)}), "130"),
    ] {
        let err = fx.call(board(call.clone())).await.unwrap_err().to_string();
        assert!(err.contains(expected), "{call}: {err}");
        assert!(!err.contains("adapter"), "{err}");
    }
    assert_eq!(events().await, before, "nothing was posted");

    // Whoever holds an item is named, with their address.
    let held = fx
        .tool
        .execute_with_context(
            json!({"action": "board", "channel": "group:stats", "op": "claim",
                "item": doing["item"]["id"]}),
            &fx.owner_ctx_of(&fx.friend),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(held.contains(&format!("caller ({me})")), "{held}");
}

/// Records the calls put to the owner.
#[derive(Default)]
struct Asked(std::sync::Mutex<Vec<Value>>);

#[async_trait]
impl crate::security::judge::PolicyGate for Asked {
    async fn review(
        &self,
        _call: &crate::security::judge::GatedCall,
    ) -> crate::security::judge::Verdict {
        crate::security::judge::Verdict::AskOwner("asked".into())
    }
    async fn ask_owner(
        &self,
        call: &crate::security::judge::GatedCall,
        _reason: &str,
    ) -> anyhow::Result<String> {
        self.0.lock().unwrap().push(call.params.clone());
        Ok("apr_test".into())
    }
    async fn is_approved_replay(&self, _call: &crate::security::judge::GatedCall) -> bool {
        false
    }
}

/// A name is looked up, and whoever it finds remembered, only for a call
/// the owner's rules let through. The owner is then asked about addresses.
#[tokio::test]
async fn names_are_looked_up_once_the_rules_let_the_call_through() {
    let fx = Fixture::new().await;
    let workspace = fx._temp.path().join("caller-ws");
    std::fs::create_dir_all(&workspace).unwrap();
    let rules = |text: &str| std::fs::write(workspace.join("ACCESS.toml"), text).unwrap();
    let dispatcher = fx._tooling.dispatcher();
    dispatcher.bind_workspace(fx.caller.id.clone(), workspace.clone());
    let ledger = fx._temp.path().join("caller-ledger");
    dispatcher.bind_ledger(&fx.caller.id, &ledger).unwrap();
    let asked = Arc::new(Asked::default());
    dispatcher.set_policy_gate(asked.clone());
    fx._tooling
        .catalog()
        .register_system(
            Arc::new(ChannelTool::new(
                Arc::clone(&fx.port),
                Arc::downgrade(fx._tooling.services()),
            )),
            crate::tools::metadata::ToolSource::BuiltIn,
        )
        .await;
    let send = |params: Value, ctx: ToolContext| async move {
        let mut call = peko_engine::ToolCallSpec::new("Channel", params);
        call.principal_id = ctx.principal_id;
        call.acting_for = ctx.acting_for;
        dispatcher.execute(call).await.unwrap()
    };
    let known = || {
        crate::principal::contacts::ContactBook::of(&fx.caller)
            .list()
            .unwrap()
            .len()
    };
    let create = json!({"action": "create", "name": "x", "slug": "x", "members": ["friend"]});

    rules("version = 2\n[owner.cells]\n\"Channel:create\" = \"deny\"\n");
    let (text, _, success) = send(create.clone(), fx.owner_ctx()).await;
    assert!(!success && text.contains("is turned off"), "{text}");
    assert_eq!(known(), 0, "a refused call remembers no one");

    rules("version = 2\n");
    let (text, made, success) = send(create, fx.owner_ctx()).await;
    assert!(success, "{text}");
    let friend = fx.address(&fx.friend).await;
    assert!(
        made["invited"].as_array().unwrap().contains(&json!(friend)),
        "{made}"
    );
    assert_eq!(known(), 1);
    let calls = crate::security::ledger::read::load_calls(&ledger, None).unwrap();
    assert_eq!(calls.len(), 2, "both calls are in the ledger");

    rules("[visitors]\ntools = [\"Channel\"]\nask_owner = true\n");
    let owner = fx.caller.config.read().await.owner.clone();
    crate::security::owners::register(&fx.caller.id.0, &owner);
    let guest = fx.guest_ctx(&ChannelId::for_group("x"), Trust::Untrusted);
    let invite = json!({"action": "invite", "channel": "group:x", "members": ["owner", "@friend"]});
    let (text, waiting, _) = send(invite, guest).await;
    assert_eq!(waiting["pending_approval"], "apr_test", "{text}");
    let asked = asked.0.lock().unwrap();
    assert_eq!(asked[0]["members"][1], json!(friend), "{asked:?}");
    assert!(
        asked[0]["members"][0]
            .as_str()
            .unwrap()
            .starts_with("user:"),
        "{asked:?}"
    );
}

/// The shortest check-in the schema names is taken by every op.
#[tokio::test]
async fn ten_minutes_is_a_check_in() {
    let fx = Fixture::new().await;
    fx.call(json!({"action": "create", "name": "stats", "slug": "stats"}))
        .await
        .unwrap();
    let me = fx.address(&fx.caller).await;
    let board = |more: Value| {
        let mut call = json!({"action": "board", "channel": "group:stats", "check_at": "10m"});
        call.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        call
    };
    let added = fx
        .call(board(json!({"op": "add", "title": "one"})))
        .await
        .unwrap();
    assert_eq!(added["item"]["claimant"], json!(me), "{added}");
    let item = added["item"]["id"].clone();
    for op in [
        json!({"op": "claim", "item": item}),
        json!({"op": "update", "item": item, "state": "doing"}),
    ] {
        let done = fx.call(board(op.clone())).await.unwrap();
        assert!(done["item"]["check_at"].is_string(), "{op}: {done}");
    }
}
