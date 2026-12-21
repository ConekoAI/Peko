//! `peko device`: your account's devices (ADR-111).
//!
//! Your computers and phones are one list, signed by the devices on it.
//! A device joins with a code shown on one already on the list: `peko
//! device add` here shows it, and on the new device you type it (`peko
//! device join` on a computer) or scan it (the phone app). Nothing else
//! adds a device: a PekoHub sign-in alone does not.
//!
//! ADR-153: a new device asks instead, showing a two-digit number: `peko
//! device requests` lists what asks, and `peko device allow` takes the
//! number (`decline` says *Not me*).
//!
//! `approve` and `deny` decide what waits about your account: a peko's
//! owner changed on PekoHub, a peko PekoHub names with a new identity, or
//! a contact whose devices started over.

use crate::commands::GlobalPaths;
use clap::Subcommand;
use peko_core::ipc::{DaemonClient, RequestPacket, ResponsePacket};

/// Device subcommands
#[derive(Subcommand)]
#[command(disable_version_flag = true)]
pub enum DeviceCommands {
    /// Show a code that adds a device to your account
    ///
    /// The code works once and for ten minutes. On a phone, open Peko and
    /// scan it; on another computer, run `peko device join <code>`.
    Add,

    /// Join this computer to your account with a code from another device
    ///
    /// On a device already on your account, choose Add a device (or run
    /// `peko device add`) and type the code it shows here.
    Join {
        /// The code, like ABCD-EFGH-JKMN
        code: String,
    },

    /// List your account's devices, and what waits for you about it
    List,

    /// List new devices asking to join your account
    Requests,

    /// Add a device that asks to join, with the number it shows
    ///
    /// The new device shows two digits. Type them here; a number that
    /// doesn't match ends its request.
    Allow {
        /// The request, from `peko device requests` (the only one if left out)
        request: Option<String>,
        /// The number the new device shows (asked otherwise)
        #[arg(long)]
        number: Option<String>,
    },

    /// Stop your account's devices from starting over
    ///
    /// Someone signed in on a new computer and chose to start over: in a
    /// week it becomes your only device. Stop it here if that wasn't you.
    StopReset,

    /// Turn down a device asking to join: it wasn't you
    Decline {
        /// The request, from `peko device requests` (the only one if left out)
        request: Option<String>,
    },

    /// Make your account's recovery key, replacing the one you had
    ///
    /// Write it down and keep it away from your devices. On a new computer
    /// with none of your devices at hand, `peko signin` takes it in place of
    /// a code. It is shown once and kept nowhere.
    RecoveryKey,

    /// Remove a device from your account
    ///
    /// No computer of yours acts on it afterwards. It can join again with a
    /// new code.
    Remove {
        /// The device's id (`did:key:…`, or a phone's `dev_…`), from
        /// `peko device list`
        device_id: String,
    },

    /// Approve something that waits about your account (from `peko device list`)
    Approve {
        /// Its id (`apr_owner…`, `apr_keychange…`, `apr_devreset…`)
        id: String,
    },

    /// Refuse something that waits about your account
    Deny {
        /// Its id (`apr_owner…`, `apr_keychange…`, `apr_devreset…`)
        id: String,
    },
}

/// The code as text a terminal can show: two modules per character row.
fn render_qr(text: &str) -> anyhow::Result<String> {
    let code = qrcode::QrCode::new(text.as_bytes())
        .map_err(|e| anyhow::anyhow!("cannot make a QR code: {e}"))?;
    Ok(code
        .render::<qrcode::render::unicode::Dense1x2>()
        .quiet_zone(true)
        .build())
}

fn unexpected(packet: ResponsePacket) -> anyhow::Error {
    match packet {
        ResponsePacket::Error { message, .. } => anyhow::anyhow!("{message}"),
        other => anyhow::anyhow!("unexpected answer: {}", other.variant_name()),
    }
}

