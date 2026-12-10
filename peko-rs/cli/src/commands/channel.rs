//! `peko channel` — multi-principal chat primitive CLI surface (PR-2d).
//!
//! Each subcommand has two paths:
//!
//! 1. **Daemon-first.** Connect via `peko_core::ipc::DaemonClient` and
//!    send the corresponding `RequestPacket::Channel*` variant. This
//!    is the production path — the daemon owns the on-disk store and
//!    can publish events to live subscribers.
//!
//! 2. **In-process fallback.** When the daemon is unreachable, build a
//!    fresh `ChannelStore` rooted at `paths.runtime_dir()` and
//!    invoke `ChannelCliRouter` directly. This mirrors
//!    `peko tunnel status` (`commands/tunnel.rs:223`) — the manual
//!    smoke test works without a live daemon.
//!
//! Why dual-path: PR-1 promised the trait surface is fully reachable
//! from the binary without the daemon; PR-2 keeps that promise. The
//! daemon path is preferred (subscribers, audit, quota) but not
//! required (manual smoke, CI snapshots, scripting).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Subcommand;
use peko_channel::port::{CreateOpts, PostMsg};
use peko_channel::{ChannelCliRouter, ChannelConfig, ChannelStore};
use peko_core::ipc::packet::{RequestPacket, ResponsePacket};
use peko_core::ipc::DaemonClient;
use peko_protocol::channel::{ChannelEvent, ChannelId, ChannelMembership};
use peko_subject::{ActorRef, PrincipalId};
use std::str::FromStr;

use crate::commands::GlobalPaths;

