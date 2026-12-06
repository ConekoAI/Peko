//! `peko computer`: your pekos using this computer (ADR-123).
//!
//! An owner's peko can see the screen and click and type with the
//! `Computer` tool. On macOS it needs Screen Recording and Accessibility,
//! granted to the app that started Peko (Peko Desktop, or your terminal);
//! `status` says whether they are granted and `setup` asks for them.
//! Moving the mouse or typing pauses a peko using the screen; `continue`
//! lets it go on and `stop` ends it.
//!
//! `lend`, `lent`, `allow` and `refuse` (ADR-145): this computer lends
//! tools to one of your pekos on another of your computers, so it can work
//! here while it lives there.

use crate::commands::GlobalPaths;
use clap::Subcommand;
use peko_core::ipc::{DaemonClient, ResponsePacket};
use serde_json::Value;

/// Computer subcommands
#[derive(Subcommand)]
#[command(disable_version_flag = true)]
pub enum ComputerCommands {
    /// Whether pekos can use this computer, the permissions it needs, and
    /// which peko is using it now
    Status,

    /// Ask for the permissions pekos need to see the screen and use it
    /// (macOS: Screen Recording and Accessibility)
    Setup,

    /// Let a peko your mouse or keyboard paused go on
    Continue,

    /// Stop the peko using the screen
    Stop,

    /// Lend tools on this computer to one of your pekos on another of your
    /// computers. A peko with `Bash` can run anything you can here, not
    /// only in the folders you lend.
    Lend {
        /// The peko, by name
        peko: String,
        /// The computer it lives on, when the name is not enough
        #[arg(long)]
        on: Option<String>,
        /// Tools to lend: Read, Glob, Grep, Write, Edit, Bash, Computer
        /// (comma-separated)
        #[arg(long, value_delimiter = ',')]
        tools: Vec<String>,
        /// A folder its file tools and Bash work in (repeat for more)
        #[arg(long = "root")]
        roots: Vec<String>,
        /// Tools whose every call waits for you here (comma-separated)
        #[arg(long, value_delimiter = ',')]
        ask: Vec<String>,
        /// Take back everything lent to this peko
        #[arg(long, conflicts_with_all = ["tools", "roots", "ask"])]
        off: bool,
    },

    /// What this computer lends, calls waiting for you, and what your
    /// other computers lend the pekos here
    Lent {
        /// Show the record of calls run here for pekos elsewhere
        #[arg(long)]
        log: bool,
    },

    /// Let a lent call waiting for you run
    Allow {
        /// The call, from `peko computer lent`
        call: String,
    },

    /// Refuse a lent call waiting for you
    Refuse {
        /// The call, from `peko computer lent`
        call: String,
    },
}

async fn lending(
    client: &DaemonClient,
    asked: anyhow::Result<ResponsePacket>,
) -> anyhow::Result<Value> {
    let _ = client;
    match asked? {
        ResponsePacket::LendingResult { body, .. } => Ok(body),
        ResponsePacket::Error { message, .. } => Err(anyhow::anyhow!("{message}")),
        other => Err(anyhow::anyhow!(
            "unexpected answer: {}",
            other.variant_name()
        )),
    }
}

fn strings(v: &Value) -> String {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn print_lending(body: &Value) {
    let computer = body["computer"].as_str().unwrap_or("This computer");
    let lent = body["lent"].as_array().cloned().unwrap_or_default();
    if lent.is_empty() {
        println!("{computer} lends nothing.");
    } else {
        println!("{computer} lends:");
        for l in &lent {
            println!(
                "  {}: {} in {}{}",
                l["name"].as_str().unwrap_or_default(),
                strings(&l["tools"]),
                if strings(&l["roots"]).is_empty() {
                    "no folder".to_string()
                } else {
                    strings(&l["roots"])
                },
                if strings(&l["ask"]).is_empty() {
                    String::new()
                } else {
                    format!(" (asks you before {})", strings(&l["ask"]))
                }
            );
        }
    }
    for w in body["waiting"].as_array().into_iter().flatten() {
        println!(
            "Waiting for you: {} wants `{}` {} — `peko computer allow {}` or `refuse {}`",
            w["peko"].as_str().unwrap_or_default(),
            w["tool"].as_str().unwrap_or_default(),
            w["params"],
            w["call_id"].as_str().unwrap_or_default(),
            w["call_id"].as_str().unwrap_or_default(),
        );
    }
    let mine = body["lent_to_mine"].as_array().cloned().unwrap_or_default();
    if !mine.is_empty() {
        println!("Lent to the pekos here:");
        for m in &mine {
            println!(
                "  {} on {} ({}): {}",
                m["peko"].as_str().unwrap_or_default(),
                m["computer"].as_str().unwrap_or_default(),
                if m["online"] == true {
                    "online"
                } else {
                    "offline"
                },
                strings(&m["tools"]),
            );
        }
    }
    for line in body["log"].as_array().into_iter().flatten() {
        println!(
            "{}  {}  {}  {}  {}",
            line["at"].as_str().unwrap_or_default(),
            line["peko"].as_str().unwrap_or_default(),
            line["tool"].as_str().unwrap_or_default(),
            line["outcome"].as_str().unwrap_or_default(),
            line["params"],
        );
    }
}

async fn ask(client: &DaemonClient, verb: &str) -> anyhow::Result<Value> {
    match client.computer(verb).await? {
        ResponsePacket::ComputerResult { body, .. } => Ok(body),
        ResponsePacket::Error { message, .. } => Err(anyhow::anyhow!("{message}")),
        other => Err(anyhow::anyhow!(
            "unexpected answer: {}",
            other.variant_name()
        )),
    }
}

fn granted(v: &Value) -> &'static str {
    match v.as_bool() {
        Some(true) => "granted",
        Some(false) => "not granted",
        None => "not needed",
    }
}