/// Handle `peko device`
pub async fn handle_device(
    cmd: DeviceCommands,
    _paths: &GlobalPaths,
    json: bool,
) -> anyhow::Result<()> {
    let client = DaemonClient::connect()
        .await
        .map_err(|_| anyhow::anyhow!("Peko is not running. Start it with `peko engine start`."))?;
    match cmd {
        DeviceCommands::StopReset => match client
            .request_response(RequestPacket::DeviceResetStop { request_id: 0 })
            .await?
        {
            ResponsePacket::Done { success: true, .. } => {
                if json {
                    println!("{}", serde_json::json!({ "stopped": true }));
                } else {
                    println!("Stopped. Your devices stay as they are.");
                }
                Ok(())
            }
            other => Err(unexpected(other)),
        },
        DeviceCommands::Requests => {
            let (asks, paused) = join_asks(&client).await?;
            if json {
                let asks: Vec<_> = asks
                    .iter()
                    .map(|a| serde_json::json!({ "request": a.request, "name": a.name, "kind": a.kind, "asked_at": a.asked_at }))
                    .collect();
                println!(
                    "{}",
                    serde_json::json!({ "requests": asks, "paused_secs": paused })
                );
            } else if let Some(secs) = paused {
                println!("Requests are paused here for {} more minutes, after numbers that didn't match.", secs.div_ceil(60));
            } else if asks.is_empty() {
                println!("No device is asking to join.");
            } else {
                for a in &asks {
                    println!(
                        "{}  {} ({}), asked {}",
                        a.request, a.name, a.kind, a.asked_at
                    );
                }
                println!();
                println!("Add one with `peko device allow <request>`; turn it down with `peko device decline <request>`.");
            }
            Ok(())
        }
        DeviceCommands::Allow { request, number } => {
            let ask = pick_ask(&client, request).await?;
            let number = match number {
                Some(n) => n,
                None => {
                    use std::io::{BufRead as _, Write as _};
                    print!(
                        "{} ({}) asks to join. The number it shows: ",
                        ask.name, ask.kind
                    );
                    std::io::stdout().flush()?;
                    let mut line = String::new();
                    std::io::stdin().lock().read_line(&mut line)?;
                    line.trim().to_string()
                }
            };
            answer_ask(&client, &ask.request, Some(number), json).await
        }
        DeviceCommands::Decline { request } => {
            let ask = pick_ask(&client, request).await?;
            answer_ask(&client, &ask.request, None, json).await
        }
        DeviceCommands::Add => match client.device_add().await? {
            ResponsePacket::DeviceCodeShown {
                code,
                qr,
                expires_at,
                ..
            } => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({ "code": code, "qr": qr, "expires_at": expires_at })
                    );
                } else {
                    println!("{}", render_qr(&qr)?);
                    println!("  {code}");
                    println!();
                    println!("Scan it with Peko on your phone, or run `peko device join {code}` on another computer.");
                    println!("It works once, until {expires_at}. Whoever uses it acts as you: show it to your own device only.");
                }
                Ok(())
            }
            other => Err(unexpected(other)),
        },
        DeviceCommands::Join { code } => {
            if !json {
                println!("Joining… keep the device that shows the code open.");
            }
            match client.device_join(&code).await? {
                ResponsePacket::Done { success: true, .. } => {
                    if json {
                        println!("{}", serde_json::json!({ "joined": true }));
                    } else {
                        println!("This computer is on your account now.");
                    }
                    Ok(())
                }
                other => Err(unexpected(other)),
            }
        }
        DeviceCommands::List => {
            let view = match client.device_list().await? {
                ResponsePacket::DeviceListResult { view, .. } => view,
                other => return Err(unexpected(other)),
            };
            if json {
                println!("{}", serde_json::to_string(&view)?);
                return Ok(());
            }
            let Some(account) = &view.account else {
                println!("This computer is not registered with PekoHub. Run `peko runtime register` first.");
                return Ok(());
            };
            println!("Devices of {account}");
            if let Some(code) = &view.code {
                println!("  Your account's code: {code}");
            }
            if let Some(reset) = &view.reset {
                if reset.mine {
                    println!("  Your devices start over with this computer on {}, unless one of them stops it.", reset.due_at);
                } else {
                    println!(
                        "  Your devices are being started over from {} on {}. If this wasn't you: `peko device stop-reset`.",
                        reset.name.as_deref().unwrap_or("another device"),
                        reset.due_at
                    );
                }
            }
            if !view.on_list && view.reset.as_ref().is_none_or(|r| !r.mine) {
                println!("  This computer is not on them yet: sign in (`peko signin`) and approve it on a device you use.");
            }
            for device in &view.devices {
                let name = device.name.as_deref().unwrap_or("unnamed");
                let this = if device.this { "  (this computer)" } else { "" };
                let seen = device
                    .last_seen
                    .as_deref()
                    .map(|s| format!("  last seen {s}"))
                    .unwrap_or_default();
                // ADR-125 D10: how each other computer is reached.
                let path = device
                    .path
                    .map(|p| format!("  {}", crate::commands::network::path_words(p, None)))
                    .unwrap_or_default();
                println!(
                    "  {} {name}{this}{path}\n      {}  added {}{seen}",
                    device.kind,
                    device.hub_device_id.as_deref().unwrap_or(&device.id),
                    device.added_at,
                );
            }
            if !view.security.is_empty() {
                println!();
                println!("Waiting for you");
                for item in &view.security {
                    println!("  {}  {}", item.id, item.summary);
                    if !item.reason.is_empty() {
                        println!("      {}", item.reason);
                    }
                    // ADR-112: what to compare before approving.
                    if let Some(code) = &item.code {
                        println!("      Its code: {code}");
                        if let Some(old) = &item.pinned_code {
                            println!("      Until now: {old}");
                        }
                        println!("      Approve only if its owner reads you the same code.");
                    }
                }
                println!("  Decide with `peko device approve <id>` or `peko device deny <id>`.");
            }
            Ok(())
        }
        DeviceCommands::RecoveryKey => match client
            .request_response(peko_core::ipc::RequestPacket::RecoveryKeyMake { request_id: 0 })
            .await?
        {
            ResponsePacket::RecoveryKeyMade { key, .. } => {
                if json {
                    println!("{}", serde_json::json!({ "recovery_key": key }));
                } else {
                    println!("Your recovery key:");
                    println!();
                    println!("  {key}");
                    println!();
                    println!("Write it down and keep it away from your devices. It is shown once.");
                    println!("Whoever has it can add a computer to your account; any old key no longer works.");
                }
                Ok(())
            }
            other => Err(unexpected(other)),
        },
        DeviceCommands::Remove { device_id } => match client.device_remove(&device_id).await? {
            ResponsePacket::Done { success: true, .. } => {
                if json {
                    println!("{}", serde_json::json!({ "removed": device_id }));
                } else {
                    println!("Removed {device_id} from your account.");
                }
                Ok(())
            }
            other => Err(unexpected(other)),
        },
        DeviceCommands::Approve { id } => decide(&client, &id, true, json).await,
        DeviceCommands::Deny { id } => decide(&client, &id, false, json).await,
    }
}