/// `peko channel` subcommands.
#[derive(Subcommand)]
#[command(disable_version_flag = true)]
pub enum ChannelCommands {
    /// Create a group chat: started by you (`me`), or by one of your pekos.
    Create {
        /// `me` to start and own the group yourself, or the name of the
        /// peko that starts it.
        creator: String,
        /// The group's display name.
        name: String,
        /// Choose the group's id, e.g. `group:<slug>` for a named group.
        /// Omit for a fresh `chan_…` id.
        #[arg(long, value_name = "CHANNEL_ID")]
        id: Option<String>,
        /// Output the new channel id as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Add a peko or a person to a group.
    Invite {
        /// Channel id (`chan_xxxxxxxx`).
        channel: String,
        /// `me` when you own the group or are an admin of it, or the
        /// name of the peko doing the inviting (already a member).
        inviter: String,
        /// A peko on this computer by name, or a person's address such
        /// as `user:hub:<id>`.
        invitee: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Post a message to a group or DM.
    Post {
        /// Channel id.
        channel: String,
        /// A peko that is a member, or `me` to post as yourself (your
        /// PekoHub account when this computer is registered, else
        /// `user:local`). You can't post as another person.
        sender: String,
        /// Message text.
        text: String,
        /// Reply to this message, by its line id (`peko channel peek`).
        #[arg(long, conflicts_with = "reply_to")]
        parent: Option<String>,
        /// Reply to this message, by its `msg_id`.
        #[arg(long = "reply-to", value_name = "MSG_ID")]
        reply_to: Option<String>,
        /// Attach a file (repeatable, up to 8, 20 MB each; 10 MB a file
        /// and 25 MB in all when it travels to another computer).
        #[arg(long = "attach", value_name = "PATH")]
        attach: Vec<String>,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// React to a message with an emoji, or take your reaction off
    /// (ADR-126). A reaction wakes no one.
    React {
        /// Channel id.
        channel: String,
        /// The message's `msg_id`.
        msg_id: String,
        /// One emoji.
        emoji: String,
        /// Take the reaction off instead.
        #[arg(long)]
        remove: bool,
        /// React as one of your pekos instead of yourself.
        #[arg(long = "as", value_name = "PEKO")]
        as_peko: Option<String>,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Read a group or DM, from the start or after a message.
    Peek {
        /// Channel id.
        channel: String,
        /// Only messages after this one (`task_…`).
        #[arg(long)]
        since: Option<String>,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// List a group's members.
    Members {
        /// Channel id.
        channel: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// List the groups and DMs a peko is in.
    Ls {
        /// Peko name.
        #[arg(value_name = "PEKO")]
        principal: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Show a group: its name and members.
    Show {
        /// Channel id.
        channel: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Take one of your pekos out of a group.
    Leave {
        /// Channel id.
        channel: String,
        /// Peko name (must already be a member).
        #[arg(value_name = "PEKO")]
        principal: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Take someone out of a group you own (through one of your pekos) or
    /// are an admin of.
    ///
    /// When the group's home is another computer, it is asked, and it
    /// removes them if you are an admin there. Their copy keeps what it
    /// already had and gets nothing new. It does not stop them talking to
    /// your peko elsewhere (see `peko access`).
    Remove {
        /// The group's channel id.
        channel: String,
        /// The member's address, e.g. `user:hub:<id>` or `peko:hub:<id>`.
        member: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Make a member an admin of a group, or stop them being one.
    ///
    /// An admin adds and removes members and makes admins. In a group a
    /// person owns you can do this from any of your computers; in a
    /// group a peko owns, only on the computer that keeps it.
    Admin {
        /// The group's channel id.
        channel: String,
        /// The member's address, e.g. `user:hub:<id>` or `peko:hub:<id>`.
        member: String,
        /// Stop them being an admin.
        #[arg(long)]
        remove: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Hand a group you own to another of its members.
    ///
    /// They become its owner and you stay in it as a member. This works
    /// for a group a person owns. It cannot be undone by you: only the
    /// new owner can hand it back.
    Transfer {
        /// The group's channel id.
        channel: String,
        /// The new owner's address, e.g. `user:hub:<id>`.
        to: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Rename a group you own or are an admin of.
    ///
    /// The new name reaches every member's computer. This works for a
    /// group with a signed member list: one shared with another computer
    /// or registered on PekoHub.
    Rename {
        /// The group's channel id.
        channel: String,
        /// The new name.
        name: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Copy a channel into shared storage (maintenance).
    #[command(hide = true)]
    PinToShared {
        /// Channel id.
        channel: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Open a DM with a peko on another computer, or with a person
    ///
    /// Name the peko by its ID or PekoHub ID, or a person by
    /// `user:hub:<account>` (they get a message request first). Add a
    /// message to send it right away. Read replies with
    /// `peko log <dm>`; post with `peko send <dm> "…"`.
    Dm {
        /// A peko or a person: `@owner/name` (a public peko, or your
        /// own), `peko:hub:<UUID>`, the bare PekoHub ID, or a person as
        /// `user:hub:<account>`.
        #[arg(value_name = "WHO")]
        who: String,
        /// Post this message right away.
        message: Option<String>,
        /// Attach a file (repeatable): at most 10 MB a file and 25 MB in
        /// all, since it travels through PekoHub.
        #[arg(long = "attach", value_name = "PATH")]
        attach: Vec<String>,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Your DMs with people.
    ///
    /// Each line is the person's name, their address, and the DM's
    /// channel id; `waiting` means they have not accepted yet, so nothing
    /// you wrote has reached them. Read one with `peko log <address>`;
    /// write with `peko send <address> "…"`.
    Dms {
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Groups on other computers that invited you.
    Invitations {
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Join a group: accept its invitation, or use an invite link (or a
    /// public group's ID) from PekoHub.
    Join {
        /// Channel id from `peko channel invitations`, an invite link, or a
        /// public group's ID.
        channel: String,
        /// Join as this peko (its name), not as you. Only with an invite
        /// link or a public group's ID.
        #[arg(long)]
        peko: Option<String>,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Decline a group's invitation, or a person's message request.
    Decline {
        /// Channel id from `peko channel invitations` or `peko channel requests`.
        channel: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// People asking to DM you.
    Requests {
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Accept a person's message request: the DM opens here and they are
    /// told; what they wrote arrives.
    Accept {
        /// Channel id from `peko channel requests`.
        channel: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Block a person: their requests, messages, and history requests are
    /// refused on every computer of your account.
    Block {
        /// A request's channel id, `user:hub:<account>`, or the account ID.
        who: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Unblock a person.
    Unblock {
        /// `user:hub:<account>` or the account ID.
        who: String,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// The people you blocked.
    Blocked {
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Give a group an ID on PekoHub, or change who may find it.
    ///
    /// Registering is done on a computer of the group's owner. Once it
    /// is registered, the owner or an admin switches it between public
    /// and invite-only on any of their computers.
    Register {
        /// The group's channel id.
        channel: String,
        /// Anyone with the ID may join; otherwise only with an invite link.
        #[arg(long)]
        public: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Make an invite link to a registered group, or stop them all.
    Link {
        /// The group's channel id.
        channel: String,
        /// How long the link works (1–30 days).
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// Stop every link to the group from working instead.
        #[arg(long)]
        revoke: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Show or change how often other pekos may wake one of yours in a group.
    ///
    /// Past the limit, other pekos' posts to it wait and reach it together
    /// once the limit has room. People's posts always reach it.
    Wakes {
        /// The group's channel id.
        channel: String,
        /// Which of your pekos.
        #[arg(long, value_name = "PEKO")]
        peko: String,
        /// Wakes by other pekos per hour: a number, or `none` for no limit.
        #[arg(long, value_name = "N|none")]
        hour: Option<String>,
        /// Wakes by other pekos per day: a number, or `none` for no limit.
        #[arg(long, value_name = "N|none")]
        day: Option<String>,
        /// Let it continue now: forget what it spent, so posts that wait
        /// reach it at once.
        #[arg(long)]
        reset: bool,
        /// Output as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Show a group's board of work, or change it (ADR-101).
    Board {
        /// The group's channel id.
        channel: String,
        /// Change the board; omit to show it.
        #[command(subcommand)]
        change: Option<BoardChange>,
        /// Make the change as one of your pekos instead of yourself.
        #[arg(long = "as", value_name = "PEKO", global = true)]
        as_peko: Option<String>,
        /// Output as JSON.
        #[arg(long, global = true)]
        json: bool,
    },
}

/// `peko channel board <group> <change>`.
#[derive(Subcommand)]
pub enum BoardChange {
    /// Add an item, optionally asking a member to do it.
    Add {
        /// The work, in one line.
        title: String,
        /// The member it is asked of (address or name); wakes them like a mention.
        #[arg(long = "for", value_name = "MEMBER")]
        for_member: Option<String>,
    },
    /// Take an item.
    Claim {
        /// The item's id from the board.
        item: String,
        /// When to look at it again (RFC 3339).
        #[arg(long)]
        check_at: Option<String>,
    },
    /// Mark an item you hold as being worked on.
    Doing { item: String, note: Option<String> },
    /// Mark an item blocked; it comes back to its holder at the check-in.
    Block {
        item: String,
        /// What it waits on.
        note: Option<String>,
        /// When to look at it again (RFC 3339); default in 24 hours.
        #[arg(long)]
        check_at: Option<String>,
    },
    /// Mark an item done, with its outcome.
    Done { item: String, note: Option<String> },
    /// Let go of an item you hold.
    Release { item: String },
    /// Remove an item you added.
    Drop { item: String },
}

impl BoardChange {
    fn op(self) -> peko_protocol::channel::BoardOp {
        use peko_protocol::channel::{BoardOp, BoardState};
        let update = |item, state, note, check_at| BoardOp::Update {
            item,
            state,
            note,
            check_at,
        };
        match self {
            Self::Add { title, for_member } => BoardOp::Add { title, for_member },
            Self::Claim { item, check_at } => BoardOp::Claim { item, check_at },
            Self::Doing { item, note } => update(item, BoardState::Doing, note, None),
            Self::Block {
                item,
                note,
                check_at,
            } => update(item, BoardState::Blocked, note, check_at),
            Self::Done { item, note } => update(item, BoardState::Done, note, None),
            Self::Release { item } => BoardOp::Release { item },
            Self::Drop { item } => BoardOp::Drop { item },
        }
    }
}

impl ChannelCommands {
    /// Read the `--json` flag from any variant.
    fn json_flag(&self) -> bool {
        match self {
            ChannelCommands::Create { json, .. }
            | ChannelCommands::Invite { json, .. }
            | ChannelCommands::Post { json, .. }
            | ChannelCommands::React { json, .. }
            | ChannelCommands::Peek { json, .. }
            | ChannelCommands::Members { json, .. }
            | ChannelCommands::Ls { json, .. }
            | ChannelCommands::Show { json, .. }
            | ChannelCommands::Leave { json, .. }
            | ChannelCommands::Remove { json, .. }
            | ChannelCommands::Admin { json, .. }
            | ChannelCommands::Transfer { json, .. }
            | ChannelCommands::Rename { json, .. }
            | ChannelCommands::PinToShared { json, .. }
            | ChannelCommands::Dm { json, .. }
            | ChannelCommands::Dms { json }
            | ChannelCommands::Invitations { json }
            | ChannelCommands::Join { json, .. }
            | ChannelCommands::Decline { json, .. }
            | ChannelCommands::Requests { json }
            | ChannelCommands::Accept { json, .. }
            | ChannelCommands::Block { json, .. }
            | ChannelCommands::Unblock { json, .. }
            | ChannelCommands::Blocked { json }
            | ChannelCommands::Register { json, .. }
            | ChannelCommands::Link { json, .. }
            | ChannelCommands::Wakes { json, .. }
            | ChannelCommands::Board { json, .. } => *json,
        }
    }
}

/// Dispatch `peko channel` subcommands.
pub async fn handle_channel(cmd: ChannelCommands, paths: &GlobalPaths) -> Result<()> {
    let json = cmd.json_flag();
    match cmd {
        ChannelCommands::Create {
            creator, name, id, ..
        } => {
            let packet = RequestPacket::ChannelCreate {
                request_id: 0,
                // No peko named: the person creates it (ADR-149 D1).
                creator_name: if creator == "me" {
                    String::new()
                } else {
                    creator.clone()
                },
                name: name.clone(),
                id: id.clone(),
            };
            let ch = run_daemon_or(
                paths,
                packet,
                "channel_create_failed",
                move |port, paths| {
                    Box::pin(async move {
                        let router = ChannelCliRouter::new(port);
                        // ADR-049 Phase 2 (D5): validate the explicit id
                        // up front; `None` keeps the chan_* mint.
                        let id = id.map(|raw| parse_channel_id(&raw)).transpose()?;
                        if creator == "me" {
                            let me = ActorRef::User(paths.user().into());
                            let resp = router.handle_create_as(&me, &name, id).await?;
                            return Ok(resp.channel);
                        }
                        let creator_id = paths
                            .resolver()
                            .lookup_principal_id_by_name(&creator)
                            .with_context(|| {
                                format!("Creator peko '{creator}' not found on disk")
                            })?;
                        let resp = router.handle_create(&creator_id, &name, id).await?;
                        Ok(resp.channel)
                    })
                },
            )
            .await?;
            print_channel_id(ch, json)
        }
        ChannelCommands::Invite {
            channel,
            inviter,
            invitee,
            ..
        } => {
            let packet = RequestPacket::ChannelInvite {
                request_id: 0,
                channel: channel.clone(),
                // No peko named: the person invites (ADR-149 D1).
                inviter_name: if inviter == "me" {
                    String::new()
                } else {
                    inviter.clone()
                },
                invitee_name: invitee.clone(),
            };
            let (ch, invitee_id) = run_daemon_or(
                paths,
                packet,
                "channel_invite_failed",
                move |port, paths| {
                    Box::pin(async move {
                        let router = ChannelCliRouter::new(port);
                        let ch = parse_channel_id(&channel)?;
                        let inviter_subject = if inviter == "me" {
                            ActorRef::User(paths.user().into())
                        } else {
                            let id = paths
                                .resolver()
                                .lookup_principal_id_by_name(&inviter)
                                .with_context(|| {
                                    format!("Inviter peko '{inviter}' not found on disk")
                                })?;
                            ActorRef::from(&id)
                        };
                        // ADR-049 Phase 1: a `user:<id>` invitee is taken
                        // verbatim (validated by wire form only); anything
                        // else resolves as a principal name.
                        let invitee_subject = match ActorRef::from_str(&invitee) {
                            Ok(s @ ActorRef::User(_)) => s,
                            _ => {
                                let id = paths
                                    .resolver()
                                    .lookup_principal_id_by_name(&invitee)
                                    .with_context(|| {
                                        format!("Invitee peko '{invitee}' not found on disk")
                                    })?;
                                ActorRef::from(&id)
                            }
                        };
                        let resp = router
                            .handle_invite_as(&ch, &inviter_subject, &invitee_subject)
                            .await?;
                        Ok((resp.channel, resp.invitee))
                    })
                },
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "channel": ch.to_string(),
                        "invitee": invitee_id.to_string(),
                    })
                );
            } else {
                println!(
                    "invited {} to {}",
                    super::shown_address(&invitee_id.to_string()),
                    ch
                );
            }
            Ok(())
        }
        ChannelCommands::React {
            channel,
            msg_id,
            emoji,
            remove,
            as_peko,
            ..
        } => {
            let client = DaemonClient::connect()
                .await
                .context("Reacting needs the engine: start it with `peko engine start`")?;
            let resp = client
                .request_response(RequestPacket::ChannelPost {
                    request_id: 0,
                    channel: channel.clone(),
                    sender_name: as_peko,
                    text: String::new(),
                    parent: None,
                    attachments: Vec::new(),
                    model: None,
                    answers: None,
                    reply_to: None,
                    react: Some(peko_protocol::channel::ReactOp {
                        to: msg_id.clone(),
                        emoji: emoji.clone(),
                        remove,
                    }),
                })
                .await?;
            match resp {
                ResponsePacket::ChannelPosted { task_id, .. } => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({
                                "channel": channel, "to": msg_id, "emoji": emoji,
                                "removed": remove, "task_id": task_id,
                            })
                        );
                    } else if remove {
                        println!("removed {emoji} from {msg_id}");
                    } else {
                        println!("reacted {emoji} to {msg_id}");
                    }
                    Ok(())
                }
                ResponsePacket::Error { message, .. } => anyhow::bail!("{message}"),
                other => anyhow::bail!("unexpected reply: {other:?}"),
            }
        }
        ChannelCommands::Post {
            channel,
            sender,
            text,
            parent,
            reply_to,
            attach,
            ..
        } => {
            let attachments = crate::commands::send::absolute_attachments(&attach)?;
            let attached = !attachments.is_empty();
            // ADR-057: `me` posts as the caller's own derived identity
            // (`sender_name: None`); anything else must be a principal
            // name. A `user:<id>` sender is refused client-side —
            // user identities are derived from the connection, never
            // specified.
            let sender_name: Option<String> = if sender == "me" {
                None
            } else {
                if let Ok(s) = ActorRef::from_str(&sender) {
                    if matches!(s, ActorRef::User(_)) {
                        anyhow::bail!(
                            "user identities cannot be specified — the engine derives yours \
                             from the connection. Use `me` to post as yourself, or the \
                             name of one of your pekos to post as it."
                        );
                    }
                }
                Some(sender.clone())
            };
            let packet = RequestPacket::ChannelPost {
                request_id: 0,
                channel: channel.clone(),
                sender_name,
                text: text.clone(),
                parent: parent.clone(),
                attachments,
                model: None,
                answers: None,
                reply_to: reply_to.clone(),
                react: None,
            };
            let task_id =
                run_daemon_or(paths, packet, "channel_post_failed", move |port, paths| {
                    Box::pin(async move {
                        if reply_to.is_some() {
                            anyhow::bail!(
                                "--reply-to needs the engine running (`peko engine start`)"
                            );
                        }
                        // ADR-094: files go through the engine, which
                        // keeps their copies.
                        if attached {
                            anyhow::bail!(
                                "--attach needs the engine running (`peko engine start`)"
                            );
                        }
                        let router = ChannelCliRouter::new(port);
                        let ch = parse_channel_id(&channel)?;
                        // In-process fallback (no daemon): `me`
                        // speaks as the CLI's derived identity; the
                        // daemon path resolves it server-side.
                        let sender_subject = if sender == "me" {
                            ActorRef::User(paths.user().into())
                        } else {
                            let id = paths
                                .resolver()
                                .lookup_principal_id_by_name(&sender)
                                .with_context(|| {
                                    format!("Sender peko '{sender}' not found on disk")
                                })?;
                            ActorRef::from(&id)
                        };
                        let resp = router
                            .handle_post(&ch, &sender_subject, &text, parent)
                            .await?;
                        Ok(resp.task_id)
                    })
                })
                .await?;
            if json {
                println!("{}", serde_json::json!({ "task_id": task_id }));
            } else {
                println!("posted → {task_id}");
            }
            Ok(())
        }
        ChannelCommands::Peek { channel, since, .. } => {
            let packet = RequestPacket::ChannelPeek {
                request_id: 0,
                channel: channel.clone(),
                since: since.clone(),
                // ADR-057: the reader's identity is derived
                // server-side from the connection; no requester on
                // the wire.
                tail: None,
                before: None,
                query: None,
                author: None,
            };
            let events =
                run_daemon_or(paths, packet, "channel_peek_failed", move |port, _paths| {
                    Box::pin(async move {
                        let router = ChannelCliRouter::new(port);
                        let ch = parse_channel_id(&channel)?;
                        let resp = router.handle_peek(&ch, since).await?;
                        Ok(resp.events)
                    })
                })
                .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&events).context("serialize events")?
                );
            } else {
                println!("{} events:", events.len());
                for ev in &events {
                    println!("  {}", super::shown_channel_event(ev));
                }
            }
            Ok(())
        }
        ChannelCommands::Members { channel, .. } => {
            // The daemon knows everyone's name, those on other computers
            // too; the bare roster is for JSON and for no daemon.
            if !json {
                if let Ok(client) = DaemonClient::connect().await {
                    let resp = client
                        .request_response(RequestPacket::ChannelInfo {
                            request_id: 0,
                            channel: channel.clone(),
                        })
                        .await
                        .context("channel_members_failed")?;
                    if let ResponsePacket::ChannelInfoResult { people, .. } = &resp {
                        if !people.is_empty() {
                            println!("{} member(s):", people.len());
                            print_people(people);
                            return Ok(());
                        }
                    }
                }
            }
            let packet = RequestPacket::ChannelMembers {
                request_id: 0,
                channel: channel.clone(),
            };
            let members = run_daemon_or(
                paths,
                packet,
                "channel_members_failed",
                move |port, _paths| {
                    Box::pin(async move {
                        let router = ChannelCliRouter::new(port);
                        let ch = parse_channel_id(&channel)?;
                        let resp = router.handle_members(&ch).await?;
                        Ok(resp.members)
                    })
                },
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&members).context("serialize members")?
                );
            } else {
                println!("{} member(s):", members.len());
                for m in &members {
                    println!("  {}", super::shown_address(&m.to_string()));
                }
            }
            Ok(())
        }
        ChannelCommands::Ls { principal, .. } => {
            let packet = RequestPacket::ChannelList {
                request_id: 0,
                principal_name: principal.clone(),
            };
            let channels =
                run_daemon_or(paths, packet, "channel_list_failed", move |port, paths| {
                    Box::pin(async move {
                        let router = ChannelCliRouter::new(port);
                        let p_id = paths
                            .resolver()
                            .lookup_principal_id_by_name(&principal)
                            .with_context(|| format!("Peko '{principal}' not found on disk"))?;
                        let resp = router.handle_list(&p_id).await?;
                        Ok(resp.channels)
                    })
                })
                .await?;
            if json {
                let s: Vec<String> = channels.iter().map(|c| c.to_string()).collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&s).context("serialize channels")?
                );
            } else {
                println!("{} channel(s):", channels.len());
                for c in &channels {
                    println!("  {c}");
                }
            }
            Ok(())
        }
        ChannelCommands::Show { channel, .. } => {
            // The daemon knows the group's name, kind, roster, and each
            // local peko's wake setting; without one, read the roster
            // from disk.
            if let Ok(client) = DaemonClient::connect().await {
                let packet = RequestPacket::ChannelInfo {
                    request_id: 0,
                    channel: channel.clone(),
                };
                let resp = client
                    .request_response(packet)
                    .await
                    .context("channel_show_failed")?;
                return print_channel_info(resp, json);
            }
            let port: Arc<dyn peko_channel::ChannelPort> =
                Arc::new(ChannelStore::new(ChannelConfig {
                    runtime_dir: paths.runtime_dir(),
                    shared_dir: Some(paths.principals_root_dir()),
                }));
            let ch = parse_channel_id(&channel)?;
            let membership = ChannelCliRouter::new(port)
                .handle_show(&ch)
                .await
                .context("channel_show_failed")?;
            if json {
                println!("{}", serde_json::to_string_pretty(&membership)?);
            } else {
                println!("{} ({})", membership.name, membership.channel);
                println!("{} member(s):", membership.members.len());
                for m in &membership.members {
                    println!("  {}", super::shown_address(m));
                }
            }
            Ok(())
        }
        ChannelCommands::Leave {
            channel, principal, ..
        } => {
            let name = principal.clone();
            let packet = RequestPacket::ChannelLeave {
                request_id: 0,
                channel: channel.clone(),
                principal_name: Some(principal.clone()),
            };
            let (ch, principal_id) =
                run_daemon_or(paths, packet, "channel_leave_failed", move |port, paths| {
                    Box::pin(async move {
                        let router = ChannelCliRouter::new(port);
                        let ch = parse_channel_id(&channel)?;
                        let principal_id = paths
                            .resolver()
                            .lookup_principal_id_by_name(&principal)
                            .with_context(|| format!("Peko '{principal}' not found on disk"))?;
                        let resp = router.handle_leave(&ch, &principal_id).await?;
                        Ok((resp.channel, resp.principal))
                    })
                })
                .await?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "channel": ch.to_string(),
                        "principal": principal_id.to_string(),
                    })
                );
            } else {
                println!("{name} left {ch}");
            }
            Ok(())
        }

        ChannelCommands::PinToShared { channel, .. } => {
            let channel_label = channel.clone();
            let channel_for_closure = channel.clone();
            let packet = RequestPacket::ChannelPinToShared {
                request_id: 0,
                channel: channel.clone(),
            };
            let shared_path = run_daemon_or(
                paths,
                packet,
                "channel_pin_to_shared_failed",
                move |port, _paths| {
                    Box::pin(async move {
                        let router = ChannelCliRouter::new(port);
                        let ch = parse_channel_id(&channel_for_closure)?;
                        Ok(router.handle_pin_to_shared(&ch).await?)
                    })
                },
            )
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "channel": channel_label,
                        "shared_path": shared_path.to_string_lossy(),
                    }))
                    .context("serialize pin-to-shared result")?
                );
            } else {
                println!("pinned to shared: {}", shared_path.display());
            }
            Ok(())
        }

        ChannelCommands::Dm {
            who: peko,
            message,
            attach,
            ..
        } => {
            let attachments = crate::commands::send::absolute_attachments(&attach)?;
            let (channel, peer, name, created) =
                if let Some(account) = peko.strip_prefix("user:hub:") {
                    // ADR-095 D6: a person; they get a message request.
                    let resp = dm_request(RequestPacket::ChannelOpenPersonDm {
                        request_id: 0,
                        account: account.to_string(),
                        name: None,
                    })
                    .await?;
                    let ResponsePacket::ChannelPersonDmOpened {
                        channel,
                        peer,
                        created,
                        ..
                    } = resp
                    else {
                        anyhow::bail!("unexpected reply: {resp:?}");
                    };
                    (channel, peer, None, created)
                } else {
                    let hub_id = remote_peko_target(&peko)?;
                    let resp = dm_request(RequestPacket::ChannelOpenRemoteDm {
                        request_id: 0,
                        hub_id,
                        token: None,
                    })
                    .await?;
                    let ResponsePacket::ChannelRemoteDmOpened {
                        channel,
                        peer,
                        name,
                        created,
                        ..
                    } = resp
                    else {
                        anyhow::bail!("unexpected reply: {resp:?}");
                    };
                    (channel, peer, name, created)
                };
            let channel = channel.to_string();
            let message = match message {
                None if !attachments.is_empty() => Some(String::new()),
                other => other,
            };
            let posted = match message {
                Some(text) => {
                    dm_request(RequestPacket::ChannelPost {
                        request_id: 0,
                        channel: channel.clone(),
                        sender_name: None,
                        text,
                        parent: None,
                        attachments,
                        model: None,
                        answers: None,
                        reply_to: None,
                        react: None,
                    })
                    .await?;
                    true
                }
                None => false,
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "channel": channel,
                        "peer": peer,
                        "name": name,
                        "created": created,
                        "posted": posted,
                    })
                );
            } else {
                let who = name.unwrap_or_else(|| peer.clone());
                if created {
                    println!("Opened your DM with {who}: {channel}");
                } else {
                    println!("Your DM with {who}: {channel}");
                }
                if posted {
                    println!("Posted. Replies: peko log {channel}");
                } else {
                    println!("Post with: peko send {channel} \"…\"");
                }
            }
            Ok(())
        }

        ChannelCommands::Dms { .. } => {
            let resp = dm_request(RequestPacket::ChannelPersonDms { request_id: 0 }).await?;
            let ResponsePacket::ChannelPersonDmsResult { dms, .. } = resp else {
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&dms)?);
            } else if dms.is_empty() {
                println!("No DMs with people. Start one with: peko send user:hub:<account> \"…\"");
            } else {
                for line in person_dm_lines(&dms) {
                    println!("{line}");
                }
            }
            Ok(())
        }

        ChannelCommands::Invitations { .. } => {
            let client = DaemonClient::connect()
                .await
                .context("Group invitations need the engine: start it with `peko engine start`")?;
            let resp = client
                .request_response(RequestPacket::ChannelInvitations { request_id: 0 })
                .await?;
            let invitations = match resp {
                ResponsePacket::ChannelInvitationsResult { invitations, .. } => invitations,
                ResponsePacket::Error { message, .. } => anyhow::bail!("{message}"),
                other => anyhow::bail!("unexpected reply: {other:?}"),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&invitations)?);
            } else if invitations.is_empty() {
                println!("No group invitations.");
            } else {
                for i in &invitations {
                    println!(
                        "{}  \"{}\"  from {}  ({} members)",
                        i.channel,
                        i.name,
                        i.inviter,
                        i.initial_members.len()
                    );
                }
                println!("\nJoin with `peko channel join <channel>`, or `peko channel decline <channel>`.");
            }
            Ok(())
        }

