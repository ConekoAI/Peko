//! The tunnel wire contract with PekoHub, as a golden fixture.
//!
//! `fixtures/tunnel_messages.json` holds one sample of every
//! [`TunnelMessage`] (one per channel-event kind for channel envelopes),
//! serialized by the real types, with every optional field set so its
//! name is on the wire. PekoHub's CI type-checks each sample against its
//! own `TunnelMessage` type, so a field one side renames, adds, or drops
//! fails there instead of in production.
//!
//! Adding a variant fails to compile in [`variant`] until it is named
//! there and given a sample here. Regenerate the fixture with
//! `UPDATE_TUNNEL_FIXTURE=1 cargo test -p peko --lib tunnel::contract`.

use super::protocol::{
    AccountDm, AccountGroup, AccountPersonDm, AvatarPutPayload, AvatarPutRejectedPayload, DmBlock,
    DmRoute, ExposureUpdatePayload, InstanceAnnouncePayload, InstanceDeregisterPayload,
    InstanceExposure, InstanceHeartbeatPayload, InstanceListPayload, InstanceStatus, InstanceType,
    PekoApproval, PekoModel, RuntimeKeyEntry, StatusUpdatePayload, TunnelMessage, VisitorCounts,
};
use peko_protocol::channel::{
    Attachment, ChannelEvent, ChannelId, ConversationKind, InitialMember,
};

/// A roster link as PekoHub stores one (ADR-150 D7).
fn roster_link() -> peko_protocol::channel::RosterLink {
    peko_protocol::channel::RosterLink {
        by: format!("user:hub:{ACCOUNT}"),
        device: Some(RUNTIME_A.into()),
        signed: "signer-signed-link".into(),
    }
}

const FIXTURE: &str = include_str!("fixtures/tunnel_messages.json");
const FIXTURE_PATH: &str = "src/tunnel/fixtures/tunnel_messages.json";

