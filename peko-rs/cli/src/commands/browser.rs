//! `peko browser`: the browser you share with your pekos (ADR-119,
//! ADR-163).
//!
//! It is a Chromium browser with a profile of its own: an installed
//! Chrome, Edge, Brave or Chromium is used; with none, `install`
//! downloads Google's Chrome for Testing into Peko's folder. Stepping
//! into a peko's page from another of your devices is done in Peko Chat.

use crate::commands::GlobalPaths;
use clap::Subcommand;
use peko_core::ipc::{DaemonClient, ResponsePacket};
use serde_json::{json, Value};

/// Browser subcommands
#[derive(Subcommand)]
#[command(disable_version_flag = true)]
pub enum BrowserCommands {
    /// Show which browser Peko uses and who shares it, or a peko's open tabs
    Status {
        /// A peko, to list its tabs and who has control
        peko: Option<String>,
    },

    /// Download a browser for your pekos (about 190 MB, from Google)
    ///
    /// Only needed when this computer has no Chrome, Edge, Brave or
    /// Chromium.
    Install,

    /// Close what a peko has open (it opens again when the peko next needs it)
    Stop {
        /// The peko
        peko: String,
    },

    /// Open the browser you share with your pekos
    Show,

    /// Sign in to a site with no peko connected to the browser
    ///
    /// Google and some other sites refuse a sign-in in a browser a peko
    /// is connected to. Your pekos wait until you are done, and stay
    /// signed in after.
    SignIn {
        /// The site to open
        address: Option<String>,
    },

    /// Keep a site to yourself: no peko can open, read or use it
    Keep {
        /// The site, such as `mybank.com` (all its addresses are kept)
        site: String,
    },

    /// Let pekos use a site you kept to yourself
    Allow {
        /// The site
        site: String,
    },

    /// Have a peko use the browser you share, or one of its own
    Share {
        /// The peko
        peko: String,
        /// Give it a browser of its own, without your sign-ins
        #[arg(long)]
        off: bool,
    },
}

async fn ask(client: &DaemonClient, peko: &str, verb: &str) -> anyhow::Result<Value> {
    ask_with(client, peko, verb, json!({})).await
}

async fn ask_with(
    client: &DaemonClient,
    peko: &str,
    verb: &str,
    args: Value,
) -> anyhow::Result<Value> {
    match client.browser(peko, verb, args).await? {
        ResponsePacket::BrowserResult { body, .. } => Ok(body),
        ResponsePacket::Error { message, .. } => Err(anyhow::anyhow!("{message}")),
        other => Err(anyhow::anyhow!(
            "unexpected answer: {}",
            other.variant_name()
        )),
    }
}

fn megabytes(bytes: &Value) -> u64 {
    bytes.as_u64().unwrap_or(0) >> 20
}