async fn decide(client: &DaemonClient, id: &str, approve: bool, json: bool) -> anyhow::Result<()> {
    match client.security_decide(id, approve).await? {
        ResponsePacket::ApprovalDecided { message, .. } => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "id": id, "approved": approve, "message": message })
                );
            } else {
                println!("{message}");
            }
            Ok(())
        }
        other => Err(unexpected(other)),
    }
}

/// ADR-153: the asks waiting here, and the pause after numbers that didn't
/// match.
async fn join_asks(
    client: &DaemonClient,
) -> anyhow::Result<(Vec<peko_core::ipc::packet::DeviceJoinAskInfo>, Option<u64>)> {
    match client
        .request_response(RequestPacket::DeviceJoinRequests { request_id: 0 })
        .await?
    {
        ResponsePacket::DeviceJoinRequestsResult {
            requests,
            paused_secs,
            ..
        } => Ok((requests, paused_secs)),
        other => Err(unexpected(other)),
    }
}

/// The ask `request` names, or the only one there is.
async fn pick_ask(
    client: &DaemonClient,
    request: Option<String>,
) -> anyhow::Result<peko_core::ipc::packet::DeviceJoinAskInfo> {
    let (asks, paused) = join_asks(client).await?;
    if let Some(secs) = paused {
        anyhow::bail!(
            "Requests are paused here for {} more minutes, after numbers that didn't match.",
            secs.div_ceil(60)
        );
    }
    match request {
        Some(r) => asks
            .into_iter()
            .find(|a| a.request.eq_ignore_ascii_case(&r))
            .ok_or_else(|| anyhow::anyhow!("No request {r}. See `peko device requests`.")),
        None => match asks.len() {
            0 => anyhow::bail!("No device is asking to join."),
            1 => Ok(asks.into_iter().next().expect("one")),
            _ => anyhow::bail!("Several devices are asking: name one from `peko device requests`."),
        },
    }
}

async fn answer_ask(
    client: &DaemonClient,
    request: &str,
    number: Option<String>,
    json: bool,
) -> anyhow::Result<()> {
    let declined = number.is_none();
    match client
        .request_response(RequestPacket::DeviceJoinAnswer {
            request_id: 0,
            request: request.to_uppercase(),
            number,
        })
        .await?
    {
        ResponsePacket::DeviceJoinAnswered { joined, .. } => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "joined": joined, "declined": declined })
                );
            } else if let Some(name) = joined {
                println!("✓ {name} is on your devices.");
            } else {
                println!("Turned down. The device was told.");
            }
            Ok(())
        }
        other => Err(unexpected(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_join_code_renders_as_a_qr_code() {
        let text = "peko://join?v=1&hub=https%3A%2F%2Fapi.pekohub.ai&code=K7DXKQ7RMTPZ";
        let rendered = render_qr(text).unwrap();
        assert!(rendered.lines().count() > 10);
        assert!(rendered.contains('\u{2588}') || rendered.contains('\u{2580}'));
    }
}