/// Every variant's wire tag. The exhaustive match is the point: a new
/// variant does not compile until it is listed, and the test then
/// requires a sample of it.
fn variant(message: &TunnelMessage) -> &'static str {
    match message {
        TunnelMessage::RuntimeHello { .. } => "runtime_hello",
        TunnelMessage::TunnelChallenge { .. } => "tunnel_challenge",
        TunnelMessage::TunnelChallengeAck { .. } => "tunnel_challenge_ack",
        TunnelMessage::TunnelReady { .. } => "tunnel_ready",
        TunnelMessage::Heartbeat { .. } => "heartbeat",
        TunnelMessage::HeartbeatAck { .. } => "heartbeat_ack",
        TunnelMessage::Disconnect { .. } => "disconnect",
        TunnelMessage::ProxiedRequest { .. } => "proxied_request",
        TunnelMessage::ProxiedResponse { .. } => "proxied_response",
        TunnelMessage::StreamChunk { .. } => "stream_chunk",
        TunnelMessage::StreamEnd { .. } => "stream_end",
        TunnelMessage::StreamIteration { .. } => "stream_iteration",
        TunnelMessage::PrincipalRegistrationRejected { .. } => "principal_registration_rejected",
        TunnelMessage::PrincipalRegistered { .. } => "principal_registered",
        TunnelMessage::PrincipalUnlinked { .. } => "principal_unlinked",
        TunnelMessage::PeerRuntimeOnline { .. } => "peer_runtime_online",
        TunnelMessage::PrincipalTransfer { .. } => "principal_transfer",
        TunnelMessage::PrincipalTransferRejected { .. } => "principal_transfer_rejected",
        TunnelMessage::PrincipalTransferOffered { .. } => "principal_transfer_offered",
        TunnelMessage::PrincipalOwnerChanged { .. } => "principal_owner_changed",
        TunnelMessage::SavedSearchMatches { .. } => "saved_search_matches",
        TunnelMessage::SavedSearchMatchesAck { .. } => "saved_search_matches_ack",
        TunnelMessage::InstanceDeregister { .. } => "instance_deregister",
        TunnelMessage::InstanceList { .. } => "instance_list",
        TunnelMessage::InstanceAnnounce { .. } => "instance_announce",
        TunnelMessage::InstanceHeartbeat { .. } => "instance_heartbeat",
        TunnelMessage::ExposureUpdate { .. } => "exposure_update",
        TunnelMessage::StatusUpdate { .. } => "status_update",
        TunnelMessage::TunnelChannelEvent { .. } => "tunnel_channel_event",
        TunnelMessage::TunnelChannelInvite { .. } => "tunnel_channel_invite",
        TunnelMessage::TunnelChannelHistoryRequest { .. } => "tunnel_channel_history_request",
        TunnelMessage::TunnelChannelHistory { .. } => "tunnel_channel_history",
        TunnelMessage::TunnelAttachmentRequest { .. } => "tunnel_attachment_request",
        TunnelMessage::TunnelAttachmentChunk { .. } => "tunnel_attachment_chunk",
        TunnelMessage::TunnelGroupInvitation { .. } => "tunnel_group_invitation",
        TunnelMessage::TunnelGroupJoin { .. } => "tunnel_group_join",
        TunnelMessage::TunnelGroupJoinRequest { .. } => "tunnel_group_join_request",
        TunnelMessage::TunnelAccountDmsRequest { .. } => "tunnel_account_dms_request",
        TunnelMessage::TunnelAccountDms { .. } => "tunnel_account_dms",
        TunnelMessage::TunnelPersonDmInvite { .. } => "tunnel_person_dm_invite",
        TunnelMessage::TunnelDmRoute { .. } => "tunnel_dm_route",
        TunnelMessage::TunnelPekoModelsRequest { .. } => "tunnel_peko_models_request",
        TunnelMessage::TunnelPekoModels { .. } => "tunnel_peko_models",
        TunnelMessage::TunnelPekoUsageRequest { .. } => "tunnel_peko_usage_request",
        TunnelMessage::TunnelPekoUsage { .. } => "tunnel_peko_usage",
        TunnelMessage::TunnelAvatarGet { .. } => "tunnel_avatar_get",
        TunnelMessage::TunnelAvatar { .. } => "tunnel_avatar",
        TunnelMessage::AvatarPut { .. } => "avatar_put",
        TunnelMessage::AvatarPutRejected { .. } => "avatar_put_rejected",
        TunnelMessage::TunnelPekoApprovalsRequest { .. } => "tunnel_peko_approvals_request",
        TunnelMessage::TunnelPekoApprovals { .. } => "tunnel_peko_approvals",
        TunnelMessage::TunnelPekoApprovalDecide { .. } => "tunnel_peko_approval_decide",
        TunnelMessage::TunnelPekoApprovalDecided { .. } => "tunnel_peko_approval_decided",
        TunnelMessage::TunnelPekoBrowserRequest { .. } => "tunnel_peko_browser_request",
        TunnelMessage::TunnelPekoBrowser { .. } => "tunnel_peko_browser",
        TunnelMessage::TunnelDirectAddresses { .. } => "tunnel_direct_addresses",
        TunnelMessage::TunnelChannelActivity { .. } => "tunnel_channel_activity",
        TunnelMessage::TunnelGroupHeads { .. } => "tunnel_group_heads",
        TunnelMessage::TunnelGroupPosts { .. } => "tunnel_group_posts",
        TunnelMessage::TunnelGroupRoster { .. } => "tunnel_group_roster",
        TunnelMessage::TunnelToolCall { .. } => "tunnel_tool_call",
        TunnelMessage::TunnelToolResult { .. } => "tunnel_tool_result",
        TunnelMessage::TunnelToolCancel { .. } => "tunnel_tool_cancel",
        TunnelMessage::TunnelLendingOffer { .. } => "tunnel_lending_offer",
        TunnelMessage::TunnelLendingAsk { .. } => "tunnel_lending_ask",
        TunnelMessage::TunnelLendingWithdraw { .. } => "tunnel_lending_withdraw",
        TunnelMessage::TunnelLendingReceipt { .. } => "tunnel_lending_receipt",
        TunnelMessage::TunnelDeviceRequest { .. } => "tunnel_device_request",
        TunnelMessage::TunnelDeviceResponse { .. } => "tunnel_device_response",
        TunnelMessage::TunnelDeviceEvent { .. } => "tunnel_device_event",
        TunnelMessage::TunnelDeviceGone { .. } => "tunnel_device_gone",
        TunnelMessage::TunnelDeviceNotify { .. } => "tunnel_device_notify",
        TunnelMessage::TunnelReadMark { .. } => "tunnel_read_mark",
        TunnelMessage::GroupRegister { .. } => "group_register",
        TunnelMessage::GroupRegistered { .. } => "group_registered",
        TunnelMessage::GroupRegisterRejected { .. } => "group_register_rejected",
        TunnelMessage::GroupRoster { .. } => "group_roster",
        TunnelMessage::AccountGroupsRequest { .. } => "account_groups_request",
        TunnelMessage::AccountGroups { .. } => "account_groups",
        TunnelMessage::GroupLookupRequest { .. } => "group_lookup_request",
        TunnelMessage::GroupLookup { .. } => "group_lookup",
        TunnelMessage::GroupChainPublish { .. } => "group_chain_publish",
        TunnelMessage::GroupChainPublished { .. } => "group_chain_published",
        TunnelMessage::GroupChainRejected { .. } => "group_chain_rejected",
        TunnelMessage::GroupChainRequest { .. } => "group_chain_request",
        TunnelMessage::GroupChain { .. } => "group_chain",
        TunnelMessage::GroupChainHead { .. } => "group_chain_head",
        TunnelMessage::GroupJoinAsk { .. } => "group_join_ask",
        TunnelMessage::GroupJoinAsked { .. } => "group_join_asked",
        TunnelMessage::RuntimeKeysRequest { .. } => "runtime_keys_request",
        TunnelMessage::RuntimeKeys { .. } => "runtime_keys",
        TunnelMessage::DeviceListRequest { .. } => "device_list_request",
        TunnelMessage::DeviceList { .. } => "device_list",
        TunnelMessage::DeviceListAppend { .. } => "device_list_append",
        TunnelMessage::DeviceListAppended { .. } => "device_list_appended",
        TunnelMessage::DeviceJoin { .. } => "device_join",
        TunnelMessage::DeviceStatusRequest { .. } => "device_status_request",
        TunnelMessage::DeviceStatus { .. } => "device_status",
        TunnelMessage::DeviceRemovalKeep { .. } => "device_removal_keep",
        TunnelMessage::DeviceRemovalKept { .. } => "device_removal_kept",
        TunnelMessage::DeviceListResetRequest { .. } => "device_list_reset_request",
        TunnelMessage::DeviceListResetStop { .. } => "device_list_reset_stop",
        TunnelMessage::DeviceListResetAnswer { .. } => "device_list_reset_answer",
        TunnelMessage::DeviceListReset { .. } => "device_list_reset",
    }
}

