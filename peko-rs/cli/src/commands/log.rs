//! `peko log` — Inspect Principal chat history
//!
//! Reads a peer's conversation thread with a Principal. The default view
//! is the **owner-root view**: the conversation running on the
//! principal's owner behalf. Pass `--peer` to read a specific peer's
//! thread.
//!
//! Privacy contract (ADR-042):
//! - The owner can read any peer's thread.
//! - A non-owner peer can only read their own thread (matched by an
//!   exact `ActorRef`).
//! - There is no `peko session` command and there will never be one.
//!   This is the only user-facing way to inspect a principal's
//!   consumer-visible conversation without running a turn.
//!
//! Internally the read path walks the peer's **DM channel** log
//! (sprint 3 Phase 11 — `dm-<peer_child_slug>`, provisioned on first
//! contact; `principal_log` IPC → `find_peer_dm_channel` →
//! `peek_with_ids`, `Posted` events only), distinct from the
//! principal's mutable session JSONL working memory. Pre-Phase-11
//! chat-log history stays on disk but is no longer read here.
//!
//! Group channels (`peko log group:<slug>`) bypass the principal
//! privacy model: the channel log is read directly via the
//! `ChannelPeek` IPC, authors rendered verbatim. Reads are
//! membership-gated against the caller's `-U` user identity
//! (ADR-049 D6) — a non-member is refused by the daemon.
//!
//! A person (`peko log user:hub:<account>`) or a channel id (`dm_…`,
//! `chan_…`) is read the same way, with authors shown by name where
//! the engine knows one.

use crate::commands::{parse_conversation, parse_recipient, Conversation, GlobalPaths, Recipient};
use anyhow::{Context, Result};
use clap::Args;
use peko_core::ipc::packet::{PrincipalLogMessage, RequestPacket, RunFailureInfo};
use peko_core::ipc::{DaemonClient, ResponsePacket};
use peko_protocol::channel::ChannelEvent;
use std::str::FromStr;

/// `peko log [OPTIONS] <TARGET>`
///
/// Examples:
///   peko log my-peko
///   peko log my-peko --limit 100
///   peko log my-peko --since 24h
///   peko log my-peko --watch
///   peko log my-peko --peer user:hub:<id>
///   peko log my-peko --json | jq '.[].sender'
///   peko log user:hub:<account>
///   peko log group:eng --watch
#[derive(Args)]
#[command(disable_version_flag = true)]
pub struct LogCommand {
    /// A peko's name, a person as `user:hub:<account>`, a group as
    /// `group:<slug>`, or a DM or group by its channel id
    #[arg(value_name = "TARGET")]
    pub principal: String,

    /// Read the peko's conversation with someone else: `user:local`,
    /// `user:hub:<id>`, `peko:local:<id>` or `peko:hub:<id>`. Defaults
    /// to your own conversation.
    #[arg(long, value_name = "SUBJECT")]
    pub peer: Option<String>,

    /// Cap on number of messages returned (default 50, max 1000).
    /// Hard cap: a single page. Use `--all` to drain older pages, or
    /// `--cursor` to page manually. Ignored with `--watch`.
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,

    /// Only messages newer than the duration. Accepts `<N>h`, `<N>d`,
    /// `<N>m`, `<N>s` (e.g., `24h`, `7d`, `30m`, `3600s`). Ignored
    /// with `--watch`.
    #[arg(long, value_name = "DURATION")]
    pub since: Option<String>,

    /// Case-insensitive substring filter on message text. Combines
    /// with paging: the engine walks older pages until the page fills
    /// or the log is exhausted. Ignored with `--watch`.
    #[arg(long, value_name = "TEXT")]
    pub search: Option<String>,

    /// Only messages by this author, written exactly as the log shows
    /// it (for example `user:local`). Ignored with `--watch`.
    #[arg(long, value_name = "AUTHOR")]
    pub author: Option<String>,

    /// Opaque pagination cursor returned by a prior `peko log`
    /// call's `next_cursor` field. Pairs with `--limit` to walk
    /// older messages without overlap or gaps. With `--watch`, seeds
    /// the replay start (only rows newer than the cursor replay).
    #[arg(long, value_name = "CURSOR")]
    pub cursor: Option<String>,

    /// Drain ALL pages (bounded multi-page loop) instead of a single
    /// page. Ignored with `--watch`.
    #[arg(long)]
    pub all: bool,

    /// Block and stream new messages live (replay newer than
    /// `--cursor` first, then live rows as they're posted).
    /// Heartbeats keep a quiet thread's stream alive.
    #[arg(long)]
    pub watch: bool,

    /// Follow everything the peko posts in every one-to-one
    /// conversation, each line naming whom it went to. For a script
    /// that relays a peko's conversations to another service. Only the
    /// peko's owner can. With `--since`, the peko's posts newer than the
    /// duration come first. With `--json`: NDJSON, one
    /// `{"to", "channel", "message"}` object per line.
    #[arg(long, conflicts_with_all = ["peer", "watch", "cursor", "all", "limit", "search", "author"])]
    pub sent: bool,

    /// Emit the raw chat-message array (with `next_cursor` /
    /// `has_more`) as JSON. With `--watch`: NDJSON — one message
    /// object per line.
    #[arg(long)]
    pub json: bool,
}

