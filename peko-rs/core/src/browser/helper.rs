//! The small extension that puts a peko's tabs in a group with its name
//! (ADR-163 D2). The engine loads it over its own connection and speaks
//! to it there; no page can see or reach it, and it does nothing by
//! itself.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const MANIFEST: &str = r#"{
  "manifest_version": 3,
  "name": "Peko",
  "version": "1",
  "description": "Puts each peko's tabs in a group with its name.",
  "permissions": ["tabGroups", "tabs"],
  "background": { "service_worker": "helper.js" }
}
"#;

/// The script file, by which the engine finds the running helper.
pub const SCRIPT: &str = "helper.js";

/// Write the extension under `browser_dir` and return its folder.
pub fn write(browser_dir: &Path) -> Result<PathBuf> {
    let dir = browser_dir.join("helper");
    std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    for (name, text) in [
        ("manifest.json", MANIFEST),
        (
            SCRIPT,
            // The browser puts an idle extension to sleep and wakes it only
            // for something it listens for: a new tab, here.
            "// The engine speaks to this extension over its own connection.\n\
             chrome.tabs.onCreated.addListener(() => {});\n",
        ),
    ] {
        let path = dir.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
            std::fs::write(&path, text)?;
        }
    }
    Ok(dir)
}

/// Group the tab at the one-time `address` under `name`, joining the
/// group of that name in its window.
pub fn group_js(address: &str, peko_id: &str, name: &str) -> String {
    let (address, name) = (serde_json::json!(address), serde_json::json!(name));
    let color = serde_json::json!(color_of(peko_id));
    format!(
        "(async () => {{
  const tab = (await chrome.tabs.query({{}})).find(t => (t.url || t.pendingUrl) === {address});
  if (!tab) return false;
  const groups = await chrome.tabGroups.query({{ windowId: tab.windowId }});
  const group = groups.find(g => g.title === {name});
  const id = await chrome.tabs.group({{
    tabIds: [tab.id],
    ...(group ? {{ groupId: group.id }} : {{ createProperties: {{ windowId: tab.windowId }} }}),
  }});
  await chrome.tabGroups.update(id, {{ title: {name}, color: {color} }});
  return true;
}})()"
    )
}

/// The same colour for a peko each time.
fn color_of(peko_id: &str) -> &'static str {
    const COLORS: [&str; 8] = [
        "blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange",
    ];
    let sum = peko_id
        .bytes()
        .fold(0usize, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into()));
    COLORS[sum % COLORS.len()]
}