const ALL_VARIANTS: &[&str] = &[
    "runtime_hello",
    "tunnel_challenge",
    "tunnel_challenge_ack",
    "tunnel_ready",
    "heartbeat",
    "heartbeat_ack",
    "disconnect",
    "proxied_request",
    "proxied_response",
    "stream_chunk",
    "stream_end",
    "stream_iteration",
    "principal_registration_rejected",
    "principal_registered",
    "principal_unlinked",
    "peer_runtime_online",
    "principal_transfer",
    "principal_transfer_rejected",
    "principal_transfer_offered",
    "principal_owner_changed",
    "saved_search_matches",
    "saved_search_matches_ack",
    "instance_deregister",
    "instance_list",
    "instance_announce",
    "instance_heartbeat",
    "exposure_update",
    "status_update",
    "tunnel_channel_event",
    "tunnel_channel_invite",
    "tunnel_channel_history_request",
    "tunnel_channel_history",
    "tunnel_attachment_request",
    "tunnel_attachment_chunk",
    "tunnel_group_invitation",
    "tunnel_group_join",
    "tunnel_group_join_request",
    "tunnel_account_dms_request",
    "tunnel_account_dms",
    "tunnel_person_dm_invite",
    "tunnel_dm_route",
    "tunnel_peko_models_request",
    "tunnel_peko_models",
    "tunnel_peko_usage_request",
    "tunnel_peko_usage",
    "tunnel_avatar_get",
    "tunnel_avatar",
    "avatar_put",
    "avatar_put_rejected",
    "tunnel_peko_approvals_request",
    "tunnel_peko_approvals",
    "tunnel_peko_approval_decide",
    "tunnel_peko_approval_decided",
    "tunnel_peko_browser_request",
    "tunnel_peko_browser",
    "tunnel_direct_addresses",
    "tunnel_channel_activity",
    "tunnel_group_heads",
    "tunnel_group_posts",
    "tunnel_group_roster",
    "tunnel_tool_call",
    "tunnel_tool_result",
    "tunnel_tool_cancel",
    "tunnel_lending_offer",
    "tunnel_lending_ask",
    "tunnel_lending_withdraw",
    "tunnel_lending_receipt",
    "tunnel_device_request",
    "tunnel_device_response",
    "tunnel_device_event",
    "tunnel_device_gone",
    "tunnel_device_notify",
    "tunnel_read_mark",
    "group_register",
    "group_registered",
    "group_register_rejected",
    "group_roster",
    "account_groups_request",
    "account_groups",
    "group_lookup_request",
    "group_lookup",
    "group_chain_publish",
    "group_chain_published",
    "group_chain_rejected",
    "group_chain_request",
    "group_chain",
    "group_chain_head",
    "group_join_ask",
    "group_join_asked",
    "runtime_keys_request",
    "runtime_keys",
    "device_list_request",
    "device_list",
    "device_list_append",
    "device_list_appended",
    "device_join",
    "device_status_request",
    "device_status",
    "device_removal_keep",
    "device_removal_kept",
    "device_list_reset_request",
    "device_list_reset_stop",
    "device_list_reset_answer",
    "device_list_reset",
];

const RUNTIME_A: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const RUNTIME_B: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const HUB_ID: &str = "156f1a95-d977-4c4a-979e-8ed4848ae6eb";
const ACCOUNT: &str = "0b6c7a4e-1d2f-4a3b-8c9d-0e1f2a3b4c5d";
const DEVICE: &str = "dev_5f0c1c1e9a7b4f52a4f1c0de";

fn device_link() -> crate::security::device_list::Link {
    crate::security::device_list::Link {
        by: RUNTIME_A.into(),
        signed: "adding-device-signature".into(),
        joiner: Some("new-device-signature".into()),
    }
}

fn sample_usage() -> super::protocol::PekoUsage {
    let day = |d| {
        chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 12, d, 0, 0, 0)
            .single()
            .expect("a date")
    };
    super::protocol::PekoUsage {
        state: peko_quota::QuotaState {
            cost_usd: Some(1.25),
            input_tokens: 42_000,
            output_tokens: 3_100,
            request_count: 17,
            window_start: day(14),
            window_end: day(15),
            ..peko_quota::QuotaState::fresh(peko_quota::QuotaCycle::Daily, day(14))
        },
        config: peko_quota::QuotaConfig {
            budget_per_cycle: Some(5.0),
            ..peko_quota::QuotaConfig::default()
        },
    }
}

fn channel_envelope(event: ChannelEvent) -> TunnelMessage {
    TunnelMessage::TunnelChannelEvent {
        post_from: Some(peko_protocol::channel::PostFrom {
            device: RUNTIME_A.into(),
            n: 1,
        }),
        post_proof: Some("author-proof".into()),
        request_id: format!("evt-{}", event.kind()),
        source_runtime_id: RUNTIME_A.into(),
        recipient_runtime_id: RUNTIME_B.into(),
        source_principal_did: "did:key:z6MkPrincipal".into(),
        channel_id: "group:research".into(),
        event,
        signature: "runtime-signature".into(),
        author_signature: "author-signature".into(),
    }
}