fn print_status(status: &Value) {
    if status["enabled"] == false {
        println!("Pekos may not use this computer: `[computer] enabled = false` in runtime.toml.");
    } else if let Some(why) = status["unavailable"].as_str() {
        println!("Pekos cannot use this computer: {why}");
    } else {
        println!(
            "Pekos can use this computer ({}).",
            status["system"].as_str().unwrap_or_default()
        );
    }
    let p = &status["permissions"];
    if p["screen_recording"].is_boolean() || p["accessibility"].is_boolean() {
        if let Some(app) = p["responsible_app"].as_str() {
            println!("Permissions go to: {app}");
        }
        println!("  Screen Recording: {}", granted(&p["screen_recording"]));
        println!("  Accessibility:    {}", granted(&p["accessibility"]));
        if p["screen_recording"] == false || p["accessibility"] == false {
            println!("Run `peko computer setup` to ask for them.");
        }
    }
    if let Some(peko) = status["paused"]["peko"].as_str() {
        println!(
            "{peko} is paused: you used the computer while it did. `peko computer continue` lets \
             it go on."
        );
    } else if let Some(peko) = status["using"]["peko"].as_str() {
        println!(
            "{peko} is using the screen: {}.",
            status["using"]["action"].as_str().unwrap_or_default()
        );
    }
}

/// Handle `peko computer`
pub async fn handle_computer(
    cmd: ComputerCommands,
    _paths: &GlobalPaths,
    json: bool,
) -> anyhow::Result<()> {
    let client = DaemonClient::connect()
        .await
        .map_err(|_| anyhow::anyhow!("Peko is not running. Start it with `peko engine start`."))?;
    let lent = match &cmd {
        ComputerCommands::Lend {
            peko,
            on,
            tools,
            roots,
            ask,
            off,
        } => Some(if *off {
            client
                .lending_withdraw(None, Some(peko.clone()), None, None)
                .await
        } else {
            if tools.is_empty() {
                anyhow::bail!("say which tools to lend, e.g. --tools Read,Grep,Bash --root ~/code");
            }
            client
                .lending_set(
                    peko.clone(),
                    on.clone(),
                    tools.clone(),
                    roots.clone(),
                    ask.clone(),
                )
                .await
        }),
        ComputerCommands::Lent { log } => Some(client.lending_list(log.then_some(50)).await),
        ComputerCommands::Allow { call } => Some(client.lending_decide(call.clone(), true).await),
        ComputerCommands::Refuse { call } => Some(client.lending_decide(call.clone(), false).await),
        _ => None,
    };
    if let Some(asked) = lent {
        let body = lending(&client, asked).await?;
        if json {
            println!("{body}");
        } else {
            if let ComputerCommands::Lend { peko, off, .. } = &cmd {
                if *off {
                    println!("{peko} is lent nothing here now.");
                } else {
                    println!(
                        "Lent. {peko} can use this computer now; with Bash it can run anything \
                         you can here, not only in those folders."
                    );
                }
            }
            if matches!(cmd, ComputerCommands::Allow { .. }) {
                println!("Allowed.");
            }
            if matches!(cmd, ComputerCommands::Refuse { .. }) {
                println!("Refused.");
            }
            print_lending(&body);
        }
        return Ok(());
    }
    let verb = match cmd {
        ComputerCommands::Status => "state",
        ComputerCommands::Setup => "setup",
        ComputerCommands::Continue => "resume",
        ComputerCommands::Stop => "stop",
        _ => unreachable!("lending commands are answered above"),
    };
    let body = ask(&client, verb).await?;
    if json {
        println!("{body}");
        return Ok(());
    }
    match cmd {
        ComputerCommands::Status => print_status(&body),
        ComputerCommands::Setup => {
            let opened: Vec<&str> = body["opened"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if opened.is_empty() {
                println!("Nothing to ask for.");
            } else {
                println!(
                    "Opened System Settings for: {}. Turn Peko on there; Screen Recording takes \
                     effect after Peko restarts.",
                    opened.join(", ")
                );
            }
            print_status(&body);
        }
        ComputerCommands::Continue => {
            if body["resumed"] == true {
                println!("It goes on.");
            } else {
                println!("No peko was paused.");
            }
        }
        ComputerCommands::Stop => match body["stopped"]["peko"].as_str() {
            Some(peko) => println!("Stopped {peko}'s use of the computer."),
            None => println!("No peko was using the computer."),
        },
        _ => {}
    }
    Ok(())
}