/// Handle the `peko log` command. Without flags: one page (engine
/// default 50). `--limit N` is a hard cap on that single page; `--all`
/// opts into the multi-page drain (bounded so a runaway caller can't
/// pin the engine forever); `--cursor` pages older messages manually.
/// `--watch` streams: replay newer than `--cursor`, then live rows.
pub async fn handle_log(cmd: LogCommand, _paths: &GlobalPaths, json: bool) -> Result<()> {
    let LogCommand {
        principal,
        peer,
        limit,
        since,
        search,
        author,
        cursor,
        all,
        watch,
        sent,
        json: cmd_json,
    } = cmd;

    let peer_subject = match peer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_subject(s)?),
        None => None,
    };

    let since_secs = match since.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => Some(parse_duration_secs(s)?),
        None => None,
    };

    let use_json = cmd_json || json;

    // Group recipients (`group:<slug>`): read the channel's log
    // directly — no principal, no thread privacy check. Reads are
    // membership-gated (ADR-049 D6, amended by ADR-057): the daemon
    // derives the reader's identity from the connection and refuses
    // unless it is a channel member.
    if let Recipient::Group(slug) = parse_recipient(&principal) {
        if peer_subject.is_some() {
            anyhow::bail!("--peer applies to peko threads, not group channels");
        }
        let client = DaemonClient::connect()
            .await
            .context("Engine is not running. Start it with: peko engine start")?;
        let log = ChannelLog::group(&slug);
        return handle_channel_log(
            &client, &log, limit, since_secs, search, author, cursor, all, watch, use_json,
        )
        .await;
    }

    // A person or a channel id: the same read, authors by name.
    if let Some(conversation) = parse_conversation(&principal) {
        refuse_peko_only_flags(peer_subject.is_some(), sent, all)?;
        let client = DaemonClient::connect()
            .await
            .context("Engine is not running. Start it with: peko engine start")?;
        let log = ChannelLog::conversation(&client, conversation).await?;
        return handle_channel_log(
            &client, &log, limit, since_secs, search, author, cursor, all, watch, use_json,
        )
        .await;
    }

    let client = DaemonClient::connect()
        .await
        .context("Engine is not running. Start it with: peko engine start")?;

    if sent {
        let since = since_secs.map(|secs| {
            (chrono::Utc::now() - chrono::Duration::seconds(secs as i64))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        });
        return watch_sent(&client, &principal, since, use_json).await;
    }

    if watch {
        if limit.is_some() || since_secs.is_some() || all {
            eprintln!(
                "[peko] --watch ignores --limit/--since/--all; use --cursor to seed the replay"
            );
        }
        if search.is_some() || author.is_some() {
            eprintln!("[peko] --watch ignores --search/--author");
        }
        return watch_principal_log(&client, &principal, peer_subject, cursor, use_json).await;
    }

    let mut cursor = cursor.filter(|c| !c.is_empty());
    let mut accumulated: Vec<PrincipalLogMessage> = Vec::new();
    let mut resolved_peer: Option<peko_auth::ActorRef> = None;
    let mut run_failure: Option<RunFailureInfo> = None;
    // Without `--all`, `--limit` messages are read (50 by default): one
    // page, or more when long messages made the engine's pages short
    // (a page fits one packet). With `--all`, pages drain until
    // `has_more` is false.
    const MAX_PAGES: usize = 25;
    let wanted = limit.unwrap_or(50).clamp(1, 1000);
    for _ in 0..MAX_PAGES {
        let limit = if all {
            limit
        } else {
            Some(wanted.saturating_sub(accumulated.len()))
        };
        match client
            .principal_log(
                principal.clone(),
                peer_subject.clone(),
                limit,
                since_secs,
                cursor.clone(),
                search.clone(),
                author.clone(),
            )
            .await?
        {
            ResponsePacket::PrincipalLog {
                name: _,
                peer: page_peer,
                messages,
                next_cursor,
                has_more,
                run_failure: page_failure,
                ..
            } => {
                resolved_peer = Some(page_peer);
                // The first (newest) page carries the conversation's state.
                if run_failure.is_none() {
                    run_failure = page_failure;
                }
                // Each page is older than the ones before it.
                let mut page = messages;
                page.append(&mut accumulated);
                accumulated = page;
                cursor = next_cursor;
                if cursor.is_none() || !has_more || (!all && accumulated.len() >= wanted) {
                    break;
                }
            }
            ResponsePacket::Error { message, .. } => {
                return Err(anyhow::anyhow!("peko log failed: {message}"));
            }
            other => return Err(peko_core::ipc::unexpected_response(&other)),
        }
    }

    let resolved_peer =
        resolved_peer.ok_or_else(|| anyhow::anyhow!("peko log: no pages received from engine"))?;
    // ADR-089 D5: a failed last run is shown beside the conversation, as
    // a status line — it is not one of its messages.
    let failure_line = run_failure.as_ref().map(format_run_failure);

    if use_json {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Out<'a> {
            principal: &'a str,
            peer: &'a str,
            next_cursor: &'a Option<String>,
            has_more: bool,
            messages: &'a [PrincipalLogMessage],
            #[serde(skip_serializing_if = "Option::is_none")]
            run_failure: Option<&'a RunFailureInfo>,
        }
        let json = serde_json::to_string_pretty(&Out {
            principal: &principal,
            peer: &resolved_peer.to_string(),
            next_cursor: &cursor,
            has_more: cursor.is_some(),
            messages: &accumulated,
            run_failure: run_failure.as_ref(),
        })?;
        println!("{json}");
    } else if accumulated.is_empty() {
        let peer = super::shown_address(&resolved_peer.to_string());
        println!("📭 No messages with '{peer}' on peko '{principal}'.");
    } else {
        let peer = super::shown_address(&resolved_peer.to_string());
        println!("📜 Peko '{principal}' — conversation with '{peer}':");
        for msg in &accumulated {
            render_chat_message(msg);
        }
        if let Some(next) = cursor.as_ref() {
            println!(
                "… (more pages available; re-run with --cursor {next:?} to read older messages)"
            );
        }
    }
    if let (false, Some(line)) = (use_json, failure_line) {
        println!("{line}");
    }
    Ok(())
}