fn print_status(status: &Value) {
    if status["available"] == true {
        println!(
            "Browser: {} ({})",
            status["path"].as_str().unwrap_or_default(),
            status["source"].as_str().unwrap_or_default()
        );
    } else if status["install"]["running"] == true {
        println!("Downloading a browser…");
    } else {
        println!(
            "No Chrome, Edge, Brave or Chromium on this computer. Install one, or run `peko \
             browser install`."
        );
    }
    if let Some(error) = status["install"]["error"].as_str() {
        println!("The last download failed: {error}");
    }
    let shared = &status["shared"];
    let pekos: Vec<&str> = shared["pekos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|peko| peko["shared"] == true)
        .filter_map(|peko| peko["name"].as_str())
        .collect();
    if !pekos.is_empty() {
        println!("Shared with: {}", pekos.join(", "));
    }
    let kept: Vec<&str> = shared["kept_sites"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !kept.is_empty() {
        println!("Sites you keep to yourself: {}", kept.join(", "));
    }
    if shared["signing_in"] == true {
        println!("You are signing in; your pekos wait until you are done.");
    }
}

/// Say what a change did, or print the answer as JSON.
fn say(json: bool, body: &Value, text: &str) {
    if json {
        println!("{body}");
    } else {
        println!("{text}");
    }
}

/// Open the browser with nothing connected, and wait for the person.
async fn sign_in(client: &DaemonClient, address: Option<String>, json: bool) -> anyhow::Result<()> {
    let address = address.map(|address| {
        if address.contains("://") {
            address
        } else {
            format!("https://{address}")
        }
    });
    let begun = ask_with(client, "", "sign_in", json!({"url": address})).await?;
    if json {
        println!("{begun}");
        return Ok(());
    }
    println!(
        "The browser is open with no peko connected. Sign in there, then press Enter here (do \
         not quit the browser yourself: a sign-in made a moment ago would be lost)."
    );
    tokio::task::spawn_blocking(|| std::io::stdin().read_line(&mut String::new())).await??;
    ask(client, "", "sign_in_done").await?;
    println!("Done. Your pekos can use the browser again.");
    Ok(())
}

/// Handle `peko browser`
pub async fn handle_browser(
    cmd: BrowserCommands,
    _paths: &GlobalPaths,
    json: bool,
) -> anyhow::Result<()> {
    let client = DaemonClient::connect()
        .await
        .map_err(|_| anyhow::anyhow!("Peko is not running. Start it with `peko engine start`."))?;
    match cmd {
        BrowserCommands::Status { peko: None } => {
            let status = ask(&client, "", "status").await?;
            if json {
                println!("{status}");
            } else {
                print_status(&status);
            }
            Ok(())
        }
        BrowserCommands::Status { peko: Some(peko) } => {
            let state = ask(&client, &peko, "state").await?;
            if json {
                println!("{state}");
                return Ok(());
            }
            if state["running"] != true {
                println!("{peko}'s browser is not running.");
            }
            for tab in state["tabs"].as_array().into_iter().flatten() {
                println!(
                    "  {}  {}  {}",
                    tab["tab"].as_str().unwrap_or_default(),
                    tab["url"].as_str().unwrap_or_default(),
                    tab["title"].as_str().unwrap_or_default()
                );
            }
            if let Some(viewer) = state["controller"]["viewer"].as_str() {
                println!("You have control of it ({viewer}).");
            }
            if let Some(why) = state["handoff"]["why"].as_str() {
                println!("{peko} is waiting for you: {why}");
            }
            Ok(())
        }
        BrowserCommands::Install => {
            let mut status = ask(&client, "", "install").await?;
            let mut shown = 0;
            while status["available"] != true && status["install"]["running"] == true {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                status = ask(&client, "", "status").await?;
                let done = megabytes(&status["install"]["done_bytes"]);
                if !json && done >= shown + 20 {
                    shown = done;
                    println!(
                        "  {done} of {} MB",
                        megabytes(&status["install"]["total_bytes"])
                    );
                }
            }
            if json {
                println!("{status}");
            } else {
                print_status(&status);
            }
            anyhow::ensure!(
                status["available"] == true,
                "{}",
                status["install"]["error"]
                    .as_str()
                    .unwrap_or("the download did not finish")
            );
            Ok(())
        }
        BrowserCommands::Stop { peko } => {
            let stopped = ask(&client, &peko, "stop").await?;
            if json {
                println!("{stopped}");
            } else if stopped["stopped"] == true {
                println!("Closed what {peko} had open.");
            } else {
                println!("{peko} had nothing open.");
            }
            Ok(())
        }
        BrowserCommands::Show => {
            let body = ask(&client, "", "show").await?;
            say(json, &body, "The browser is open.");
            Ok(())
        }
        BrowserCommands::SignIn { address } => sign_in(&client, address, json).await,
        BrowserCommands::Keep { site } => {
            let args = json!({"site": site, "keep": true});
            let body = ask_with(&client, "", "keep_site", args).await?;
            let site = body["site"].as_str().unwrap_or(&site);
            say(json, &body, &format!("No peko can use {site} now."));
            Ok(())
        }
        BrowserCommands::Allow { site } => {
            let args = json!({"site": site, "keep": false});
            let body = ask_with(&client, "", "keep_site", args).await?;
            let site = body["site"].as_str().unwrap_or(&site);
            say(json, &body, &format!("Your pekos can use {site}."));
            Ok(())
        }
        BrowserCommands::Share { peko, off } => {
            let body = ask_with(&client, &peko, "share", json!({"shared": !off})).await?;
            let text = if off {
                format!("{peko} has a browser of its own, without your sign-ins.")
            } else {
                format!("{peko} uses the browser you share, with your sign-ins.")
            };
            say(json, &body, &text);
            Ok(())
        }
    }
}