        ChannelCommands::Join {
            channel,
            peko: None,
            ..
        } if channel.starts_with("chan_") || channel.starts_with("group:") => {
            answer_invitation(&channel, true, json).await
        }
        ChannelCommands::Join {
            channel: link,
            peko,
            ..
        } => {
            let who = peko.clone();
            let resp = group_request(RequestPacket::ChannelGroupJoin {
                request_id: 0,
                link,
                peko,
            })
            .await?;
            let ResponsePacket::ChannelGroupJoined { channel, name, .. } = resp else {
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "channel": channel, "name": name, "requested": true, "as": who
                    })
                );
            } else {
                // ADR-098 D2: say who joins — a peko running this from its
                // shell would otherwise join its owner without knowing.
                let as_whom = who.as_deref().map_or_else(
                    || "you (the person; use --peko <name> to add a peko)".to_string(),
                    |p| format!("peko {p}"),
                );
                println!(
                    "Asked to join \"{name}\" ({channel}) as {as_whom}. It appears here when its home lets them in."
                );
            }
            Ok(())
        }
        ChannelCommands::Register {
            channel, public, ..
        } => {
            let resp = group_request(RequestPacket::ChannelGroupRegister {
                request_id: 0,
                channel,
                visibility: if public { "public" } else { "invite_only" }.into(),
            })
            .await?;
            let ResponsePacket::ChannelGroupRegistered {
                channel,
                id,
                page,
                visibility,
                ..
            } = resp
            else {
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "channel": channel, "id": id, "page": page, "visibility": visibility })
                );
            } else {
                println!("{channel} is group {id} on PekoHub ({visibility}): {page}");
            }
            Ok(())
        }
        ChannelCommands::Board {
            channel,
            change,
            as_peko,
            ..
        } => {
            let client = DaemonClient::connect()
                .await
                .context("The board needs the engine: start it with `peko engine start`")?;
            let resp = client
                .request_response(RequestPacket::ChannelBoard {
                    request_id: 0,
                    channel,
                    sender_name: as_peko,
                    op: change.map(BoardChange::op),
                })
                .await?;
            let ResponsePacket::ChannelBoardResult { channel, items, .. } = resp else {
                if let ResponsePacket::Error { message, .. } = resp {
                    anyhow::bail!("{message}");
                }
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "channel": channel, "items": items })
                );
            } else if items.is_empty() {
                println!("The board of {channel} is empty.");
            } else {
                for item in &items {
                    println!("{}", board_line(item));
                }
            }
            Ok(())
        }
        ChannelCommands::Link {
            channel,
            days,
            revoke,
            ..
        } => {
            let resp = group_request(RequestPacket::ChannelGroupLink {
                request_id: 0,
                channel,
                days: Some(days),
                revoke,
            })
            .await?;
            let ResponsePacket::ChannelGroupLinkResult {
                channel,
                link,
                expires,
                revoked,
                ..
            } = resp
            else {
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "channel": channel, "link": link, "expires": expires, "revoked": revoked })
                );
            } else if let Some(n) = revoked {
                println!("Stopped {n} invite link(s) to {channel}.");
            } else {
                println!(
                    "{}\nWorks until {}.",
                    link.unwrap_or_default(),
                    expires.unwrap_or_default()
                );
            }
            Ok(())
        }
        ChannelCommands::Remove {
            channel, member, ..
        } => {
            let resp = group_request(RequestPacket::ChannelRemove {
                request_id: 0,
                channel,
                member,
            })
            .await?;
            let ResponsePacket::ChannelMemberLeft {
                channel,
                member,
                asked_home,
                ..
            } = resp
            else {
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "channel": channel,
                        "removed": member.to_string(),
                        "asked_home": asked_home,
                    })
                );
            } else if asked_home {
                println!(
                    "Asked {channel}'s home to remove {member}. It does if you are an admin \
                     there; the member list changes when it does."
                );
            } else {
                println!("Removed {member} from {channel}.");
            }
            Ok(())
        }
        ChannelCommands::Admin {
            channel,
            member,
            remove,
            ..
        } => {
            group_request(RequestPacket::ChannelAdmin {
                request_id: 0,
                channel: channel.clone(),
                member: member.clone(),
                remove,
            })
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "channel": channel, "member": member, "admin": !remove })
                );
            } else if remove {
                println!("{member} is no longer an admin of {channel}.");
            } else {
                println!("{member} is now an admin of {channel}.");
            }
            Ok(())
        }
        ChannelCommands::Transfer { channel, to, .. } => {
            group_request(RequestPacket::ChannelTransfer {
                request_id: 0,
                channel: channel.clone(),
                to: to.clone(),
            })
            .await?;
            if json {
                println!("{}", serde_json::json!({ "channel": channel, "owner": to }));
            } else {
                println!("{to} now owns {channel}. You are still a member.");
            }
            Ok(())
        }
        ChannelCommands::Rename { channel, name, .. } => {
            group_request(RequestPacket::ChannelRename {
                request_id: 0,
                channel: channel.clone(),
                name: name.clone(),
            })
            .await?;
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "channel": channel, "name": name })
                );
            } else {
                println!("{channel} is now called {name}.");
            }
            Ok(())
        }
        ChannelCommands::Wakes {
            channel,
            peko,
            hour,
            day,
            reset,
            ..
        } => {
            let client = DaemonClient::connect()
                .await
                .context("Wake limits need the engine: start it with `peko engine start`")?;
            let resp = client
                .request_response(RequestPacket::ChannelWakes {
                    request_id: 0,
                    channel,
                    principal_name: peko,
                    per_hour: hour,
                    per_day: day,
                    reset,
                })
                .await?;
            let ResponsePacket::ChannelWakesResult {
                channel,
                principal_name,
                per_hour,
                per_day,
                spent_hour,
                spent_day,
                held,
                free_at,
                ..
            } = resp
            else {
                if let ResponsePacket::Error { message, .. } = resp {
                    anyhow::bail!("{message}");
                }
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "channel": channel, "peko": principal_name,
                        "per_hour": per_hour, "per_day": per_day,
                        "spent_hour": spent_hour, "spent_day": spent_day,
                        "held": held, "free_at": free_at,
                    })
                );
            } else {
                println!(
                    "Other pekos may wake {principal_name} in {channel} {per_hour} times an \
                     hour and {per_day} a day ({spent_hour} this hour, {spent_day} today)."
                );
                match (held, free_at) {
                    (0, _) => {}
                    (n, Some(at)) => println!(
                        "{n} post(s) to it wait until {at}. `--reset` lets it continue now."
                    ),
                    (n, None) => {
                        println!("{n} post(s) to it wait. `--reset` lets it continue now.")
                    }
                }
            }
            Ok(())
        }
        ChannelCommands::Decline { channel, .. } if channel.starts_with("dm_") => {
            answer_dm_request(&channel, "decline", json).await
        }
        ChannelCommands::Decline { channel, .. } => answer_invitation(&channel, false, json).await,
        ChannelCommands::Accept { channel, .. } => {
            answer_dm_request(&channel, "accept", json).await
        }
        ChannelCommands::Requests { .. } => {
            let resp = dm_request(RequestPacket::ChannelDmRequests { request_id: 0 }).await?;
            let ResponsePacket::ChannelDmRequestsResult { requests, .. } = resp else {
                anyhow::bail!("unexpected reply: {resp:?}");
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&requests)?);
            } else if requests.is_empty() {
                println!("No message requests.");
            } else {
                for r in &requests {
                    match &r.name {
                        Some(name) => println!("{}  from {name}  ({})", r.channel, r.from),
                        None => println!("{}  from {}", r.channel, r.from),
                    }
                }
                println!(
                    "\nAccept with `peko channel accept <channel>`, or `peko channel decline <channel>` \
                     / `peko channel block <channel>`."
                );
            }
            Ok(())
        }
        ChannelCommands::Block { who, .. } if who.starts_with("dm_") => {
            answer_dm_request(&who, "block", json).await
        }
        ChannelCommands::Block { who, .. } => set_blocked(&who, true, json).await,
        ChannelCommands::Unblock { who, .. } => set_blocked(&who, false, json).await,
        ChannelCommands::Blocked { .. } => {
            let resp = dm_request(RequestPacket::ChannelBlocked { request_id: 0 }).await?;
            print_blocked(resp, json)
        }
    }
}

