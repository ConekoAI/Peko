//! The providers Peko names (ADR-132): a short bundled list of where
//! each provider is and how it is paid for, the long tail from
//! models.dev, and what a provider says a person has left.
//!
//! An entry carries no model ids, limits or prices; those are read live
//! ([`crate::discovery`]). A saved model keeps no reference to the entry
//! it was filled from: an entry is found again by base URL only to ask
//! for a balance.

use std::sync::OnceLock;

use secrecy::SecretString;
use serde::Deserialize;
use serde_json::Value;

use crate::catalog::{ApiFormat, ModelConfig};
use crate::discovery::Suggestions;

const BUNDLED: &str = include_str!("../resources/providers.toml");

/// How long a balance request may take.
const BALANCE_TIMEOUT_SECS: u64 = 10;
/// How many models.dev entries one search returns.
const MORE_LIMIT: usize = 30;

/// How a provider is paid for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    /// An API key.
    Key,
    /// A sign-in the runtime implements for this provider (ADR-115).
    Plan,
    /// Nothing: a server on this computer.
    None,
}

impl ListedProvider {
    /// Paid for only by a sign-in: there is no key to give it.
    #[must_use]
    pub fn plan_only(&self) -> bool {
        self.auth == [Auth::Plan]
    }
}

impl Auth {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Plan => "plan",
            Self::None => "none",
        }
    }
}

/// Where an entry comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Shipped with the runtime.
    Bundled,
    /// The models.dev catalog, fetched when asked: a suggestion.
    ModelsDev,
}

impl Source {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::ModelsDev => "models_dev",
        }
    }
}

/// A GET under the entry's base URL that says what is left.
///
/// Either `remaining` names the field, or `total` and `used` do and
/// what is left is their difference. Field paths are dot-separated;
/// a number names an array index.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BalanceSource {
    /// Appended to the base URL; starts with `/`.
    pub path: String,
    #[serde(default)]
    pub remaining: Option<String>,
    #[serde(default)]
    pub total: Option<String>,
    #[serde(default)]
    pub used: Option<String>,
    /// The currency, when the provider has one.
    #[serde(default)]
    pub currency: Option<String>,
    /// The field that names the currency, when the reply says.
    #[serde(default)]
    pub currency_field: Option<String>,
}

/// One provider: where it is and how it is paid for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedProvider {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_format: ApiFormat,
    pub auth: Vec<Auth>,
    /// Where a person gets a key.
    pub key_url: Option<String>,
    pub balance: Option<BalanceSource>,
    pub source: Source,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    provider: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    name: String,
    base_url: String,
    api_format: String,
    auth: Vec<Auth>,
    #[serde(default)]
    key_url: Option<String>,
    #[serde(default)]
    balance: Option<BalanceSource>,
}

/// Read a provider list. Refuses an unknown field, a duplicate id, an
/// unknown API format, an entry with no way to pay, a base URL that is
/// not `http(s)`, and a balance that names no field.
pub fn parse(text: &str) -> Result<Vec<ListedProvider>, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut out: Vec<ListedProvider> = Vec::with_capacity(file.provider.len());
    for e in file.provider {
        let fail = |what: &str| format!("provider '{}': {what}", e.id);
        if e.id.is_empty()
            || !e
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(fail("the id is lowercase letters, digits and '-'"));
        }
        if out.iter().any(|p| p.id == e.id) {
            return Err(fail("listed twice"));
        }
        if e.name.trim().is_empty() {
            return Err(fail("no name"));
        }
        let api_format = ApiFormat::from_wire(&e.api_format)
            .ok_or_else(|| fail(&format!("unknown api_format '{}'", e.api_format)))?;
        if !(e.base_url.starts_with("https://") || e.base_url.starts_with("http://"))
            || e.base_url.ends_with('/')
        {
            return Err(fail("base_url is http(s) with no trailing '/'"));
        }
        if e.auth.is_empty() {
            return Err(fail("auth is empty"));
        }
        if let Some(b) = &e.balance {
            let named = b.remaining.is_some() || (b.total.is_some() && b.used.is_some());
            if !b.path.starts_with('/') || b.path.contains("://") || !named {
                return Err(fail(
                    "balance needs a path under base_url and `remaining`, or `total` and `used`",
                ));
            }
        }
        out.push(ListedProvider {
            id: e.id,
            name: e.name,
            base_url: e.base_url,
            api_format,
            auth: e.auth,
            key_url: e.key_url,
            balance: e.balance,
            source: Source::Bundled,
        });
    }
    Ok(out)
}

