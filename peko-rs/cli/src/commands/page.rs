//! Local owner interface to static page releases (ADR-162).
use anyhow::{bail, ensure, Context, Result};
use clap::Subcommand;
use peko_core::ipc::{DaemonClient, RequestPacket, ResponsePacket};
use serde_json::Value;
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
};

#[derive(Subcommand)]
pub enum PageCommands {
    /// List public and offline addresses on this account
    List,
    /// Review and publish HTML or a finished folder containing index.html
    Publish {
        path: PathBuf,
        /// Prefix for a new address
        #[arg(long, required_unless_present = "replace", conflicts_with = "replace")]
        slug: Option<String>,
        /// Replace the whole page at this URL
        #[arg(long, value_name = "URL")]
        replace: Option<String>,
    },
    /// Review a page and take it offline
    Remove { address: String },
}

async fn send(client: &DaemonClient, packet: RequestPacket) -> Result<Value> {
    match client.request_response(packet).await? {
        ResponsePacket::PageResult { result, .. } => Ok(result),
        _ => bail!("Unexpected page response"),
    }
}

pub async fn handle_page(cmd: PageCommands, json: bool) -> Result<()> {
    let client = DaemonClient::connect()
        .await
        .context("Start Peko before managing pages")?;
    let mut req = match cmd {
        PageCommands::List => RequestPacket::PageList { request_id: 0 },
        PageCommands::Publish {
            path,
            slug,
            replace,
        } => RequestPacket::PagePublish {
            request_id: 0,
            path: std::path::absolute(path)?
                .to_str()
                .context("Choose a UTF-8 path")?
                .to_owned(),
            slug,
            replace,
            confirm: None,
        },
        PageCommands::Remove { address } => RequestPacket::PageRemove {
            request_id: 0,
            address,
            confirm: None,
        },
    };
    let mut result = send(&client, req.clone()).await?;
    if let RequestPacket::PagePublish { confirm, .. } | RequestPacket::PageRemove { confirm, .. } =
        &mut req
    {
        ensure!(
            io::stdin().is_terminal() && io::stderr().is_terminal(),
            "Review page changes in an interactive terminal"
        );
        eprint!(
            "{}\nApply this change? [y/N] ",
            result["review"].as_str().context("Missing review")?
        );
        io::stderr().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            bail!("Cancelled")
        }
        *confirm = Some(
            result["digest"]
                .as_str()
                .context("Missing review digest")?
                .to_owned(),
        );
        result = send(&client, req).await?;
    }
    if json {
        println!("{}", serde_json::to_string(&result)?);
    } else if let Some(list) = result["pages"].as_array() {
        if result["publishing"] != true {
            println!("Publishing is by invitation.");
        }
        if list.is_empty() {
            println!("No pages yet.");
        }
        for page in list {
            print_page(page);
        }
    } else {
        print_page(&result["page"]);
    }
    Ok(())
}

fn print_page(page: &Value) {
    println!(
        "{}  {}  {} bytes",
        page["state"].as_str().unwrap_or_default(),
        page["url"].as_str().unwrap_or_default(),
        page["bytes"]
    );
}

#[cfg(test)]
mod tests {
    use crate::commands::Cli;
    use clap::Parser;

    #[test]
    fn publish_requires_exactly_one_destination() {
        let parse = |options: &[&str]| {
            Cli::try_parse_from(["peko", "page", "publish", "dist"].iter().chain(options))
        };
        assert!(parse(&[]).is_err());
        assert!(parse(&["--slug", "demo"]).is_ok());
        assert!(parse(&["--replace", "https://demo-123.peko.page/"]).is_ok());
        assert!(parse(&["--slug", "demo", "--replace", "https://demo-123.peko.page/"]).is_err());
    }
}