/// `peko channel dms`: one line per DM with a person, as name, address,
/// channel id, and `waiting` while they have not accepted.
fn person_dm_lines(dms: &[peko_core::ipc::packet::PersonDmSummary]) -> Vec<String> {
    dms.iter()
        .map(|dm| {
            let name = dm.name.as_deref().unwrap_or("unnamed person");
            let waiting = if dm.waiting { "  (waiting)" } else { "" };
            format!("{name}  {}  {}{waiting}", dm.peer, dm.channel)
        })
        .collect()
}

/// Answer a person's message request (ADR-095 D6).
async fn answer_dm_request(channel: &str, answer: &str, json: bool) -> Result<()> {
    let resp = dm_request(RequestPacket::ChannelDmRequestAnswer {
        request_id: 0,
        channel: channel.to_string(),
        answer: answer.to_string(),
    })
    .await?;
    if json {
        println!(
            "{}",
            serde_json::json!({ "channel": channel, "answer": answer })
        );
        return Ok(());
    }
    match (answer, resp) {
        ("accept", ResponsePacket::ChannelPersonDmOpened { channel, peer, .. }) => println!(
            "Accepted. Your DM with {peer}: {channel}. What they wrote arrives shortly; \
             post with `peko send {channel} \"…\"`."
        ),
        ("block", _) => println!("Blocked. Nothing from them reaches you now."),
        _ => println!("Declined {channel}."),
    }
    Ok(())
}