/// The providers shipped with this runtime, in the file's order.
#[must_use]
pub fn bundled() -> &'static [ListedProvider] {
    static LIST: OnceLock<Vec<ListedProvider>> = OnceLock::new();
    LIST.get_or_init(|| {
        // The file is compiled in and a test parses it, so this cannot
        // fail in a build that passed its tests.
        parse(BUNDLED).unwrap_or_default()
    })
}

/// The bundled provider with this id.
#[must_use]
pub fn find(id: &str) -> Option<&'static ListedProvider> {
    bundled().iter().find(|p| p.id == id)
}

fn normalize(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// The bundled provider at this base URL, if any. Where a plan shares
/// its provider's address, this is the provider's own (keyed) entry.
#[must_use]
pub fn at_base_url(base_url: &str) -> Option<&'static ListedProvider> {
    let wanted = normalize(base_url);
    let mut here = bundled()
        .iter()
        .filter(|p| normalize(&p.base_url) == wanted);
    let first = here.next()?;
    if first.plan_only() {
        return Some(here.find(|p| !p.plan_only()).unwrap_or(first));
    }
    Some(first)
}

fn matches(provider: &ListedProvider, needle: &str) -> bool {
    provider.id.contains(needle)
        || provider.name.to_ascii_lowercase().contains(needle)
        || provider.base_url.to_ascii_lowercase().contains(needle)
}

/// The providers matching `query`: the bundled ones first, then, from
/// `more` (the models.dev catalog), entries that name a base URL and
/// are not already listed. An empty query is the bundled list alone.
#[must_use]
pub fn search(query: &str, more: Option<&Suggestions>) -> Vec<ListedProvider> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return bundled().to_vec();
    }
    let mut out: Vec<ListedProvider> = bundled()
        .iter()
        .filter(|p| matches(p, &needle))
        .cloned()
        .collect();
    if let Some(catalog) = more {
        let mut extra: Vec<ListedProvider> = catalog
            .listed_providers()
            .into_iter()
            .filter(|p| matches(p, &needle))
            .filter(|p| at_base_url(&p.base_url).is_none())
            .collect();
        extra.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });
        extra.truncate(MORE_LIMIT);
        out.extend(extra);
    }
    out
}

/// What a provider says is left on an account.
#[derive(Debug, Clone, PartialEq)]
pub struct Balance {
    pub remaining: f64,
    pub currency: Option<String>,
}

fn field<'a>(body: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(body, |at, part| match at {
        Value::Array(items) => items.get(part.parse::<usize>().ok()?),
        other => other.get(part),
    })
}

/// A number, or a string holding one (DeepSeek sends `"110.00"`).
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

/// Read a balance reply as `source` describes it. `None` when the
/// reply does not have the fields.
#[must_use]
pub fn balance_from(source: &BalanceSource, body: &Value) -> Option<Balance> {
    let read = |path: &Option<String>| {
        path.as_deref()
            .and_then(|p| field(body, p))
            .and_then(number)
    };
    let remaining = match read(&source.remaining) {
        Some(left) => left,
        None => read(&source.total)? - read(&source.used)?,
    };
    let currency = source
        .currency_field
        .as_deref()
        .and_then(|p| field(body, p))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| source.currency.clone());
    Some(Balance {
        remaining,
        currency,
    })
}