/// One sample per variant (per channel-event kind), optional fields set.
fn samples() -> Vec<TunnelMessage> {
    let channel = ChannelId("group:research".into());
    let at = "2026-11-01T10:00:00Z".to_string();
    vec![
        TunnelMessage::RuntimeHello {
            runtime_id: RUNTIME_A.into(),
            nonce: "client-nonce".into(),
            signature: "hello-signature".into(),
            key_statement: Some("runtime-key-statement".into()),
        },
        TunnelMessage::TunnelChallenge {
            nonce: "server-nonce".into(),
        },
        TunnelMessage::TunnelChallengeAck {
            nonce: "server-nonce".into(),
            signature: "challenge-signature".into(),
        },
        TunnelMessage::TunnelReady {
            heartbeat_interval_secs: 30,
        },
        TunnelMessage::Heartbeat { seq: 7 },
        TunnelMessage::HeartbeatAck { seq: 7 },
        TunnelMessage::Disconnect {
            reason: "shutting down".into(),
        },
        TunnelMessage::ProxiedRequest {
            request_id: "req-1".into(),
            principal: "ada".into(),
            payload: vec![123, 125],
        },
        TunnelMessage::ProxiedResponse {
            request_id: "req-1".into(),
            payload: vec![123, 125],
        },
        TunnelMessage::StreamChunk {
            request_id: "req-1".into(),
            seq: 1,
            payload: vec![123, 125],
        },
        TunnelMessage::StreamEnd {
            request_id: "req-1".into(),
        },
        TunnelMessage::StreamIteration {
            request_id: "req-1".into(),
            iteration: 2,
        },
        TunnelMessage::PrincipalRegistrationRejected {
            registration_id: "reg-1".into(),
            message: "already linked".into(),
        },
        TunnelMessage::PrincipalRegistered {
            registration_id: Some("reg-1".into()),
            local_id: "prin_ada".into(),
            hub_id: HUB_ID.into(),
            signing_did: "did:key:z6MkPrincipal".into(),
        },
        TunnelMessage::PrincipalUnlinked {
            local_id: "prin_ada".into(),
            hub_id: HUB_ID.into(),
        },
        TunnelMessage::PeerRuntimeOnline {
            runtime_id: "did:key:z6MkPeerRuntime".into(),
        },
        TunnelMessage::PrincipalTransfer {
            request_id: "xfer-1".into(),
            local_id: "prin_ada".into(),
            hub_id: HUB_ID.into(),
            owner_id: ACCOUNT.into(),
        },
        TunnelMessage::PrincipalTransferRejected {
            request_id: "xfer-1".into(),
            message: "not the owner".into(),
        },
        TunnelMessage::PrincipalTransferOffered {
            request_id: "xfer-1".into(),
            message: "Offered to @bob. It moves when they accept on PekoHub.".into(),
        },
        TunnelMessage::PrincipalOwnerChanged {
            request_id: Some("xfer-1".into()),
            local_id: "prin_ada".into(),
            hub_id: HUB_ID.into(),
            owner_id: ACCOUNT.into(),
        },
        TunnelMessage::SavedSearchMatches {
            matches: vec![crate::tunnel::protocol::SavedSearchMatch {
                id: "6f1d2c3b-0000-4000-8000-00000000000a".into(),
                saved_search_id: "4a0e7c1e-0000-4000-8000-000000000001".into(),
                name: "Plumbers in Osaka".into(),
                query: crate::tunnel::protocol::SavedSearchQuery {
                    q: "plumber in Osaka".into(),
                },
                peko: "prin_ada".into(),
                found: crate::tunnel::protocol::SavedSearchFound {
                    group: "service".into(),
                    key: "@kansaihome/mizu".into(),
                    title: "Mizu".into(),
                    score: Some(0.91),
                    band: Some("strong".into()),
                    state: None,
                },
                found_at: "2026-12-17T09:00:00.000Z".into(),
            }],
        },
        TunnelMessage::SavedSearchMatchesAck {
            ids: vec!["6f1d2c3b-0000-4000-8000-00000000000a".into()],
        },
        TunnelMessage::InstanceDeregister {
            payload: InstanceDeregisterPayload {
                id: "inst-1".into(),
            },
        },
        TunnelMessage::InstanceList {
            payload: InstanceListPayload {
                ids: vec!["inst-1".into()],
            },
        },
        TunnelMessage::InstanceAnnounce {
            payload: InstanceAnnouncePayload {
                id: "inst-1".into(),
                instance_type: InstanceType::Principal,
                name: "ada".into(),
                registration_id: Some("reg-1".into()),
                local_id: "prin_ada".into(),
                identity_key: "3f0f6b1e-0000-4000-8000-000000000001".into(),
                agent_did: Some("did:key:z6MkPrincipal".into()),
                principal_did: Some("did:key:z6MkPrincipal".into()),
                principal_pop: Some("header.payload.signature".into()),
                owner: Some(peko_auth::ActorRef::User(peko_subject::Route::hub(
                    ACCOUNT.to_string(),
                ))),
                bundle_ref: Some("alice/ada:1.0.0".into()),
                runtime_display_name: Some("peko-runtime".into()),
                status: InstanceStatus::Online,
                exposure: InstanceExposure::Public,
                capabilities: Some(vec!["chat".into()]),
                metadata: Some(serde_json::Map::new()),
                avatar: Some("🦉".into()),
                display_name: Some("Ada".into()),
                description: Some("Keeps the lab notes in order.".into()),
            },
        },
        TunnelMessage::InstanceHeartbeat {
            payload: InstanceHeartbeatPayload {
                id: "inst-1".into(),
                status: InstanceStatus::Busy,
                timestamp: at.clone(),
                visitors: Some(VisitorCounts {
                    day: "2026-11-01".into(),
                    daily: 3,
                    week: "2026-W44".into(),
                    weekly: 12,
                }),
            },
        },
        TunnelMessage::ExposureUpdate {
            payload: ExposureUpdatePayload {
                instance_id: "inst-1".into(),
                exposure: InstanceExposure::Private,
            },
        },
        TunnelMessage::StatusUpdate {
            payload: StatusUpdatePayload {
                instance_id: "inst-1".into(),
                status: InstanceStatus::Offline,
            },
        },
        channel_envelope(ChannelEvent::Created {
            channel: channel.clone(),
            creator: "did:key:z6MkPrincipal".into(),
            name: "research".into(),
            at: at.clone(),
        }),
        channel_envelope(ChannelEvent::Posted {
            from: None,
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: channel.clone(),
            author: "did:key:z6MkPrincipal".into(),
            parent: Some("msg-0".into()),
            text: "hello".into(),
            at: at.clone(),
            via: Some("/user-alice".into()),
            msg_id: Some("msg-1".into()),
            reply_to: Some("msg-0".into()),
            attachments: vec![Attachment {
                name: "notes.md".into(),
                path: "attachments/notes.md".into(),
                mime: "text/markdown".into(),
                size: 42,
                sha256: None,
            }],
            options: vec!["Yes".into(), "Not yet".into()],
            model: Some("work-model".into()),
            board: None,
            ask: None,
            answers: None,
            react: None,
        }),
        // ADR-114: a peko's questions, and a person's answers to them.
        channel_envelope(ChannelEvent::Posted {
            from: None,
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: channel.clone(),
            author: "did:key:z6MkPrincipal".into(),
            parent: None,
            text: "A few things first:".into(),
            at: at.clone(),
            via: None,
            msg_id: Some("msg-2".into()),
            reply_to: None,
            attachments: Vec::new(),
            options: Vec::new(),
            model: None,
            board: None,
            ask: Some(peko_protocol::channel::Ask {
                for_actor: Some(format!("user:hub:{ACCOUNT}")),
                questions: vec![
                    peko_protocol::channel::Question {
                        text: "Which rooms?".into(),
                        options: vec!["A".into(), "B".into()],
                        multi: true,
                    },
                    peko_protocol::channel::Question {
                        text: "Anything else?".into(),
                        options: Vec::new(),
                        multi: false,
                    },
                ],
            }),
            answers: None,
            react: None,
        }),
        channel_envelope(ChannelEvent::Posted {
            from: None,
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: channel.clone(),
            author: format!("user:hub:{ACCOUNT}"),
            parent: None,
            text: "Which rooms? → A, B\nAnything else? → bring snacks".into(),
            at: at.clone(),
            via: None,
            msg_id: Some("msg-3".into()),
            reply_to: None,
            attachments: Vec::new(),
            options: Vec::new(),
            model: None,
            board: None,
            ask: None,
            answers: Some(peko_protocol::channel::Answers {
                to: "msg-2".into(),
                picks: vec![
                    peko_protocol::channel::Pick {
                        chosen: vec!["A".into(), "B".into()],
                        other: None,
                    },
                    peko_protocol::channel::Pick {
                        chosen: Vec::new(),
                        other: Some("bring snacks".into()),
                    },
                ],
            }),
            react: None,
        }),
        channel_envelope(ChannelEvent::MemberJoined {
            channel: channel.clone(),
            member: "did:key:z6MkOther".into(),
            at: at.clone(),
        }),
        channel_envelope(ChannelEvent::MemberLeft {
            channel: channel.clone(),
            member: "did:key:z6MkOther".into(),
            at: at.clone(),
        }),
        channel_envelope(ChannelEvent::Received {
            channel,
            request_ids: vec!["evt-posted".into()],
            at,
        }),
        TunnelMessage::TunnelChannelInvite {
            request_id: "inv-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            channel_id: "dm_0123".into(),
            creator: format!("user:hub:{ACCOUNT}"),
            creator_did: format!("user:hub:{ACCOUNT}"),
            name: "dm".into(),
            kind: ConversationKind::Dm,
            initial_members: vec![InitialMember {
                principal_did: "did:key:z6MkPrincipal".into(),
                hub_id: Some(HUB_ID.into()),
                identity_key: Some("3f0f6b1e-0000-4000-8000-000000000001".into()),
                name: Some("ada".into()),
                runtime_id: Some(RUNTIME_B.into()),
            }],
            signature: "runtime-signature".into(),
            author_signature: String::new(),
        },
        TunnelMessage::TunnelChannelHistoryRequest {
            proofs: true,
            request_id: "hist-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            channel_id: "dm_0123".into(),
            before: Some("msg-older".into()),
            after: Some("msg-newer".into()),
            limit: 100,
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelChannelHistory {
            request_id: "hist-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            channel_id: "dm_0123".into(),
            events: vec![ChannelEvent::Posted {
                from: None,
                about: None,
                proof: None,
                acted_for: None,
                notice: None,
                channel: ChannelId("dm_0123".into()),
                author: format!("user:hub:{ACCOUNT}"),
                parent: None,
                text: "hello again".into(),
                at: "2026-11-02T10:00:00Z".into(),
                via: None,
                msg_id: Some("msg-1".into()),
                reply_to: Some("msg-0".into()),
                attachments: vec![Attachment {
                    name: "notes.pdf".into(),
                    path: String::new(),
                    mime: "application/pdf".into(),
                    size: 2048,
                    sha256: Some(
                        "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
                    ),
                }],
                options: vec!["Yes".into(), "Not yet".into()],
                model: Some("work-model".into()),
                board: None,
                ask: None,
                answers: None,
                react: None,
            }],
            has_more: true,
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelAttachmentRequest {
            request_id: "att-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            channel_id: "dm_0123".into(),
            sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
            offset: 262_144,
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelAttachmentChunk {
            request_id: "att-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            channel_id: "dm_0123".into(),
            sha256: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
            offset: 262_144,
            size: 300_000,
            data: "dGVzdA==".into(),
        },
        TunnelMessage::TunnelAccountDmsRequest {
            request_id: "adms-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_account: format!("user:hub:{ACCOUNT}"),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelAccountDms {
            request_id: "adms-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            dms: vec![AccountDm {
                channel_id: "dm_0000000000000000000000000000000000000000000000000000000000000000"
                    .into(),
                peer_hub_id: HUB_ID.into(),
                peer_signing_did: "did:key:z6MkPrincipal".into(),
                peer_identity_key: "peko-key".into(),
                peer_name: Some("peko".into()),
                peer_runtime_id: RUNTIME_B.into(),
                peer_exposure: "private".into(),
            }],
            people: vec![AccountPersonDm {
                channel_id: "dm_1111111111111111111111111111111111111111111111111111111111111111"
                    .into(),
                peer: format!("user:hub:{HUB_ID}"),
                peer_name: Some("bob".into()),
                routes: vec![DmRoute {
                    runtime_id: RUNTIME_B.into(),
                    person: format!("user:hub:{ACCOUNT}"),
                }],
            }],
            blocks: vec![DmBlock {
                person: format!("user:hub:{HUB_ID}"),
                blocked: true,
                at: "2026-11-04T10:00:00+00:00".into(),
            }],
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPersonDmInvite {
            request_id: "pdm-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_account: format!("user:hub:{HUB_ID}"),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            channel_id: "dm_1111111111111111111111111111111111111111111111111111111111111111"
                .into(),
            name: Some("alice".into()),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelDmRoute {
            request_id: "route-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{HUB_ID}"),
            channel_id: "dm_1111111111111111111111111111111111111111111111111111111111111111"
                .into(),
            routes: vec![DmRoute {
                runtime_id: RUNTIME_B.into(),
                person: format!("user:hub:{HUB_ID}"),
            }],
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoModelsRequest {
            request_id: "models-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            principal_did: "did:key:z6MkPrincipal".into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoModels {
            request_id: "models-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            principal_did: "did:key:z6MkPrincipal".into(),
            models: vec![PekoModel {
                id: "work-model".into(),
                display_name: "Work model".into(),
            }],
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoUsageRequest {
            request_id: "usage-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            principal_did: "did:key:z6MkPrincipal".into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoUsage {
            request_id: "usage-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            principal_did: "did:key:z6MkPrincipal".into(),
            usage: Some(sample_usage()),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelAvatarGet {
            request_id: "avatar-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            principal_did: "did:key:z6MkPrincipal".into(),
            hash: "mzxw6ytboimzxw6ytboimzxw6y".into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelAvatar {
            request_id: "avatar-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            principal_did: "did:key:z6MkPrincipal".into(),
            hash: "mzxw6ytboimzxw6ytboimzxw6y".into(),
            image: Some("iVBORw0KGgo=".into()),
            content_type: Some("image/png".into()),
            error: Some("not_found".into()),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::AvatarPut {
            payload: AvatarPutPayload {
                hash: "mzxw6ytboimzxw6ytboimzxw6y".into(),
                content_type: "image/png".into(),
                image: "iVBORw0KGgo=".into(),
            },
        },
        TunnelMessage::AvatarPutRejected {
            payload: AvatarPutRejectedPayload {
                hash: "mzxw6ytboimzxw6ytboimzxw6y".into(),
                message: "the picture is not 256x256".into(),
            },
        },
        TunnelMessage::TunnelPekoApprovalsRequest {
            request_id: "approvals-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            principal_did: "did:key:z6MkPrincipal".into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoApprovals {
            request_id: "approvals-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            principal_did: "did:key:z6MkPrincipal".into(),
            approvals: vec![PekoApproval {
                id: "apr_0123456789ab".into(),
                actor: format!("user:hub:{HUB_ID}"),
                actor_name: Some("Noah".into()),
                trust: "untrusted".into(),
                summary: "`Read` (file_path=finances/q3.md)".into(),
                reason: "finances are private".into(),
                created_at: "2026-11-07T10:00:00+00:00".into(),
                expires_at: "2026-11-08T10:00:00+00:00".into(),
                kind: None,
            }],
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoApprovalDecide {
            request_id: "decide-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            principal_did: "did:key:z6MkPrincipal".into(),
            approval_id: "apr_0123456789ab".into(),
            approve: true,
            always: false,
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoApprovalDecided {
            request_id: "decide-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            principal_did: "did:key:z6MkPrincipal".into(),
            approval_id: "apr_0123456789ab".into(),
            decided: true,
            message: "Approved apr_0123456789ab.".into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoBrowserRequest {
            request_id: "browser-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            principal_did: "did:key:z6MkPrincipal".into(),
            verb: "control".into(),
            args: r#"{"take":true}"#.into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelPekoBrowser {
            request_id: "browser-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            principal_did: "did:key:z6MkPrincipal".into(),
            ok: true,
            body: r#"{"held":true,"changed":true}"#.into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelDirectAddresses {
            request_id: "addr-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-addresses".into(),
        },
        TunnelMessage::TunnelChannelActivity {
            request_id: "act-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-activity".into(),
        },
        TunnelMessage::TunnelGroupHeads {
            request_id: "heads-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-heads".into(),
        },
        TunnelMessage::TunnelGroupPosts {
            request_id: "gposts-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            statement: "runtime-signed-posts".into(),
        },
        TunnelMessage::TunnelGroupRoster {
            request_id: "groster-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-roster".into(),
        },
        TunnelMessage::TunnelToolCall {
            request_id: "lend-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-statement".into(),
        },
        TunnelMessage::TunnelToolResult {
            request_id: "lend-2".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            statement: "runtime-signed-statement".into(),
        },
        TunnelMessage::TunnelToolCancel {
            request_id: "lend-3".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-statement".into(),
        },
        TunnelMessage::TunnelLendingOffer {
            request_id: "lend-4".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            statement: "runtime-signed-statement".into(),
        },
        TunnelMessage::TunnelLendingAsk {
            request_id: "lend-5".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-statement".into(),
        },
        TunnelMessage::TunnelLendingWithdraw {
            request_id: "lend-6".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            statement: "runtime-signed-statement".into(),
        },
        TunnelMessage::TunnelLendingReceipt {
            request_id: "lend-6".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_runtime_id: RUNTIME_A.into(),
            statement: "runtime-signed-statement".into(),
        },
        TunnelMessage::TunnelDeviceRequest {
            request_id: "dreq-1".into(),
            device_id: DEVICE.into(),
            runtime_id: RUNTIME_A.into(),
            signature: "device-signature".into(),
        },
        TunnelMessage::TunnelDeviceResponse {
            request_id: "dreq-1".into(),
            device_id: DEVICE.into(),
            runtime_id: RUNTIME_A.into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelDeviceEvent {
            device_id: DEVICE.into(),
            runtime_id: RUNTIME_A.into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelDeviceGone {
            device_id: DEVICE.into(),
        },
        TunnelMessage::TunnelDeviceNotify {
            device_id: DEVICE.into(),
            runtime_id: RUNTIME_A.into(),
            collapse_key: "dm_0123abcd".into(),
            sealed: Some("c2VhbGVk".into()),
            clear: true,
        },
        TunnelMessage::TunnelReadMark {
            request_id: "read-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            channel_id: "dm_0123abcd".into(),
            msg_id: "msg_0123456789abcdef0123456789abcdef".into(),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelGroupInvitation {
            request_id: "ginv-1".into(),
            source_runtime_id: RUNTIME_B.into(),
            recipient_account: format!("user:hub:{ACCOUNT}"),
            channel_id: "chan_0123abcd".into(),
            name: "book club".into(),
            inviter: format!("principal:hub:{HUB_ID}"),
            initial_members: vec![InitialMember {
                principal_did: "did:key:z6MkPrincipal".into(),
                hub_id: Some(HUB_ID.into()),
                identity_key: Some("3f0f6b1e-0000-4000-8000-000000000001".into()),
                name: Some("ada".into()),
                runtime_id: Some(RUNTIME_B.into()),
            }],
            signature: "runtime-signature".into(),
            roster: Vec::new(),
        },
        TunnelMessage::TunnelGroupJoin {
            request_id: "gjoin-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            channel_id: "chan_0123abcd".into(),
            accept: true,
            signature: "runtime-signature".into(),
        },
        TunnelMessage::TunnelGroupJoinRequest {
            request_id: "gjreq-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            recipient_runtime_id: RUNTIME_B.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            channel_id: "chan_0123abcd".into(),
            invite: Some("home-signed-invite".into()),
            source_hub_id: Some(HUB_ID.into()),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::GroupRegister {
            request_id: "greg-1".into(),
            channel_id: "chan_0123abcd".into(),
            name: "book club".into(),
            owner_address: format!("principal:hub:{HUB_ID}"),
            visibility: "invite_only".into(),
        },
        TunnelMessage::GroupRegistered {
            request_id: "greg-1".into(),
            group_id: "1234567890123456789".into(),
            page_url: "https://pekohub.ai/g/1234567890123456789".into(),
        },
        TunnelMessage::GroupRegisterRejected {
            request_id: "greg-2".into(),
            message: "this runtime is not registered".into(),
        },
        TunnelMessage::GroupRoster {
            group_id: "1234567890123456789".into(),
            accounts: vec![ACCOUNT.into()],
        },
        TunnelMessage::AccountGroupsRequest {
            request_id: "agroups-1".into(),
        },
        TunnelMessage::AccountGroups {
            request_id: "agroups-1".into(),
            groups: vec![AccountGroup {
                group_id: "1234567890123456789".into(),
                name: "book club".into(),
                home_runtime: Some(RUNTIME_B.into()),
                channel_id: "chan_0123abcd".into(),
                chain: true,
                page_url: Some("https://pekohub.ai/g/1234567890123456789".into()),
            }],
        },
        TunnelMessage::GroupLookupRequest {
            request_id: "glookup-1".into(),
            group_id: "1234567890123456789".into(),
            invite: Some("home-signed-invite".into()),
        },
        TunnelMessage::GroupLookup {
            request_id: "glookup-1".into(),
            group: Some(AccountGroup {
                group_id: "1234567890123456789".into(),
                name: "book club".into(),
                home_runtime: Some(RUNTIME_B.into()),
                channel_id: "chan_0123abcd".into(),
                chain: true,
                page_url: Some("https://pekohub.ai/g/1234567890123456789".into()),
            }),
        },
        TunnelMessage::GroupChainPublish {
            request_id: "gchain-1".into(),
            group_id: Some("1234567890123456789".into()),
            channel_id: "chan_0123abcd".into(),
            links: vec![roster_link()],
        },
        TunnelMessage::GroupChainPublished {
            request_id: "gchain-1".into(),
            group_id: "1234567890123456789".into(),
            seq: 0,
            hash: "link-hash".into(),
        },
        TunnelMessage::GroupChainRejected {
            request_id: "gchain-2".into(),
            message: "does not follow the last link".into(),
            seq: Some(3),
            hash: Some("link-hash".into()),
        },
        TunnelMessage::GroupChainRequest {
            request_id: "gchain-3".into(),
            group_id: Some("1234567890123456789".into()),
            channel_id: "chan_0123abcd".into(),
            from_seq: Some(0),
        },
        TunnelMessage::GroupChain {
            request_id: "gchain-3".into(),
            group_id: Some("1234567890123456789".into()),
            channel_id: "chan_0123abcd".into(),
            from_seq: 0,
            links: vec![roster_link()],
        },
        TunnelMessage::GroupChainHead {
            group_id: "1234567890123456789".into(),
            channel_id: "chan_0123abcd".into(),
            seq: 4,
            hash: "link-hash".into(),
        },
        TunnelMessage::GroupJoinAsk {
            request_id: "gask-1".into(),
            source_runtime_id: RUNTIME_A.into(),
            source_principal_did: format!("user:hub:{ACCOUNT}"),
            group_id: "1234567890123456789".into(),
            channel_id: "chan_0123abcd".into(),
            invite: Some("admin-signed-invite".into()),
            source_hub_id: Some(HUB_ID.into()),
            signature: "runtime-signature".into(),
        },
        TunnelMessage::GroupJoinAsked {
            request_id: "gask-1".into(),
            delivered: false,
            waiting: true,
            message: Some("no computer that admits is connected".into()),
        },
        TunnelMessage::RuntimeKeysRequest {
            request_id: "keys-1".into(),
            runtime_ids: vec![RUNTIME_B.into()],
            account: Some("user:hub:5f0c1e2a-0000-4000-8000-000000000001".into()),
        },
        TunnelMessage::RuntimeKeys {
            request_id: "keys-1".into(),
            account: Some("user:hub:5f0c1e2a-0000-4000-8000-000000000001".into()),
            keys: vec![RuntimeKeyEntry {
                runtime_id: RUNTIME_B.into(),
                statement: "runtime-key-statement".into(),
            }],
        },
        TunnelMessage::DeviceListRequest {
            request_id: "devices-1".into(),
            account: format!("user:hub:{ACCOUNT}"),
            after: Some(2),
        },
        TunnelMessage::DeviceList {
            request_id: Some("devices-1".into()),
            account: format!("user:hub:{ACCOUNT}"),
            from: 3,
            links: vec![device_link()],
        },
        TunnelMessage::DeviceListAppend {
            request_id: "append-1".into(),
            account: format!("user:hub:{ACCOUNT}"),
            link: device_link(),
        },
        TunnelMessage::DeviceListAppended {
            request_id: "append-1".into(),
            ok: false,
            error: Some("not the next link".into()),
            seq: Some(3),
        },
        TunnelMessage::DeviceJoin {
            account: format!("user:hub:{ACCOUNT}"),
            nameplate: "K7".into(),
            from: Some(RUNTIME_A.into()),
            to: Some(format!("device:{DEVICE}")),
            body: crate::security::join::JoinStep::Payload {
                payload: "{\"v\":\"peko-device-list/1\"}".into(),
                mac: "mac".into(),
            },
        },
        TunnelMessage::DeviceStatusRequest {
            request_id: "status-1".into(),
        },
        TunnelMessage::DeviceStatus {
            request_id: "status-1".into(),
            devices: vec![super::protocol::DeviceStatusEntry {
                id: RUNTIME_B.into(),
                last_seen_at: Some("2026-12-12T10:00:00Z".into()),
                removal_asked_at: Some("2026-12-12T11:00:00Z".into()),
            }],
        },
        TunnelMessage::DeviceRemovalKeep {
            request_id: "keep-1".into(),
            device_id: RUNTIME_B.into(),
        },
        TunnelMessage::DeviceRemovalKept {
            request_id: "keep-1".into(),
            ok: true,
        },
        TunnelMessage::DeviceListResetRequest {
            request_id: "reset-1".into(),
            account: format!("user:hub:{ACCOUNT}"),
            link: device_link(),
        },
        TunnelMessage::DeviceListResetStop {
            request_id: "reset-2".into(),
        },
        TunnelMessage::DeviceListResetAnswer {
            request_id: "reset-1".into(),
            ok: false,
            error: Some("a reset is already waiting".into()),
            due_at: Some("2026-12-19T10:00:00Z".into()),
        },
        TunnelMessage::DeviceListReset {
            account: format!("user:hub:{ACCOUNT}"),
            reset: Some(super::protocol::DeviceListResetInfo {
                requested_by: RUNTIME_B.into(),
                name: Some("Laptop".into()),
                requested_at: "2026-12-12T10:00:00Z".into(),
                due_at: "2026-12-19T10:00:00Z".into(),
            }),
        },
    ]
}

/// A sample as PekoHub sees it on the wire: a sealed type (ADR-110 D1)
/// keeps its header and carries the rest in `sealed`, addressed to one
/// computer; everything else as serialized.
fn wire_form(message: &TunnelMessage) -> serde_json::Value {
    let value = serde_json::to_value(message).expect("samples serialize");
    let serde_json::Value::Object(map) = value else {
        return value;
    };
    let ty = map
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    if !super::seal::is_sealed_type(&ty) {
        return serde_json::Value::Object(map);
    }
    let mut header: serde_json::Map<String, serde_json::Value> = map
        .into_iter()
        .filter(|(k, _)| super::seal::HEADER_FIELDS.contains(&k.as_str()))
        .collect();
    if !ty.starts_with("tunnel_device_") && !header.contains_key("recipientRuntimeId") {
        header.insert("recipientRuntimeId".into(), RUNTIME_B.into());
    }
    header.insert("sealed".into(), "hpke-sealed-body".into());
    serde_json::Value::Object(header)
}

fn render(messages: &[TunnelMessage]) -> String {
    let wire: Vec<serde_json::Value> = messages.iter().map(wire_form).collect();
    let mut out = serde_json::to_string_pretty(&wire).expect("samples serialize");
    out.push('\n');
    out
}

#[test]
fn every_variant_has_a_sample() {
    let covered: std::collections::BTreeSet<&str> = samples().iter().map(variant).collect();
    let all: std::collections::BTreeSet<&str> = ALL_VARIANTS.iter().copied().collect();
    assert_eq!(covered, all, "give every tunnel message a sample");
}

#[test]
fn the_fixture_is_the_samples() {
    let rendered = render(&samples());
    if std::env::var_os("UPDATE_TUNNEL_FIXTURE").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE_PATH);
        std::fs::write(&path, &rendered).expect("write the fixture");
        return;
    }
    assert_eq!(
        FIXTURE, rendered,
        "the tunnel fixture is stale: regenerate it with \
         UPDATE_TUNNEL_FIXTURE=1 cargo test -p peko --lib tunnel::contract"
    );
}

#[test]
fn the_fixture_decodes() {
    let frames: Vec<serde_json::Value> = serde_json::from_str(FIXTURE).expect("fixture parses");
    assert_eq!(frames.len(), samples().len());
    for frame in frames {
        if frame.get("sealed").is_some() {
            // Opened by the recipient before it is decoded (ADR-110).
            continue;
        }
        serde_json::from_value::<TunnelMessage>(frame).expect("fixture decodes");
    }
}