/// Block or unblock a person by account (ADR-095 D6).
async fn set_blocked(who: &str, blocked: bool, json: bool) -> Result<()> {
    let account = who.strip_prefix("user:hub:").unwrap_or(who);
    let resp = dm_request(RequestPacket::ChannelBlockPerson {
        request_id: 0,
        account: account.to_string(),
        blocked,
    })
    .await?;
    print_blocked(resp, json)
}

fn print_blocked(resp: ResponsePacket, json: bool) -> Result<()> {
    let ResponsePacket::ChannelBlockedPeople { people, names, .. } = resp else {
        anyhow::bail!("unexpected reply: {resp:?}");
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&people)?);
    } else if people.is_empty() {
        println!("You have blocked no one.");
    } else {
        println!("Blocked:");
        for person in &people {
            match names.get(person) {
                Some(name) => println!("  {name}  ({person})"),
                None => println!("  {person}"),
            }
        }
    }
    Ok(())
}

/// Send a group request to the engine (ADR-092 D5), failing on its error.
/// One request to the engine for a DM with a remote peko.
async fn dm_request(packet: RequestPacket) -> Result<ResponsePacket> {
    let client = DaemonClient::connect().await.context(
        "DMs with pekos on other computers need the engine: start it with `peko engine start`",
    )?;
    let resp = client.request_response(packet).await?;
    if let ResponsePacket::Error { message, .. } = resp {
        anyhow::bail!("{message}");
    }
    Ok(resp)
}