/// `— last run failed at 10:42 (provider unreachable): … —`: a status
/// line under the conversation, not a message in it.
fn format_run_failure(failure: &RunFailureInfo) -> String {
    let at = chrono::DateTime::parse_from_rfc3339(&failure.at)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| failure.at.clone());
    let why = match failure.kind.as_str() {
        "peko_limit" => "the peko's spending limit",
        "provider_quota" => "the provider's quota",
        "provider_unreachable" => "provider unreachable",
        _ => "failed",
    };
    match failure.next_attempt_at.as_deref().map(local_minute) {
        Some(next) => format!(
            "— waiting since {at} ({why}); it continues on its own, next try {next}: {} —",
            failure.message
        ),
        None => format!("— last run failed at {at} ({why}): {} —", failure.message),
    }
}

fn local_minute(rfc3339: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(rfc3339)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| rfc3339.to_string())
}

/// `peko log --watch`: replay rows newer than `--cursor`, then render
/// live rows as they're appended. Human mode reuses
/// `render_chat_message`; `--json` emits NDJSON (one message object
/// per line). Heartbeats are ignored; a lagged broadcast surfaces the
/// engine's resync error; stream end (engine shutdown) is a clean
/// exit. Ctrl-C kills the process via the default SIGINT behavior.
async fn watch_principal_log(
    client: &DaemonClient,
    principal: &str,
    peer: Option<peko_auth::ActorRef>,
    cursor: Option<String>,
    use_json: bool,
) -> Result<()> {
    let since_cursor = cursor.filter(|c| !c.is_empty());
    let mut stream = client
        .principal_log_watch(principal.to_string(), peer, since_cursor)
        .await?;
    loop {
        match stream.next().await {
            Some(ResponsePacket::PrincipalLogAppended { message, .. }) => {
                if use_json {
                    println!("{}", serde_json::to_string(&message)?);
                } else {
                    render_chat_message(&message);
                }
                use std::io::Write as _;
                std::io::stdout().flush()?;
            }
            Some(ResponsePacket::Heartbeat { .. }) => {}
            Some(ResponsePacket::Error { message, .. }) => {
                return Err(anyhow::anyhow!("peko log --watch failed: {message}"));
            }
            Some(_) => {}
            None => {
                eprintln!("[peko] log watch stream closed (engine shutdown)");
                return Ok(());
            }
        }
    }
}

/// `peko log <peko> --sent`: everything the peko posts in its
/// one-to-one conversations, as it posts it.
async fn watch_sent(
    client: &DaemonClient,
    principal: &str,
    since: Option<String>,
    use_json: bool,
) -> Result<()> {
    let mut stream = client
        .principal_sent_watch(principal.to_string(), since)
        .await?;
    loop {
        match stream.next().await {
            Some(ResponsePacket::PrincipalSentAppended {
                to,
                channel,
                message,
                ..
            }) => {
                if use_json {
                    println!("{}", sent_row_json(&to, &channel, &message)?);
                } else {
                    println!("→ {}", to.canonical_address());
                    render_chat_message(&message);
                }
                use std::io::Write as _;
                std::io::stdout().flush()?;
            }
            Some(ResponsePacket::Heartbeat { .. }) => {}
            Some(ResponsePacket::Error { message, .. }) => {
                return Err(anyhow::anyhow!("peko log --sent failed: {message}"));
            }
            Some(_) => {}
            None => {
                eprintln!("[peko] stream closed (engine shutdown)");
                return Ok(());
            }
        }
    }
}

/// One `--sent --json` line.
fn sent_row_json(
    to: &peko_auth::ActorRef,
    channel: &str,
    message: &PrincipalLogMessage,
) -> Result<String> {
    Ok(serde_json::to_string(&serde_json::json!({
        "to": to.canonical_address(),
        "channel": channel,
        "message": message,
    }))?)
}

