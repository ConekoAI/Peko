//! `peko signin` and `peko signout` (ADR-151): signing this Peko folder in
//! adds this computer to your devices on the spot, and signing out pauses
//! its pekos until you sign in again.

use std::io::{BufRead as _, IsTerminal as _, Write as _};

use clap::Args;
use peko_core::ipc::{DaemonClient, RequestPacket, ResponsePacket};

use crate::commands::GlobalPaths;

/// What `peko signin` takes.
#[derive(Args, Debug)]
pub struct SigninArgs {
    /// PekoHub API origin (`pekohub.ai` and `pekohub.org` are read as
    /// `api.pekohub.ai`)
    #[arg(long, default_value = "https://api.pekohub.ai")]
    pub hub: String,
    /// API key of the account (for scripts; otherwise you approve a sign-in
    /// code on the website)
    #[arg(long, env = "PEKOHUB_API_KEY")]
    pub api_key: Option<String>,
    /// This folder's pekos and conversations come along to your account
    /// (asked otherwise)
    #[arg(long)]
    pub bring: bool,
    /// A code from a device already on your account (asked otherwise)
    #[arg(long, conflicts_with = "recovery_key")]
    pub code: Option<String>,
    /// Your account's recovery key, when no device of yours is at hand
    #[arg(long, env = "PEKO_RECOVERY_KEY")]
    pub recovery_key: Option<String>,
    /// You no longer have any of your devices: start over with this
    /// computer as the first, in a week, unless one of them stops it
    #[arg(long, conflicts_with_all = ["code", "recovery_key"])]
    pub start_over: bool,
}

/// Where the engine says a sign-in stands.
enum Standing {
    SignedIn {
        handle: Option<String>,
    },
    NeedsCode {
        handle: Option<String>,
    },
    /// ADR-153: a device already on the list approves this one.
    NeedsApproval {
        handle: Option<String>,
        number: Option<String>,
        devices: Vec<String>,
        ended: Option<String>,
    },
    StartingOver {
        due_at: String,
    },
    NeedsDecision {
        handle: Option<String>,
        pekos: u32,
    },
}

fn standing(packet: ResponsePacket) -> anyhow::Result<Standing> {
    match packet {
        ResponsePacket::AccountSignInState {
            state,
            handle,
            pekos,
            number,
            devices,
            ended,
            due_at,
            ..
        } => match state.as_str() {
            "signed_in" => Ok(Standing::SignedIn { handle }),
            "starting_over" => Ok(Standing::StartingOver {
                due_at: due_at.unwrap_or_default(),
            }),
            "needs_approval" => Ok(Standing::NeedsApproval {
                handle,
                number,
                devices: devices.into_iter().map(|d| d.name).collect(),
                ended,
            }),
            "needs_code" => Ok(Standing::NeedsCode { handle }),
            "needs_decision" => Ok(Standing::NeedsDecision {
                handle,
                pekos: pekos.unwrap_or_default(),
            }),
            other => anyhow::bail!("the engine answered an unknown sign-in state {other:?}"),
        },
        ResponsePacket::Error { message, .. } => anyhow::bail!("{message}"),
        other => anyhow::bail!("unexpected answer: {}", other.variant_name()),
    }
}

fn shown(handle: Option<&str>) -> String {
    handle.map_or_else(|| "your account".to_string(), |h| format!("@{h}"))
}

/// Ask a question on the terminal; `None` when there is none to ask on.
fn ask(question: &str) -> anyhow::Result<Option<String>> {
    if !std::io::stdin().is_terminal() {
        return Ok(None);
    }
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(Some(line.trim().to_string()))
}

async fn engine() -> anyhow::Result<DaemonClient> {
    match DaemonClient::connect().await {
        Ok(client) if client.is_running().await => Ok(client),
        _ => anyhow::bail!("Peko is not running. Start it with `peko engine start`."),
    }
}