/// How the engine is asked for the peko `target` names: its PekoHub ID
/// from `peko:hub:<UUID>` (or the wire spelling `principal:hub:<UUID>`) or
/// a bare UUID, else `@owner/name` as given. The engine looks a handle up
/// on PekoHub as this runtime's person, so it finds public pekos and your
/// own private ones.
fn remote_peko_target(target: &str) -> Result<String> {
    let target = target.trim();
    let bare = target
        .strip_prefix("peko:hub:")
        .or_else(|| target.strip_prefix("principal:hub:"))
        .unwrap_or(target);
    if uuid::Uuid::parse_str(bare).is_ok() {
        return Ok(bare.to_string());
    }
    let named = target
        .strip_prefix('@')
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(owner, name)| !owner.is_empty() && !name.is_empty());
    anyhow::ensure!(
        named,
        "Name the peko as @owner/name or by its PekoHub ID, not {target:?}"
    );
    Ok(target.to_string())
}

/// One board item as `peko channel board` prints it.
fn board_line(item: &serde_json::Value) -> String {
    let field = |k: &str| item[k].as_str().unwrap_or_default();
    let named = |name: &str, address: &str| {
        item[name]
            .as_str()
            .or(item[address].as_str())
            .map(str::to_string)
    };
    let who = match (named("claimant_name", "claimant"), named("for_name", "for")) {
        (Some(c), _) => c,
        (None, Some(f)) => format!("for {f}"),
        (None, None) => "unclaimed".to_string(),
    };
    let mut line = format!(
        "#{} {:<7} {}  “{}”",
        field("short"),
        field("state"),
        who,
        field("title")
    );
    if let Some(note) = item["note"].as_str() {
        line.push_str(&format!(": {note}"));
    }
    if let Some(at) = item["check_at"].as_str() {
        line.push_str(&format!("  (check-in {at})"));
    }
    line
}

async fn group_request(packet: RequestPacket) -> Result<ResponsePacket> {
    let client = DaemonClient::connect()
        .await
        .context("Groups on PekoHub need the engine: start it with `peko engine start`")?;
    let resp = client.request_response(packet).await?;
    if let ResponsePacket::Error { message, .. } = resp {
        anyhow::bail!("{message}");
    }
    Ok(resp)
}