/// `peko log group:<slug>`: read the group channel's log directly via
/// the `ChannelPeek` IPC. ADR-057: the reader's identity is derived
/// server-side from the connection — the engine membership-gates the
/// read against it (ADR-049 D6, amended).
///
/// Flag mapping onto what ChannelPeek actually supports:
/// - `--limit N` → server-side tail read: the newest N rows
///   (default 50, cap 1000) without a full log scan.
/// - `--cursor N` → page further back: rows strictly older than
///   line N (pairs with the `next_cursor` hint printed after a page).
/// - `--since <dur>` → client-side timestamp filter on `at` (applied
///   to the returned page).
/// - `--all` → no-op (a single tail page per call).
/// - `--watch` → 2s poll loop that advances its cursor via the
///   response's `event_ids`, so each poll reads only the delta
///   (see `watch_group_log`).
///
/// Only `Posted` rows render, as `[<ts>] <author>: <text>` with the
/// author verbatim — group authors are raw ids (principal ids or
/// ActorRef wire forms), not thread peers, so no ActorRef mapping.
#[allow(clippy::too_many_arguments)]
async fn handle_channel_log(
    client: &DaemonClient,
    log: &ChannelLog,
    limit: Option<usize>,
    since_secs: Option<u64>,
    search: Option<String>,
    author: Option<String>,
    cursor: Option<String>,
    all: bool,
    watch: bool,
    use_json: bool,
) -> Result<()> {
    let channel = log.channel.as_str();
    if watch {
        let watch_flag = log.watch_flag;
        if limit.is_some() || since_secs.is_some() || all {
            eprintln!(
                "[peko] {watch_flag} ignores --limit/--since/--all; use --cursor to seed the replay"
            );
        }
        if search.is_some() || author.is_some() {
            eprintln!("[peko] {watch_flag} ignores --search/--author");
        }
        return watch_group_log(client, log, cursor, use_json).await;
    }

    let cap = limit.unwrap_or(50).clamp(1, 1000);
    let searching = search.is_some() || author.is_some();
    let (rows, _last_id, has_more, resume_before) = peek_group_posted_rows(
        client,
        channel,
        None,
        Some(cap),
        cursor.filter(|c| !c.is_empty()),
        search,
        author,
    )
    .await?;
    let cutoff = since_secs.map(|s| chrono::Utc::now() - chrono::Duration::seconds(s as i64));
    let rows: Vec<&(String, String, String, String)> = rows
        .iter()
        .filter(|(_, at, _, _)| match cutoff {
            Some(cut) => chrono::DateTime::parse_from_rfc3339(at)
                .map(|dt| dt >= cut)
                .unwrap_or(true), // unparseable timestamps are kept
            None => true,
        })
        .collect();
    // Paging-back cursor: search mode must resume from the oldest
    // SCANNED line (matches are sparse), plain tail reads resume from
    // the oldest RETURNED line.
    let next_cursor = if has_more {
        if searching {
            resume_before
        } else {
            rows.first().map(|(id, _, _, _)| id.clone())
        }
    } else {
        None
    };

    if use_json {
        let messages: Vec<serde_json::Value> = rows
            .iter()
            .map(|(id, at, author, text)| group_row_json(id, at, author, text))
            .collect();
        let out = serde_json::json!({
            "channel": channel,
            "messages": messages,
            "has_more": has_more,
            "next_cursor": next_cursor,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if rows.is_empty() {
        println!("📭 No messages {}.", log.empty);
    } else {
        println!("📜 {}:", log.heading);
        for (_, at, author, text) in &rows {
            render_group_row(at, log.shown_author(author), text);
        }
        if let Some(next) = next_cursor {
            println!("… (older messages available; re-run with --cursor {next:?} to page back)");
        }
    }
    Ok(())
}

/// Group `--watch`: polls `ChannelPeek` every 2s with a `since`
/// cursor advanced by the response's `event_ids`, so each poll reads
/// only the newly appended lines instead of re-scanning the whole
/// log. (The raw `ChannelEventsWatch` stream stays unused here: it
/// has no heartbeats and would die at the CLI's 60s per-packet idle
/// timeout on a quiet channel — see ADR-049 Phase 4.) An engine that
/// predates `event_ids` (parallel-length mismatch) falls back to the
/// legacy count-based diff. Ctrl-C exits via default SIGINT.
async fn watch_group_log(
    client: &DaemonClient,
    log: &ChannelLog,
    cursor: Option<String>,
    use_json: bool,
) -> Result<()> {
    let channel = log.channel.as_str();
    let mut since = cursor.filter(|c| !c.is_empty());
    // Legacy fallback (pre-`event_ids` daemon): re-read from scratch
    // and skip the count of rows already printed.
    let mut legacy_printed: Option<usize> = None;
    loop {
        let (rows, last_raw_id, _, _) =
            peek_group_posted_rows(client, channel, since.clone(), None, None, None, None).await?;
        match legacy_printed {
            Some(printed) => {
                for (id, at, author, text) in rows.iter().skip(printed) {
                    print_group_row(log, id, at, author, text, use_json)?;
                }
                legacy_printed = Some(rows.len());
            }
            None => match last_raw_id {
                Some(id) => {
                    for (row_id, at, author, text) in &rows {
                        print_group_row(log, row_id, at, author, text, use_json)?;
                    }
                    since = Some(id);
                }
                None if rows.is_empty() => {
                    // Quiet channel; the cursor stays put.
                }
                None => {
                    eprintln!(
                        "[peko] engine did not return event ids; falling back to full re-reads"
                    );
                    legacy_printed = Some(0);
                }
            },
        }
        use std::io::Write as _;
        std::io::stdout().flush()?;
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

/// Print one group row in the active output mode.
fn print_group_row(
    log: &ChannelLog,
    id: &str,
    at: &str,
    author: &str,
    text: &str,
    use_json: bool,
) -> Result<()> {
    if use_json {
        println!("{}", group_row_json(id, at, author, text));
    } else {
        render_group_row(at, log.shown_author(author), text);
    }
    Ok(())
}

/// A channel `peko log` reads through `ChannelPeek`, and how its page
/// is titled. JSON output keeps authors as the log has them.
struct ChannelLog {
    channel: String,
    /// `📜 <heading>:`
    heading: String,
    /// `📭 No messages <empty>.`
    empty: String,
    /// How the `--watch` notes name the flag.
    watch_flag: &'static str,
    /// Author address → the name shown for it. Empty for `group:<slug>`,
    /// whose rows show addresses.
    names: std::collections::BTreeMap<String, String>,
}

impl ChannelLog {
    fn group(slug: &str) -> Self {
        Self {
            channel: format!("group:{slug}"),
            heading: format!("Group '{slug}'"),
            empty: format!("in group '{slug}'"),
            watch_flag: "group --watch",
            names: Default::default(),
        }
    }

    /// A person's DM (looked up, never opened: reading starts nothing)
    /// or a channel by its id, titled and with authors named from what
    /// the engine knows of its members.
    async fn conversation(client: &DaemonClient, conversation: Conversation) -> Result<Self> {
        let channel = match conversation {
            Conversation::Channel(channel) => channel,
            Conversation::Person(account) => person_dm_channel(client, &account).await?,
        };
        let info = RequestPacket::ChannelInfo {
            request_id: 0,
            channel: channel.clone(),
        };
        let (title, people) = match client.request_response(info).await? {
            ResponsePacket::ChannelInfoResult {
                kind, name, people, ..
            } => (conversation_title(kind, &name, &people), people),
            ResponsePacket::Error { message, .. } => anyhow::bail!("peko log failed: {message}"),
            other => return Err(peko_core::ipc::unexpected_response(&other)),
        };
        Ok(Self {
            empty: format!("in {title}"),
            heading: title,
            watch_flag: "--watch",
            names: author_names(&people),
            channel,
        })
    }

    /// The author as a row shows it: a name when one is known, else the
    /// address.
    fn shown_author<'a>(&'a self, author: &'a str) -> &'a str {
        self.names.get(author).map_or(author, String::as_str)
    }
}

/// `--peer`, `--sent` and `--all` read a peko's own threads; a person's
/// DM or a channel has one log and one page per call.
fn refuse_peko_only_flags(peer: bool, sent: bool, all: bool) -> Result<()> {
    if peer {
        anyhow::bail!("--peer picks one of a peko's conversations; this is one conversation");
    }
    if sent {
        anyhow::bail!("--sent follows what a peko posts; name a peko");
    }
    if all {
        anyhow::bail!(
            "--all is not supported for this kind of conversation yet; \
             page back with --limit and --cursor"
        );
    }
    Ok(())
}

/// Your DM with the person `account`, from the engine's list.
async fn person_dm_channel(client: &DaemonClient, account: &str) -> Result<String> {
    let packet = RequestPacket::ChannelPersonDms { request_id: 0 };
    let dms = match client.request_response(packet).await? {
        ResponsePacket::ChannelPersonDmsResult { dms, .. } => dms,
        ResponsePacket::Error { message, .. } => anyhow::bail!("peko log failed: {message}"),
        other => return Err(peko_core::ipc::unexpected_response(&other)),
    };
    let peer = format!("user:hub:{account}");
    match dms.into_iter().find(|dm| dm.peer == peer) {
        Some(dm) => Ok(dm.channel.to_string()),
        None => {
            anyhow::bail!("You have no DM with {peer} yet. Start one with: peko send {peer} \"…\"")
        }
    }
}

/// `DM with Maya Lin` / `Group 'Standup'`.
fn conversation_title(
    kind: peko_protocol::channel::ConversationKind,
    name: &str,
    people: &[peko_core::ipc::packet::ChannelPerson],
) -> String {
    match kind {
        peko_protocol::channel::ConversationKind::Group => format!("Group '{name}'"),
        peko_protocol::channel::ConversationKind::Dm => {
            let other = people.iter().find(|p| !p.you);
            match other.and_then(|p| p.display_name.as_ref().or(p.name.as_ref())) {
                Some(name) => format!("DM with {name}"),
                None => match other {
                    Some(p) => format!("DM with {}", super::shown_address(&p.address)),
                    None => format!("DM '{name}'"),
                },
            }
        }
    }
}

/// Every address a member posts under → the name a row shows.
fn author_names(
    people: &[peko_core::ipc::packet::ChannelPerson],
) -> std::collections::BTreeMap<String, String> {
    let mut names = std::collections::BTreeMap::new();
    for person in people {
        let Some(name) = person.display_name.as_ref().or(person.name.as_ref()) else {
            continue;
        };
        for address in std::iter::once(&person.address).chain(&person.aliases) {
            names.insert(address.clone(), name.clone());
        }
    }
    names
}

/// One `ChannelPeek` round-trip. Returns the channel's `Posted` rows
/// (oldest→newest) as `(id, at, author, text)` tuples, the last raw
/// event id (Posted or not — the exact `since` advance point), the
/// tail/search `has_more` flag, and the search scan's `resume_before`
/// cursor (`None` outside search mode).
///
/// `tail`/`before` select the bounded tail read (newest `tail` rows
/// older than `before`); `query`/`author` select search mode (the
/// engine's backward filtered scan; `tail` caps matches, `before`
/// anchors the scan); otherwise the request is a forward walk from
/// `since`.
#[allow(clippy::too_many_arguments)]
async fn peek_group_posted_rows(
    client: &DaemonClient,
    channel: &str,
    since: Option<String>,
    tail: Option<usize>,
    before: Option<String>,
    query: Option<String>,
    author: Option<String>,
) -> Result<(
    Vec<(String, String, String, String)>,
    Option<String>,
    bool,
    Option<String>,
)> {
    let packet = RequestPacket::ChannelPeek {
        request_id: 0,
        channel: channel.to_string(),
        since,
        tail,
        before,
        query,
        author,
    };
    let (events, event_ids, has_more, resume_before) = match client.request_response(packet).await?
    {
        ResponsePacket::ChannelPeekResult {
            events,
            event_ids,
            has_more,
            resume_before,
            ..
        } => (events, event_ids, has_more, resume_before),
        ResponsePacket::Error { message, .. } => {
            return Err(anyhow::anyhow!("peko log failed: {message}"));
        }
        other => return Err(peko_core::ipc::unexpected_response(&other)),
    };
    // Pair each event with its line id. A daemon predating the field
    // returns an empty `event_ids`; surface empty ids rather than
    // misaligning rows.
    let ids_ok = event_ids.len() == events.len();
    let mut rows = Vec::new();
    let mut last_raw_id = None;
    for (i, ev) in events.into_iter().enumerate() {
        let id = if ids_ok {
            event_ids[i].clone()
        } else {
            String::new()
        };
        if !id.is_empty() {
            last_raw_id = Some(id.clone());
        }
        if let ChannelEvent::Posted {
            author, text, at, ..
        } = ev
        {
            rows.push((id, at, author, text));
        }
    }
    Ok((rows, last_raw_id, has_more, resume_before))
}

/// Human rendering for one group row: same `[<ts>] <author>: <text>`
/// shape as principal-thread rows.
fn render_group_row(at: &str, author: &str, text: &str) {
    println!(
        "[{}] {}: {}",
        timestamp_short(at),
        super::shown_address(author),
        text
    );
}

/// JSON rendering for one group row (batch arrays and watch NDJSON).
fn group_row_json(id: &str, at: &str, author: &str, text: &str) -> serde_json::Value {
    serde_json::json!({ "id": id, "at": at, "author": author, "text": text })
}

/// Parse a `--peer` value into a `ActorRef`. Accepts the wire format
/// `user:<id>`, `principal:<did>`, or `public`.
fn parse_subject(value: &str) -> Result<peko_auth::ActorRef> {
    peko_auth::ActorRef::from_str(value)
        .map_err(|e| anyhow::anyhow!("invalid --peer value '{value}': {e}"))
}

/// Parse a human-friendly duration string like "24h", "7d", "30m", "3600s"
/// into a number of seconds. Whitespace is ignored.
fn parse_duration_secs(input: &str) -> Result<u64> {
    let s = input.trim();
    if s.is_empty() {
        anyhow::bail!("empty duration");
    }
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: u64 = num
        .parse()
        .with_context(|| format!("invalid duration number in '{input}'"))?;
    if n == 0 {
        anyhow::bail!("duration must be > 0 (got '{input}')");
    }
    let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        "" => anyhow::bail!("missing unit in '{input}' (use s/m/h/d)"),
        other => anyhow::bail!("unknown duration unit '{other}' in '{input}'"),
    };
    Ok(n.saturating_mul(multiplier))
}

/// Render one log message to stdout in the default human view.
fn render_chat_message(message: &PrincipalLogMessage) {
    println!("{}", format_chat_message(message));
}

/// One human-readable log line. The peko's own replies show its name
/// (`my-peko: …`, as `peko send` prints them); every other actor
/// shows its address. Attached files (ADR-088) follow, one per line,
/// with the path of the peko's copy, then any suggested replies
/// (ADR-093).
fn format_chat_message(message: &PrincipalLogMessage) -> String {
    let sender = match message.sender_name.as_deref() {
        Some(name) => name.to_string(),
        None => super::shown_address(&message.sender.to_string()),
    };
    let mut line = format!(
        "[{}] {}: {}",
        timestamp_short(&message.timestamp.to_rfc3339()),
        sender,
        message.text
    );
    for attachment in &message.attachments {
        line.push_str(&format!(
            "\n    📎 {} ({}, {}) {}",
            attachment.name,
            attachment.mime,
            human_size(attachment.size),
            attachment.path
        ));
    }
    if let Some(hint) = options_hint(&message.options) {
        line.push_str(&format!("\n    {hint}"));
    }
    if let Some(hint) = ask_hint(message.ask.as_ref()) {
        for question in hint.lines() {
            line.push_str(&format!("\n    {question}"));
        }
    }
    line
}

/// The questions a message asks (ADR-114), one line each:
/// `? Which day?  Tue · Thu`, with `(any)` after a question that takes
/// several choices. Answer with `peko send` and your own words. `None`
/// when the message asks nothing.
pub(crate) fn ask_hint(ask: Option<&peko_protocol::channel::Ask>) -> Option<String> {
    let ask = ask.filter(|a| !a.questions.is_empty())?;
    Some(
        ask.questions
            .iter()
            .map(|q| {
                let mut line = format!("? {}", q.text);
                if !q.options.is_empty() {
                    line.push_str(&format!("  {}", q.options.join(" · ")));
                    if q.multi {
                        line.push_str(" (any)");
                    }
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// The suggested replies a message offers (ADR-093), as one hint line:
/// `↳ Ship it · Hold off`. Answer with `peko send` and the text, as
/// with any reply. `None` when there are none.
pub(crate) fn options_hint(options: &[String]) -> Option<String> {
    (!options.is_empty()).then(|| format!("↳ {}", options.join(" · ")))
}

fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B")
    } else if b < KB * KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{:.1} MB", b / (KB * KB))
    }
}

/// An RFC 3339 timestamp as `YYYY-MM-DD HH:MM` in local time, for
/// display. Anything unparseable shows as given.
fn timestamp_short(ts: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(ts)
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| ts.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn a_sent_row_names_whom_it_went_to() {
        // The full address, whichever form the visitor was sent as.
        let to = peko_auth::ActorRef::from_str("visitor:+15550100").unwrap();
        let message = PrincipalLogMessage::new(
            peko_auth::ActorRef::User("local".into()),
            "We open at 9.",
            None,
        );
        let row: serde_json::Value =
            serde_json::from_str(&sent_row_json(&to, "dm_1", &message).unwrap()).unwrap();
        assert_eq!(row["to"], "visitor:local:+15550100");
        assert_eq!(row["channel"], "dm_1");
        assert_eq!(row["message"]["text"], "We open at 9.");
    }

    #[test]
    fn test_parse_duration_secs_variants() {
        assert_eq!(parse_duration_secs("30s").unwrap(), 30);
        assert_eq!(parse_duration_secs("15m").unwrap(), 15 * 60);
        assert_eq!(parse_duration_secs("24h").unwrap(), 24 * 3600);
        assert_eq!(parse_duration_secs("7d").unwrap(), 7 * 86_400);
        assert_eq!(parse_duration_secs("3600s").unwrap(), 3600);
    }

    #[test]
    fn test_parse_duration_secs_rejects_bad_input() {
        assert!(parse_duration_secs("").is_err());
        assert!(parse_duration_secs("0h").is_err());
        assert!(parse_duration_secs("24").is_err());
        assert!(parse_duration_secs("24x").is_err());
    }

    /// Before: `2026-10-30 T04:06:44.511473` (the `T` and seconds kept).
    #[test]
    fn timestamps_show_date_and_minutes() {
        let shown = timestamp_short("2026-10-30T04:06:44.511473+00:00");
        let expected = chrono::DateTime::parse_from_rfc3339("2026-10-30T04:06:44+00:00")
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(shown, expected);
        assert_eq!(shown.len(), "2026-10-30 04:06".len());
        assert_eq!(timestamp_short("yesterday"), "yesterday");
    }

    #[test]
    fn format_chat_message_names_the_peko_and_addresses_others() {
        let mut reply = PrincipalLogMessage::new(
            peko_auth::ActorRef::User("ignored-when-named".into()),
            "Hello!",
            None,
        );
        reply.sender_name = Some("my-peko".to_string());
        let line = format_chat_message(&reply);
        assert!(line.ends_with("] my-peko: Hello!"), "got {line}");

        let user = PrincipalLogMessage::new(peko_auth::ActorRef::User("local".into()), "hi", None);
        let line = format_chat_message(&user);
        assert!(line.ends_with("] user:local: hi"), "got {line}");

        let mut with_file =
            PrincipalLogMessage::new(peko_auth::ActorRef::User("local".into()), "look", None);
        with_file.attachments = vec![peko_protocol::channel::Attachment {
            name: "photo.png".into(),
            path: "/w/attachments/2026-10-30/ab12cd34-photo.png".into(),
            mime: "image/png".into(),
            size: 1_258_291,
            sha256: None,
        }];
        let line = format_chat_message(&with_file);
        assert!(
            line.ends_with(
                "] user:local: look\n    📎 photo.png (image/png, 1.2 MB) /w/attachments/2026-10-30/ab12cd34-photo.png"
            ),
            "got {line}"
        );

        // ADR-093: suggested replies follow as one hint line.
        reply.options = vec!["Ship it".into(), "Hold off".into()];
        let line = format_chat_message(&reply);
        assert!(
            line.ends_with("] my-peko: Hello!\n    ↳ Ship it · Hold off"),
            "got {line}"
        );
        assert_eq!(options_hint(&[]), None);

        // ADR-114: questions follow, one line each.
        reply.options = Vec::new();
        reply.ask = Some(peko_protocol::channel::Ask {
            for_actor: None,
            questions: vec![
                peko_protocol::channel::Question {
                    text: "Which day?".into(),
                    options: vec!["Tue".into(), "Thu".into()],
                    multi: false,
                },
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
        });
        let line = format_chat_message(&reply);
        assert!(
            line.ends_with(
                "] my-peko: Hello!\n    ? Which day?  Tue · Thu\n    ? Which rooms?  A · B (any)\n    ? Anything else?"
            ),
            "got {line}"
        );
        assert_eq!(ask_hint(None), None);

        // A long message (an invite link, a report) prints whole.
        let link = format!("http://hub/g/1?invite={}", "x".repeat(400));
        let long = PrincipalLogMessage::new(peko_auth::ActorRef::User("local".into()), &link, None);
        assert!(format_chat_message(&long).ends_with(&link));
    }

    #[test]
    fn log_parses_watch_flag() {
        let cli = crate::commands::Cli::try_parse_from(["peko", "log", "scout", "--watch"])
            .expect("should parse log command with --watch");

        match cli.command {
            crate::commands::Commands::Log(args) => {
                assert_eq!(args.principal, "scout");
                assert!(args.watch);
                assert!(!args.all);
            }
            _other => panic!("expected Log command"),
        }
    }

    #[test]
    fn log_parses_all_and_cursor_flags() {
        let cli = crate::commands::Cli::try_parse_from([
            "peko", "log", "scout", "--all", "--cursor", "41",
        ])
        .expect("should parse log command with --all/--cursor");

        match cli.command {
            crate::commands::Commands::Log(args) => {
                assert!(args.all);
                assert!(!args.watch);
                assert_eq!(args.cursor.as_deref(), Some("41"));
            }
            _other => panic!("expected Log command"),
        }
    }

    #[test]
    fn log_parses_group_recipient_with_watch() {
        let cli =
            crate::commands::Cli::try_parse_from(["peko", "log", "group:eng-standup", "--watch"])
                .expect("should parse log command with a group recipient");

        match cli.command {
            crate::commands::Commands::Log(args) => {
                assert_eq!(args.principal, "group:eng-standup");
                assert!(args.watch);
            }
            _other => panic!("expected Log command"),
        }
    }
    fn person(
        address: &str,
        name: Option<&str>,
        you: bool,
    ) -> peko_core::ipc::packet::ChannelPerson {
        peko_core::ipc::packet::ChannelPerson {
            address: address.into(),
            aliases: Vec::new(),
            kind: "user".into(),
            name: name.map(str::to_string),
            handle: None,
            display_name: None,
            you,
            here: you,
        }
    }

    #[test]
    fn log_parses_a_person_and_a_channel_id() {
        for target in ["user:hub:9a2f", "chan_abcdefgh"] {
            let cli = crate::commands::Cli::try_parse_from([
                "peko", "log", target, "--limit", "5", "--watch",
            ])
            .expect("should parse");
            let crate::commands::Commands::Log(cmd) = cli.command else {
                panic!("expected Log");
            };
            assert!(crate::commands::parse_conversation(&cmd.principal).is_some());
            assert_eq!(cmd.limit, Some(5));
            assert!(cmd.watch);
        }
    }

    /// The flags that read a peko's threads are refused for a person's
    /// DM or a channel id, not dropped.
    #[test]
    fn a_conversation_refuses_peko_only_flags() {
        assert!(super::refuse_peko_only_flags(false, false, false).is_ok());
        let said = |peer, sent, all| {
            super::refuse_peko_only_flags(peer, sent, all)
                .expect_err("refused")
                .to_string()
        };
        assert!(said(true, false, false).contains("--peer"));
        assert!(said(false, true, false).contains("--sent"));
        assert!(said(false, false, true).contains("not supported for this kind of conversation"));
    }

    #[test]
    fn a_conversation_is_titled_and_its_authors_named() {
        use peko_protocol::channel::ConversationKind;
        let mut maya = person("user:hub:9a2f", Some("Maya Lin"), false);
        maya.aliases = vec!["user:local:maya".into()];
        let people = vec![person("user:local:local", Some("Frank"), true), maya];
        assert_eq!(
            super::conversation_title(ConversationKind::Dm, "dm", &people),
            "DM with Maya Lin"
        );
        assert_eq!(
            super::conversation_title(ConversationKind::Group, "Standup", &people),
            "Group 'Standup'"
        );
        let unnamed = vec![person("user:hub:7777", None, false)];
        assert_eq!(
            super::conversation_title(ConversationKind::Dm, "dm", &unnamed),
            "DM with user:hub:7777"
        );
        let log = super::ChannelLog {
            channel: "chan_abcdefgh".into(),
            heading: String::new(),
            empty: String::new(),
            watch_flag: "--watch",
            names: super::author_names(&people),
        };
        assert_eq!(log.shown_author("user:hub:9a2f"), "Maya Lin");
        assert_eq!(log.shown_author("user:local:maya"), "Maya Lin");
        assert_eq!(log.shown_author("user:local:local"), "Frank");
        assert_eq!(log.shown_author("user:hub:7777"), "user:hub:7777");
        // A group named by slug keeps addresses, as before.
        let group = super::ChannelLog::group("eng");
        assert_eq!(group.channel, "group:eng");
        assert_eq!(group.heading, "Group 'eng'");
        assert_eq!(group.empty, "in group 'eng'");
        assert_eq!(group.shown_author("user:hub:9a2f"), "user:hub:9a2f");
    }
}