/// `peko signin`
pub async fn handle_signin(
    args: SigninArgs,
    _paths: &GlobalPaths,
    json: bool,
) -> anyhow::Result<()> {
    let client = engine().await?;
    let token = match args.api_key.clone() {
        Some(key) => key,
        None => super::runtime::sign_in(&args.hub, json).await?,
    };
    let sign_in = |bring: bool| RequestPacket::AccountSignIn {
        request_id: 0,
        hub: args.hub.clone(),
        token: token.clone(),
        bundle: None,
        bring,
    };
    let mut state = standing(client.request_response(sign_in(args.bring)).await?)?;

    // D5: a local folder's pekos come along only if you say so.
    if let Standing::NeedsDecision { handle, pekos } = &state {
        let who = shown(handle.as_deref());
        let answer = ask(&format!(
            "This Peko folder has {pekos} peko(s) and conversations of its own. Bring them to {who}? [y/N] "
        ))?;
        match answer.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("y" | "yes") => state = standing(client.request_response(sign_in(true)).await?)?,
            Some(_) => anyhow::bail!(
                "Not signed in. To keep them here, sign {who} in on a folder of its own: \
                 PEKO_HOME=~/.peko-{} peko signin",
                handle.as_deref().unwrap_or("me")
            ),
            None => anyhow::bail!(
                "This folder has {pekos} peko(s). Run again with --bring to bring them to {who}."
            ),
        }
    }

    // ADR-151 §8: no device of theirs left, the person starts over.
    if args.start_over
        && matches!(
            state,
            Standing::NeedsApproval { .. } | Standing::NeedsCode { .. }
        )
    {
        match client
            .request_response(RequestPacket::AccountSignInStartOver { request_id: 0 })
            .await
            .and_then(standing)
        {
            Ok(next) => state = next,
            Err(e) => {
                // Nothing of the sign-in is kept when PekoHub refuses.
                client
                    .request_response(RequestPacket::AccountSignInCancel { request_id: 0 })
                    .await?;
                return Err(e.context("Not signed in: nothing was kept"));
            }
        }
    }
    if let Standing::StartingOver { due_at } = &state {
        // The wait is the account's, on PekoHub: this folder stays its,
        // signed out, until then.
        client
            .request_response(RequestPacket::AccountSignInCancel { request_id: 0 })
            .await?;
        if json {
            println!(
                "{}",
                serde_json::json!({ "starting_over": true, "due_at": due_at, "signed_in": false })
            );
        } else {
            println!(
                "Your devices start over with this computer on {due_at}. Each device you still \
                 have is told and can stop it. Until then you are not signed in here and this \
                 folder's pekos wait; run `peko signin` again after that date."
            );
        }
        return Ok(());
    }

    // ADR-153: a device already on the list approves this one by its
    // number. A code or recovery key given on the command line is used
    // instead.
    if let Standing::NeedsApproval { handle, .. } = &state {
        if args.code.is_some() || args.recovery_key.is_some() {
            state = Standing::NeedsCode {
                handle: handle.clone(),
            };
        }
    }
    let mut told = false;
    while let Standing::NeedsApproval {
        handle,
        number,
        devices,
        ended,
    } = &state
    {
        let who = shown(handle.as_deref());
        if let Some(why) = ended {
            eprintln!("{why}");
            match ask("Ask again? [Y/n] ")?
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref()
            {
                Some("" | "y" | "yes") => {
                    told = false;
                    state = standing(
                        client
                            .request_response(RequestPacket::AccountSignInWait {
                                request_id: 0,
                                again: true,
                            })
                            .await?,
                    )?;
                    continue;
                }
                _ => {
                    client
                        .request_response(RequestPacket::AccountSignInCancel { request_id: 0 })
                        .await?;
                    anyhow::bail!("Not signed in: nothing was kept.");
                }
            }
        }
        if !told {
            told = true;
            let on = if devices.is_empty() {
                "a device you already use".to_string()
            } else {
                devices.join(", ")
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "needs_approval": true, "number": number })
                );
            } else {
                println!(
                    "Approve this computer on {on} (signed in as {who}). Enter this number there:"
                );
                println!();
                println!("    {}", number.as_deref().unwrap_or("--"));
                println!();
                println!("On another computer: `peko device allow`. Waiting… (Ctrl-C to stop)");
            }
        }
        state = standing(
            client
                .request_response(RequestPacket::AccountSignInWait {
                    request_id: 0,
                    again: false,
                })
                .await?,
        )?;
    }

    // D2/D3: this computer joins the account's devices on the spot.
    if let Standing::NeedsCode { handle } = &state {
        let who = shown(handle.as_deref());
        let mut given = args
            .code
            .clone()
            .map(|c| (c, false))
            .or_else(|| args.recovery_key.clone().map(|k| (k, true)));
        let mut tries = 0;
        loop {
            let (typed, recovery) = match given.take() {
                Some(given) => given,
                None => {
                    if !json && tries == 0 {
                        println!(
                            "Add this computer to {who}: on a computer or phone you already use as {who}, \
                             choose Add a device (or run `peko device add`) and type its code here. \
                             No device at hand? Type your recovery key instead."
                        );
                    }
                    match ask("Code or recovery key: ")? {
                        Some(typed) if !typed.is_empty() => {
                            let recovery =
                                typed.chars().filter(char::is_ascii_alphanumeric).count() > 12;
                            (typed, recovery)
                        }
                        Some(_) => {
                            client
                                .request_response(RequestPacket::AccountSignInCancel {
                                    request_id: 0,
                                })
                                .await?;
                            anyhow::bail!("Not signed in: nothing was kept.");
                        }
                        None => {
                            client
                                .request_response(RequestPacket::AccountSignInCancel {
                                    request_id: 0,
                                })
                                .await?;
                            anyhow::bail!(
                                "This computer waits for a code from one of your devices. Run again \
                                 with --code <code> or --recovery-key <key>."
                            );
                        }
                    }
                }
            };
            let request = if recovery {
                RequestPacket::AccountSignInRecovery {
                    request_id: 0,
                    key: typed,
                }
            } else {
                RequestPacket::AccountSignInCode {
                    request_id: 0,
                    code: typed,
                }
            };
            // An engine error arrives as an `Err` too: either way the
            // sign-in still waits, and is undone below when given up.
            match client.request_response(request).await.and_then(standing) {
                Ok(next) => {
                    state = next;
                    break;
                }
                Err(e) => {
                    tries += 1;
                    if tries >= 3 || !std::io::stdin().is_terminal() {
                        client
                            .request_response(RequestPacket::AccountSignInCancel { request_id: 0 })
                            .await?;
                        return Err(e.context("Not signed in: nothing was kept"));
                    }
                    eprintln!("{e:#}");
                }
            }
        }
    }

    match state {
        Standing::SignedIn { handle } => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "signed_in": true, "handle": handle })
                );
            } else {
                println!(
                    "✓ Signed in as {}. This computer is on your devices.",
                    shown(handle.as_deref())
                );
            }
            Ok(())
        }
        _ => anyhow::bail!("Not signed in."),
    }
}

/// `peko signout`
pub async fn handle_signout(_paths: &GlobalPaths, json: bool) -> anyhow::Result<()> {
    let client = engine().await?;
    match client
        .request_response(RequestPacket::AccountSignOut { request_id: 0 })
        .await?
    {
        ResponsePacket::Done { success: true, .. } => {
            if json {
                println!("{}", serde_json::json!({ "signed_out": true }));
            } else {
                println!("Signed out. Your pekos here are paused until you sign in again (`peko signin`).");
                println!(
                    "Restart the engine to stop anything else it started: `peko engine restart`."
                );
            }
            Ok(())
        }
        ResponsePacket::Error { message, .. } => anyhow::bail!("{message}"),
        other => anyhow::bail!("unexpected answer: {}", other.variant_name()),
    }
}