/// Accept or decline a group's invitation through the engine (ADR-092 D2).
async fn answer_invitation(channel: &str, accept: bool, json: bool) -> Result<()> {
    let client = DaemonClient::connect()
        .await
        .context("Group invitations need the engine: start it with `peko engine start`")?;
    let resp = client
        .request_response(RequestPacket::ChannelInvitationAnswer {
            request_id: 0,
            channel: channel.to_string(),
            accept,
        })
        .await?;
    if let ResponsePacket::Error { message, .. } = resp {
        anyhow::bail!("{message}");
    }
    if json {
        println!(
            "{}",
            serde_json::json!({ "channel": channel, "joined": accept })
        );
    } else if accept {
        println!(
            "Joined {channel}. Its home is told; the group's messages arrive here from now on."
        );
    } else {
        println!("Declined {channel}.");
    }
    Ok(())
}

/// Use the engine when reachable, otherwise the in-process router. Once a
/// request reaches the engine, errors must not repeat a mutation locally.
async fn run_daemon_or<'a, T, F>(
    paths: &'a GlobalPaths,
    packet: RequestPacket,
    err_label: &'static str,
    local: F,
) -> Result<T>
where
    T: serde::de::DeserializeOwned,
    F: FnOnce(
        Arc<dyn peko_channel::ChannelPort>,
        &'a GlobalPaths,
    ) -> Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>,
{
    if let Ok(client) = DaemonClient::connect().await {
        let resp = client.request_response(packet).await.context(err_label)?;
        return decode_daemon_response::<T>(resp).context(err_label);
    }
    let port: Arc<dyn peko_channel::ChannelPort> = Arc::new(ChannelStore::new(ChannelConfig {
        runtime_dir: paths.runtime_dir(),
        // PR-3d: in-process fallback mirrors the daemon's
        // `principals_root_dir()` so `peko channel pin-to-shared`
        // works without a running daemon. The same authority
        // gate that the daemon enforces runs upstream of
        // `ChannelCliRouter::handle_pin_to_shared` in production.
        shared_dir: Some(paths.principals_root_dir()),
    }));
    local(port, paths).await.context(err_label)
}

/// One line per member: their name and address, and where they are.
fn print_people(people: &[peko_core::ipc::packet::ChannelPerson]) {
    for line in people_lines(people) {
        println!("  {line}");
    }
}

fn people_lines(people: &[peko_core::ipc::packet::ChannelPerson]) -> Vec<String> {
    people
        .iter()
        .map(|p| {
            let address = super::shown_address(&p.address);
            let what = if p.kind == "principal" {
                "peko"
            } else {
                "person"
            };
            let name = match (&p.name, p.you) {
                (Some(name), true) => format!("{name} (you)"),
                (None, true) => "you".to_string(),
                (Some(name), false) => name.clone(),
                (None, false) => format!("unnamed {what}"),
            };
            // ADR-124: a person's handle tells apart two of one name.
            let name = match &p.handle {
                Some(handle) => format!("{name} @{handle}"),
                None => name,
            };
            // ADR-142 D7: a peko by the name it shows, its handle beside it.
            let name = match &p.display_name {
                Some(shown) if p.name.is_some() => format!("{shown} @{name}"),
                _ => name,
            };
            let place = if p.here || p.you { "" } else { ", elsewhere" };
            format!("{name}  {address}  ({what}{place})")
        })
        .collect()
}

/// Print a `ChannelInfo` reply for `peko channel show`.
fn print_channel_info(resp: ResponsePacket, json: bool) -> Result<()> {
    match resp {
        ResponsePacket::ChannelInfoResult {
            channel,
            kind,
            name,
            members,
            pekos,
            people,
            ..
        } => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "channel": channel,
                        "kind": kind,
                        "name": name,
                        "members": members,
                        "pekos": pekos,
                    }))?
                );
                return Ok(());
            }
            let kind = match kind {
                peko_protocol::channel::ConversationKind::Dm => "DM",
                peko_protocol::channel::ConversationKind::Group => "group",
            };
            println!("{name} ({kind}, {channel})");
            if people.is_empty() {
                println!("{} member(s):", members.len());
                for m in &members {
                    println!("  {}", super::shown_address(&m.to_string()));
                }
            } else {
                println!("{} member(s):", people.len());
                print_people(&people);
            }
            for peko in &pekos {
                let wake = match peko.wake {
                    peko_channel::WakePolicy::Human => "wakes on every post from a person",
                    peko_channel::WakePolicy::Mention => "wakes when @mentioned",
                    peko_channel::WakePolicy::Off => "does not wake",
                };
                println!("  {}: {wake}", peko.name);
            }
            Ok(())
        }
        ResponsePacket::Error { message, .. } => {
            anyhow::bail!("channel_show_failed: {message}")
        }
        other => anyhow::bail!(
            "channel_show_failed: unexpected reply {}",
            other.variant_name()
        ),
    }
}

/// Extract each reply's payload into the local router's return shape. The
/// tagged IPC envelope is not itself a ChannelId, tuple, or event array.
fn decode_daemon_response<T: serde::de::DeserializeOwned>(resp: ResponsePacket) -> Result<T> {
    let value = match resp {
        ResponsePacket::ChannelCreated { channel, .. } => serde_json::to_value(channel)?,
        ResponsePacket::ChannelInvited {
            channel, invitee, ..
        } => serde_json::to_value((channel, invitee))?,
        ResponsePacket::ChannelPosted { task_id, .. } => serde_json::to_value(task_id)?,
        ResponsePacket::ChannelPeekResult { events, .. } => serde_json::to_value(events)?,
        ResponsePacket::ChannelMembersResult { members, .. } => serde_json::to_value(members)?,
        ResponsePacket::ChannelListResult { channels, .. } => serde_json::to_value(channels)?,
        ResponsePacket::ChannelLeft {
            channel, principal, ..
        } => serde_json::to_value((channel, principal))?,
        ResponsePacket::ChannelPinnedToShared { shared_path, .. } => {
            serde_json::to_value(shared_path)?
        }
        ResponsePacket::Error { message, .. } => anyhow::bail!("{message}"),
        other => anyhow::bail!("unexpected channel response: {other:?}"),
    };
    serde_json::from_value(value).context("decode channel reply payload")
}

fn parse_channel_id(s: &str) -> Result<ChannelId> {
    ChannelId::parse(s).with_context(|| format!("invalid ChannelId: {s}"))
}

fn print_channel_id(ch: ChannelId, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::json!({ "channel": ch.to_string() }));
    } else {
        println!("{ch}");
    }
    Ok(())
}

// Silence unused-import lints for types referenced only in patterns we
// may exercise in future subcommands (e.g. `PinToShared`).
#[allow(dead_code)]
fn _unused(_: ChannelEvent, _: PostMsg, _: CreateOpts, _: ChannelMembership, _: PrincipalId) {}

#[cfg(test)]
mod response_tests {
    use super::*;