/// Ask the provider a configured model is on what is left, with the
/// model's own key. `Ok(None)` when its endpoint is not a bundled
/// provider with a balance. Errors are one line, safe to show.
pub async fn read_balance(
    config: &ModelConfig,
    api_key: Option<&SecretString>,
) -> Result<Option<Balance>, String> {
    let Some(source) = at_base_url(&config.base_url).and_then(|p| p.balance.as_ref()) else {
        return Ok(None);
    };
    // The path is appended to the model's own base URL, so the key
    // never goes to another host.
    let mut probe = config.clone();
    probe.base_url = config.base_url.trim_end_matches('/').to_string();
    let client = crate::validator::client_for(&probe, api_key, BALANCE_TIMEOUT_SECS)?;
    let body = client
        .get::<Value>(&source.path)
        .await
        .map_err(|e| e.to_string().lines().next().unwrap_or_default().to_string())?;
    balance_from(source, &body)
        .map(Some)
        .ok_or_else(|| "the provider's reply had no balance".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_bundled_list_parses_and_is_what_bundled_returns() {
        let parsed = parse(BUNDLED).expect("providers.toml");
        assert!(parsed.len() >= 15);
        assert_eq!(bundled(), parsed.as_slice());
        assert_eq!(find("openai").unwrap().auth, vec![Auth::Key]);
        assert_eq!(find("ollama").unwrap().auth, vec![Auth::None]);
    }

    #[test]
    fn no_two_entries_share_a_base_url_unless_one_is_a_plan() {
        let mut seen = std::collections::BTreeSet::new();
        for p in bundled().iter().filter(|p| !p.plan_only()) {
            assert!(
                seen.insert(normalize(&p.base_url)),
                "{} repeats a URL",
                p.id
            );
        }
    }

    #[test]
    fn the_chatgpt_plan_is_the_only_sign_in_and_has_its_own_entry() {
        // `plan` is code, not data (D3): an entry gains it with its sign-in.
        let with_plan: Vec<&str> = bundled()
            .iter()
            .filter(|p| p.auth.contains(&Auth::Plan))
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(with_plan, ["openai-chatgpt-plan"]);
        let plan = find("openai-chatgpt-plan").unwrap();
        assert!(plan.plan_only() && plan.key_url.is_none());
        // It is on OpenAI's address, which still finds the keyed entry.
        assert_eq!(plan.base_url, find("openai").unwrap().base_url);
        assert_eq!(at_base_url(&plan.base_url).unwrap().id, "openai");
    }

    fn entry(extra: &str) -> String {
        format!(
            "[[provider]]\nid = \"x\"\nname = \"X\"\nbase_url = \"https://x.example/v1\"\n\
             api_format = \"openai_completions\"\nauth = [\"key\"]\n{extra}"
        )
    }

    #[test]
    fn an_entry_may_not_carry_models_or_prices() {
        assert!(parse(&entry("")).is_ok());
        for extra in [
            "models = [\"gpt\"]",
            "default_model = \"gpt\"",
            "context_window = 1000",
            "pricing = { input = 1.0 }",
        ] {
            assert!(parse(&entry(extra)).is_err(), "{extra} was accepted");
        }
    }

    #[test]
    fn a_bad_entry_is_refused() {
        let twice = format!("{}{}", entry(""), entry(""));
        assert!(parse(&twice).unwrap_err().contains("twice"));
        assert!(parse(&entry("").replace("openai_completions", "soap")).is_err());
        assert!(parse(&entry("").replace("https://x.example/v1", "x.example")).is_err());
        assert!(parse(&entry("").replace("[\"key\"]", "[]")).is_err());
        // A balance stays under the entry's own base URL.
        assert!(parse(&entry(
            "balance = { path = \"https://evil.example/b\", remaining = \"a\" }"
        ))
        .is_err());
        assert!(parse(&entry("balance = { path = \"/b\" }")).is_err());
        assert!(parse(&entry("balance = { path = \"/b\", total = \"a\" }")).is_err());
        assert!(parse(&entry("balance = { path = \"/b\", remaining = \"a\" }")).is_ok());
    }

    #[test]
    fn a_provider_is_found_by_its_base_url() {
        assert_eq!(
            at_base_url("https://API.deepseek.com/").unwrap().id,
            "deepseek"
        );
        assert!(at_base_url("https://gateway.internal/v1").is_none());
    }

    #[test]
    fn search_matches_name_id_and_url_and_adds_the_long_tail() {
        assert_eq!(search("", None).len(), bundled().len());
        let glm: Vec<String> = search("glm", None).into_iter().map(|p| p.id).collect();
        assert!(glm.contains(&"zai".to_string()) && glm.contains(&"zhipu-coding-plan".to_string()));
        assert_eq!(search("bigmodel", None).len(), 2);
        // The plan is an entry of its own, found by its name.
        for typed in ["chatgpt", "ChatGPT plan", "openai"] {
            let found: Vec<String> = search(typed, None).into_iter().map(|p| p.id).collect();
            assert!(
                found.contains(&"openai-chatgpt-plan".to_string()),
                "{typed}: {found:?}"
            );
        }

        let catalog = Suggestions::parse(
            json!({
                "deepseek": {"name": "DeepSeek", "api": "https://api.deepseek.com", "models": {}},
                "acme": {"name": "Acme AI", "api": "https://api.acme.example/v1/",
                          "npm": "@ai-sdk/openai-compatible", "models": {}},
                "acme-claude": {"name": "Acme Claude", "api": "https://api.acme.example/anthropic/v1",
                          "npm": "@ai-sdk/anthropic", "models": {}},
                "nowhere": {"name": "Acme Nowhere", "models": {}},
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let found = search("acme", Some(&catalog));
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].name, "Acme AI");
        assert_eq!(found[0].base_url, "https://api.acme.example/v1");
        assert_eq!(found[0].source, Source::ModelsDev);
        assert_eq!(found[0].api_format, ApiFormat::OpenaiCompletions);
        assert_eq!(found[1].api_format, ApiFormat::AnthropicMessages);
        // One already bundled is not offered twice.
        let deepseek = search("deepseek", Some(&catalog));
        assert_eq!(deepseek.len(), 1);
        assert_eq!(deepseek[0].source, Source::Bundled);
    }

    #[test]
    fn a_balance_is_read_as_the_entry_describes() {
        let deepseek = find("deepseek").unwrap().balance.clone().unwrap();
        let body = json!({"is_available": true, "balance_infos": [
            {"currency": "CNY", "total_balance": "110.50"}]});
        assert_eq!(
            balance_from(&deepseek, &body),
            Some(Balance {
                remaining: 110.5,
                currency: Some("CNY".into())
            })
        );

        let openrouter = find("openrouter").unwrap().balance.clone().unwrap();
        let body = json!({"data": {"total_credits": 25.0, "total_usage": 4.25}});
        assert_eq!(
            balance_from(&openrouter, &body),
            Some(Balance {
                remaining: 20.75,
                currency: Some("USD".into())
            })
        );

        assert_eq!(balance_from(&openrouter, &json!({"error": "no"})), None);
        assert_eq!(balance_from(&deepseek, &json!({"balance_infos": []})), None);
    }

    #[tokio::test]
    async fn a_balance_is_asked_of_the_models_own_endpoint_with_its_key() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let body = r#"{"data":{"total_credits":10,"total_usage":1.5}}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).await.unwrap();
            String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase()
        });

        let source = find("openrouter").unwrap().balance.clone().unwrap();
        let config = ModelConfig::new(
            "m",
            ApiFormat::OpenaiCompletions,
            format!("http://{addr}/api/v1"),
            "m".to_string(),
        );
        let key = SecretString::from("sk-test".to_string());
        let client = crate::validator::client_for(&config, Some(&key), 5).unwrap();
        let body = client.get::<Value>(&source.path).await.unwrap();
        assert_eq!(balance_from(&source, &body).unwrap().remaining, 8.5);
        let request = served.await.unwrap();
        assert!(request.starts_with("get /api/v1/credits "), "{request}");
        assert!(
            request.contains("authorization: bearer sk-test"),
            "{request}"
        );
    }

    #[tokio::test]
    async fn an_endpoint_that_is_not_listed_has_no_balance_to_ask() {
        let config = ModelConfig::new(
            "m",
            ApiFormat::OpenaiCompletions,
            "https://gateway.internal/v1",
            "m".to_string(),
        );
        assert_eq!(read_balance(&config, None).await, Ok(None));
        // Listed, but the entry names no balance.
        let config = ModelConfig::new(
            "m",
            ApiFormat::OpenAiResponses,
            "https://api.openai.com/v1",
            "m".to_string(),
        );
        assert_eq!(read_balance(&config, None).await, Ok(None));
    }
}