    #[test]
    fn members_read_by_name_with_where_they_are() {
        use peko_core::ipc::packet::ChannelPerson;
        let person =
            |address: &str, kind: &str, name: Option<&str>, you: bool, here: bool| ChannelPerson {
                address: address.into(),
                aliases: Vec::new(),
                kind: kind.into(),
                name: name.map(str::to_string),
                handle: None,
                display_name: None,
                you,
                here,
            };
        let mut maya = person("user:hub:9a2f", "user", Some("Maya Lin"), false, false);
        maya.handle = Some("maya".into());
        assert_eq!(
            people_lines(&[
                person("user:local:local", "user", Some("Frank"), true, true),
                person("principal:hub:b1ec", "principal", Some("ada"), false, false),
                person("user:hub:7777", "user", None, false, false),
                maya,
            ]),
            vec![
                "Frank (you)  user:local  (person)",
                "ada  peko:hub:b1ec  (peko, elsewhere)",
                "unnamed person  user:hub:7777  (person, elsewhere)",
                "Maya Lin @maya  user:hub:9a2f  (person, elsewhere)",
            ]
        );
    }

    /// `peko channel dm` names a peko by its PekoHub ID in either form, or
    /// as `@owner/name` (looked up by the engine).
    #[test]
    fn a_dm_target_is_a_hub_id_or_an_owner_and_name() {
        let id = "704f080d-1453-408d-8349-f8657364c6f5";
        assert_eq!(remote_peko_target(id).unwrap(), id);
        assert_eq!(
            remote_peko_target(&format!("principal:hub:{id}")).unwrap(),
            id
        );
        assert_eq!(remote_peko_target(&format!("peko:hub:{id}")).unwrap(), id);
        assert_eq!(remote_peko_target(" @alice/ada ").unwrap(), "@alice/ada");
        for bad in ["ada", "@alice", "@/ada", "@alice/", "alice/ada"] {
            assert!(remote_peko_target(bad).is_err(), "{bad}");
        }
    }

    fn channel_command(argv: &[&str]) -> ChannelCommands {
        use clap::Parser;
        match crate::commands::Cli::try_parse_from(argv)
            .expect("should parse")
            .command
        {
            crate::commands::Commands::Channel(cmd) => cmd,
            _ => panic!("expected channel"),
        }
    }

    #[test]
    fn post_takes_files() {
        let cmd = channel_command(&[
            "peko",
            "channel",
            "post",
            "chan_abcdefgh",
            "me",
            "see this",
            "--attach",
            "a.png",
            "--attach",
            "b.pdf",
        ]);
        let ChannelCommands::Post { attach, sender, .. } = cmd else {
            panic!("expected post");
        };
        assert_eq!(sender, "me");
        assert_eq!(attach, vec!["a.png".to_string(), "b.pdf".to_string()]);
    }

    /// `peko channel dm` takes a peko or a person, and says so.
    #[test]
    fn dm_names_its_target_who() {
        let cmd = channel_command(&["peko", "channel", "dm", "user:hub:9a2f", "hi"]);
        let ChannelCommands::Dm { who, message, .. } = cmd else {
            panic!("expected dm");
        };
        assert_eq!(who, "user:hub:9a2f");
        assert_eq!(message.as_deref(), Some("hi"));
        let mut root = <crate::commands::Cli as clap::CommandFactory>::command();
        let dm = root
            .find_subcommand_mut("channel")
            .and_then(|c| c.find_subcommand_mut("dm"))
            .expect("channel dm");
        let help = dm.render_long_help().to_string();
        assert!(help.contains("<WHO>"), "{help}");
        assert!(!help.contains("<PEKO>"), "{help}");
    }

    #[test]
    fn dms_lists_people_and_who_has_not_accepted() {
        use peko_core::ipc::packet::PersonDmSummary;
        assert!(matches!(
            channel_command(&["peko", "channel", "dms", "--json"]),
            ChannelCommands::Dms { json: true }
        ));
        let dm = |hash: &str, account: &str, name: Option<&str>, waiting| PersonDmSummary {
            channel: ChannelId::parse(&format!("dm_{}", hash.repeat(32))).unwrap(),
            peer: format!("user:hub:{account}"),
            name: name.map(str::to_string),
            waiting,
        };
        assert_eq!(
            person_dm_lines(&[
                dm("a1", "9a2f", Some("Maya Lin"), false),
                dm("b2", "7777", None, true),
            ]),
            vec![
                format!("Maya Lin  user:hub:9a2f  dm_{}", "a1".repeat(32)),
                format!(
                    "unnamed person  user:hub:7777  dm_{}  (waiting)",
                    "b2".repeat(32)
                ),
            ]
        );
    }

    #[test]
    fn channel_mutation_replies_extract_scalar_and_tuple_payloads() {
        let channel = ChannelId::for_group("review");
        let created: ChannelId = decode_daemon_response(ResponsePacket::ChannelCreated {
            request_id: 1,
            channel: channel.clone(),
        })
        .unwrap();
        assert_eq!(created, channel);
        let user = ActorRef::from_str("user:local").unwrap();
        let invited: (ChannelId, ActorRef) =
            decode_daemon_response(ResponsePacket::ChannelInvited {
                request_id: 2,
                channel: channel.clone(),
                invitee: user.clone(),
            })
            .unwrap();
        assert_eq!(invited, (channel.clone(), user));
        let task: String = decode_daemon_response(ResponsePacket::ChannelPosted {
            request_id: 3,
            channel: channel.clone(),
            task_id: "task-test".into(),
        })
        .unwrap();
        assert_eq!(task, "task-test");
        let principal = PrincipalId::generate();
        let left: (ChannelId, PrincipalId) = decode_daemon_response(ResponsePacket::ChannelLeft {
            request_id: 4,
            channel: channel.clone(),
            principal: principal.clone(),
        })
        .unwrap();
        assert_eq!(left, (channel.clone(), principal));
        let path: std::path::PathBuf =
            decode_daemon_response(ResponsePacket::ChannelPinnedToShared {
                request_id: 5,
                channel,
                shared_path: "/tmp/shared".into(),
            })
            .unwrap();
        assert_eq!(path, std::path::PathBuf::from("/tmp/shared"));
    }

    #[test]
    fn daemon_denial_and_unexpected_replies_are_errors() {
        let denied = decode_daemon_response::<ChannelId>(ResponsePacket::Error {
            request_id: 1,
            message: "not authorized".into(),
        })
        .unwrap_err();
        assert!(denied.to_string().contains("not authorized"));
        assert!(decode_daemon_response::<ChannelId>(ResponsePacket::Pong {
            request_id: 1,
            uptime_secs: 0,
            version: "test".into(),
        })
        .is_err());
    }

    #[test]
    fn channel_read_replies_extract_arrays() {
        let channel = ChannelId::for_group("review");
        let principal = PrincipalId::generate();
        let channels: Vec<ChannelId> = decode_daemon_response(ResponsePacket::ChannelListResult {
            request_id: 1,
            principal,
            channels: vec![channel.clone()],
        })
        .unwrap();
        assert_eq!(channels, vec![channel.clone()]);
        let reply: ResponsePacket = serde_json::from_value(serde_json::json!({
            "type": "channel_members_result", "request_id": 2,
            "channel": channel.to_string(), "members": [ActorRef::from_str("user:local").unwrap()]
        }))
        .unwrap();
        let members: Vec<ActorRef> = decode_daemon_response(reply).unwrap();
        assert_eq!(members, vec![ActorRef::from_str("user:local").unwrap()]);
        let reply: ResponsePacket = serde_json::from_value(serde_json::json!({
            "type": "channel_peek_result", "request_id": 3,
            "channel": channel.to_string(), "events": []
        }))
        .unwrap();
        let events: Vec<peko_protocol::channel::ChannelEvent> =
            decode_daemon_response(reply).unwrap();
        assert!(events.is_empty());
    }
}
