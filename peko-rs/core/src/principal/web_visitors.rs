//! ADR-146: a peko on the visitor door.
//!
//! A peko is on the door when its `[visitors]` lists at least one
//! website origin. This module reads what the door needs from the
//! peko's `ACCESS.toml` ([`Site`]), names the visitors the door makes
//! ([`visitor_address`]), and keeps the two limits that bound all of a
//! peko's visitors together (D5): what they may spend, and how many new
//! ones may start a conversation in a day. When either is reached the
//! owner has a request to decide ([`pending`], [`decide`]): approving
//! allows as much again for the rest of the period.
//!
//! The counts are in memory. An engine restart starts the day's count
//! of new visitors again; the spend is read back from the usage record.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use chrono::{DateTime, Duration, NaiveDate, Utc};

use crate::security::matrix::{
    Budget, DEFAULT_BUDGET_ALL, DEFAULT_BUDGET_ALL_TOKENS, DEFAULT_NEW_VISITORS,
    DEFAULT_WEB_VISITOR_BUDGET, DEFAULT_WEB_VISITOR_BUDGET_TOKENS,
};
use crate::usage::budget::ALL_VISITORS;
use crate::usage::UsageLog;

/// The start of the id of a visitor the door made:
/// `visitor:local:web.<random>`.
pub const WEB_ID_PREFIX: &str = "web.";

/// Ids of the owner's requests about a reached limit start with this.
pub const REQUEST_ID_PREFIX: &str = "apr_web_";

/// Whether `actor` (an address) is a visitor the door made.
#[must_use]
pub fn is_web_visitor(actor: &str) -> bool {
    actor
        .strip_prefix("visitor:local:")
        .or_else(|| actor.strip_prefix("visitor:"))
        .is_some_and(|id| id.starts_with(WEB_ID_PREFIX))
}

/// The address of the web visitor with this id.
#[must_use]
pub fn visitor_address(id: &str) -> String {
    format!("visitor:local:{id}")
}

/// What the door needs to know about a peko that opened it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub origins: Vec<String>,
    pub greeting: Option<String>,
    /// What all visitors together may spend: the owner's budget, or the
    /// defaults in dollars and in tokens, whichever is reached first (a
    /// model with no price is counted only by the second).
    pub budget_all: Vec<Budget>,
    pub new_visitors: u32,
    /// The Ed25519 public keys (base64url) whose tokens name a visitor as
    /// one of the business's customers (`identity_key`). Empty: every web
    /// visitor is anonymous.
    pub identity_keys: Vec<String>,
    /// D11: whether a visitor no one names gets a conversation. Off:
    /// only one a website names (an identity token, a PekoHub door token).
    pub anonymous: bool,
}

/// The budgets that hold when the owner set none for all visitors.
#[must_use]
pub fn default_budgets_all() -> Vec<Budget> {
    vec![DEFAULT_BUDGET_ALL, DEFAULT_BUDGET_ALL_TOKENS]
}

/// The budgets a website visitor has when no column gives them one.
#[must_use]
pub fn default_visitor_budgets() -> [Budget; 2] {
    [
        DEFAULT_WEB_VISITOR_BUDGET,
        DEFAULT_WEB_VISITOR_BUDGET_TOKENS,
    ]
}

fn budgets_words(budgets: &[Budget]) -> String {
    budgets
        .iter()
        .map(|b| b.words())
        .collect::<Vec<_>>()
        .join(" or ")
}

impl Site {
    /// The peko's site, read from its `ACCESS.toml`; `None` when it lists
    /// no website or the file is refused.
    #[must_use]
    pub fn load(workspace: &Path) -> Option<Self> {
        let access = crate::security::access::Access::load(workspace);
        if access.error.is_some() {
            return None;
        }
        let visitors = &access.matrix.visitors;
        if visitors.origins.is_empty() {
            return None;
        }
        Some(Self {
            origins: visitors.origins.clone(),
            greeting: visitors.greeting.clone(),
            budget_all: visitors
                .budget_all
                .map_or_else(default_budgets_all, |b| vec![b]),
            new_visitors: visitors.new_visitors.unwrap_or(DEFAULT_NEW_VISITORS),
            identity_keys: visitors.identity_keys.clone(),
            anonymous: visitors.anonymous.unwrap_or(true),
        })
    }

    #[must_use]
    pub fn allows(&self, origin: &str) -> bool {
        let origin = origin.trim().trim_end_matches('/').to_ascii_lowercase();
        self.origins.contains(&origin)
    }
}

/// The longest an identity token may be good for, from when it is used.
pub const IDENTITY_MAX_SECS: i64 = 24 * 3600;

/// The longest customer id an identity token names.
pub const IDENTITY_ID_MAX: usize = 128;

/// A website visitor the business named: who they are to it, until when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The business's own id for them, their visitor id here: the run is
    /// `visitor:local:<id>`, the conversation a relay sending as
    /// `visitor:<id>` reaches too.
    pub id: String,
    pub name: Option<String>,
    /// Unix seconds after which the token no longer names them.
    pub until: i64,
}

/// Read an identity token: a JWT the business's backend signs with the
/// Ed25519 key `identity_key` lists (`alg` `EdDSA`), naming the customer
/// (`sub`) for `peko` (`aud`) until `exp`, at most a day from `now`.
///
/// # Errors
/// What is wrong with it, in words safe to show the page.
pub fn verify_identity(
    token: &str,
    keys: &[String],
    peko: &str,
    now: i64,
) -> Result<Identity, &'static str> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    const BAD: &str = "the identity token is not one this peko accepts";
    if keys.is_empty() {
        return Err("this peko does not take identity tokens (no identity_key)");
    }
    let mut parts = token.trim().split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(BAD);
    };
    let json = |part: &str| -> Option<serde_json::Value> {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).ok()?).ok()
    };
    let header = json(header).ok_or(BAD)?;
    if header.get("alg").and_then(|a| a.as_str()) != Some("EdDSA") {
        return Err("the identity token must be signed with EdDSA (Ed25519)");
    }
    let signature = URL_SAFE_NO_PAD
        .decode(signature)
        .ok()
        .and_then(|s| ed25519_dalek::Signature::from_slice(&s).ok())
        .ok_or(BAD)?;
    let signed = &token.trim()[..token.trim().rfind('.').ok_or(BAD)?];
    let verified = keys.iter().any(|key| {
        URL_SAFE_NO_PAD
            .decode(key)
            .ok()
            .and_then(|k| <[u8; 32]>::try_from(k).ok())
            .and_then(|k| ed25519_dalek::VerifyingKey::from_bytes(&k).ok())
            .is_some_and(|k| k.verify_strict(signed.as_bytes(), &signature).is_ok())
    });
    if !verified {
        return Err(BAD);
    }
    let claims = json(payload).ok_or(BAD)?;
    let audience = match claims.get("aud") {
        Some(serde_json::Value::String(aud)) => aud == peko,
        Some(serde_json::Value::Array(auds)) => auds.iter().any(|a| a.as_str() == Some(peko)),
        _ => false,
    };
    if !audience {
        return Err("the identity token is for another peko (aud)");
    }
    let until = claims
        .get("exp")
        .and_then(serde_json::Value::as_i64)
        .ok_or("the identity token has no expiry (exp)")?;
    if until <= now {
        return Err("the identity token has expired");
    }
    if until > now + IDENTITY_MAX_SECS {
        return Err("the identity token is good for too long: at most a day (exp)");
    }
    if claims
        .get("nbf")
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|nbf| nbf > now + 300)
    {
        return Err("the identity token is not good yet (nbf)");
    }
    let id = claims
        .get("sub")
        .and_then(|s| s.as_str())
        .filter(|id| is_customer_id(id))
        .ok_or("the identity token's sub must be 1 to 128 letters, digits, or . _ + @ -, not starting web.")?
        .to_string();
    let name = claims
        .get("name")
        .and_then(|n| n.as_str())
        .map(str::to_string);
    Ok(Identity { id, name, until })
}

tokio::task_local! {
    /// ADR-146 D10: the PekoHub account the door checked a token for,
    /// while it sends that person's message. Only inside this scope does
    /// the send handler take `user:hub:<id>` in `send_as`.
    pub(crate) static HUB_PERSON: Option<String>;
}

/// The address of the PekoHub account with this id.
#[must_use]
pub fn hub_person_address(id: &str) -> String {
    format!("user:hub:{id}")
}

/// Whether `id` may be a PekoHub account's id: what a bridge token's
/// `sub` may be (no `:`), at most 128 characters.
#[must_use]
pub fn is_account_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= IDENTITY_ID_MAX
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Read a door token PekoHub signed (ADR-146 D10), already checked for
/// its signature, issuer, audience (this computer) and expiry: the
/// account it names for `peko`. `own_account` is this computer's own
/// account, which PekoHub's word never speaks for (ADR-109).
///
/// # Errors
/// What is wrong with it, in words safe to show the page.
pub fn hub_person(
    token: &peko_auth::jwt::ValidatedJwt,
    peko: &str,
    own_account: Option<&str>,
    now: i64,
) -> Result<Identity, &'static str> {
    if token.purpose.as_deref() != Some("door") || token.kind.as_deref() != Some("user") {
        return Err("the PekoHub token is not a door token");
    }
    if token.peko.as_deref() != Some(peko) {
        return Err("the PekoHub token is for another peko");
    }
    if !is_account_id(&token.sub) {
        return Err("the PekoHub token names no account");
    }
    if own_account == Some(token.sub.as_str()) {
        return Err("this is your own peko: open Peko Chat on one of your computers");
    }
    if token.exp <= now {
        return Err("the PekoHub token has expired");
    }
    Ok(Identity {
        id: token.sub.clone(),
        name: token.name.clone(),
        until: token.exp.min(now + IDENTITY_MAX_SECS),
    })
}

/// Whether `id` may name a business's customer: what `send_as` takes
/// (letters, digits, `. _ + @ -`, at most 128), and not one of the
/// door's own anonymous ids.
#[must_use]
pub fn is_customer_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= IDENTITY_ID_MAX
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._+@-".contains(c))
        && !id.starts_with(WEB_ID_PREFIX)
}

/// Where this engine's visitor door is reached from outside, when it is
/// on: `https://desk.example.com`, or its own address when it listens
/// only on this computer.
static DOOR: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The engine started its visitor door at `base`.
pub fn door_is_at(base: String) {
    let _ = DOOR.set(base);
}

/// The line a website's page needs to show `peko`'s chat (ADR-146 D7).
#[must_use]
pub fn snippet(base: &str, peko: &str) -> String {
    format!(r#"<script src="{base}/v1/widget.js" data-peko="{peko}" async></script>"#)
}

/// What `Access show` tells an owner run about the peko's website: the
/// settings, the limits in force, and the line to paste.
#[must_use]
pub fn website_view(
    visitors: &crate::security::matrix::Column,
    peko: Option<&str>,
) -> serde_json::Value {
    let door = DOOR.get();
    let budget_all = visitors
        .budget_all
        .map_or_else(default_budgets_all, |b| vec![b]);
    let each = visitors
        .budget
        .map_or_else(|| default_visitor_budgets().to_vec(), |b| vec![b]);
    serde_json::json!({
        "origins": visitors.origins,
        "greeting": visitors.greeting,
        "budget_all": budgets_words(&budget_all),
        "new_visitors": visitors.new_visitors.unwrap_or(DEFAULT_NEW_VISITORS),
        "identity_keys": visitors.identity_keys.len(),
        "anonymous": if visitors.anonymous.unwrap_or(true) { "on" } else { "off" },
        "each_visitor": budgets_words(&each),
        "note": "A dollar budget counts only what your model's price says. If your model has no price, set budgets in tokens (like 2M tokens/day).",
        "door": match door {
            Some(base) => serde_json::json!(base),
            None => serde_json::json!(
                "off: this computer's visitor door is not on ([network] visitors in its runtime.toml), so no website can reach you yet"
            ),
        },
        "snippet": door
            .zip(peko)
            .filter(|_| !visitors.origins.is_empty())
            .map(|(base, peko)| snippet(base, peko)),
    })
}

/// Which limit was reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Limit {
    /// What all visitors together may spend.
    Budget,
    /// New visitors in a day.
    NewVisitors,
}

impl Limit {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Budget => "budget",
            Self::NewVisitors => "new_visitors",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "budget" => Some(Self::Budget),
            "new_visitors" => Some(Self::NewVisitors),
            _ => None,
        }
    }
}

/// A limit that was reached and that the owner has not answered.
#[derive(Debug, Clone, PartialEq)]
pub struct Reached {
    pub limit: Limit,
    /// When it was first reached this period.
    pub since: DateTime<Utc>,
    /// When the period starts again.
    pub until: DateTime<Utc>,
    /// What the limit is, in words (`$5.00 a day`, `300 a day`).
    pub amount: String,
    /// The owner said no: it stays reached, and asks nothing more.
    pub declined: bool,
}

#[derive(Debug, Default)]
struct PekoState {
    day: Option<NaiveDate>,
    /// New visitors today.
    new: u32,
    /// What the owner allowed on top today.
    extra_new: u32,
    reached: Vec<Reached>,
}

impl PekoState {
    fn roll(&mut self, now: DateTime<Utc>) {
        let today = now.date_naive();
        if self.day != Some(today) {
            self.day = Some(today);
            self.new = 0;
            self.extra_new = 0;
        }
        self.reached.retain(|r| r.until > now);
    }

    fn reach(&mut self, limit: Limit, now: DateTime<Utc>, until: DateTime<Utc>, amount: String) {
        if !self.reached.iter().any(|r| r.limit == limit) {
            self.reached.push(Reached {
                limit,
                since: now,
                until,
                amount,
                declined: false,
            });
        }
    }
}

static STATE: LazyLock<Mutex<HashMap<String, PekoState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn with<R>(peko: &str, now: DateTime<Utc>, f: impl FnOnce(&mut PekoState) -> R) -> R {
    let mut all = STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let state = all.entry(peko.to_string()).or_default();
    state.roll(now);
    f(state)
}

/// Whether one more new visitor may start a conversation with `peko`
/// today; counts them when so.
pub fn admit_new_visitor(peko: &str, site: &Site, now: DateTime<Utc>) -> Result<(), Limit> {
    with(peko, now, |state| {
        if state.new >= site.new_visitors.saturating_add(state.extra_new) {
            let until = (now.date_naive() + Duration::days(1))
                .and_hms_opt(0, 0, 0)
                .expect("midnight")
                .and_utc();
            state.reach(
                Limit::NewVisitors,
                now,
                until,
                format!("{} a day", site.new_visitors),
            );
            return Err(Limit::NewVisitors);
        }
        state.new += 1;
        Ok(())
    })
}

/// Whether `peko`'s visitors together may still spend.
pub fn admit_spend(
    log: &UsageLog,
    peko: &str,
    site: &Site,
    now: DateTime<Utc>,
) -> Result<(), Limit> {
    for budget in &site.budget_all {
        if let Err(spent) = log.check_budget(peko, ALL_VISITORS, *budget, now) {
            with(peko, now, |state| {
                state.reach(Limit::Budget, now, spent.resets_at, budget.words());
            });
            return Err(Limit::Budget);
        }
    }
    Ok(())
}

/// The limits of `peko` that were reached and wait for its owner.
#[must_use]
pub fn pending(peko: &str, now: DateTime<Utc>) -> Vec<Reached> {
    with(peko, now, |state| {
        state
            .reached
            .iter()
            .filter(|r| !r.declined)
            .cloned()
            .collect()
    })
}

/// The id of the owner's request about `limit`.
#[must_use]
pub fn request_id(limit: Limit) -> String {
    format!("{REQUEST_ID_PREFIX}{}", limit.as_str())
}

/// The owner's answer to a reached limit. Approving allows as much again
/// until the period ends; denying leaves it reached. Says what happened.
pub fn decide(
    log: &UsageLog,
    peko: &str,
    workspace: &Path,
    id: &str,
    approve: bool,
    now: DateTime<Utc>,
) -> Result<String, String> {
    let limit = id
        .strip_prefix(REQUEST_ID_PREFIX)
        .and_then(Limit::parse)
        .ok_or_else(|| format!("no request {id}"))?;
    let reached = with(peko, now, |state| {
        state.reached.iter().find(|r| r.limit == limit).cloned()
    })
    .ok_or_else(|| format!("no request {id}"))?;
    if !approve {
        with(peko, now, |state| {
            for r in &mut state.reached {
                if r.limit == limit {
                    r.declined = true;
                }
            }
        });
        return Ok(format!(
            "Website visitors wait until {}.",
            reached.until.format("%Y-%m-%d %H:%M UTC")
        ));
    }
    let site =
        Site::load(workspace).ok_or_else(|| "this peko is not on a website now".to_string())?;
    match limit {
        // As much again of whichever budget was reached.
        Limit::Budget => {
            for budget in &site.budget_all {
                if log.check_budget(peko, ALL_VISITORS, *budget, now).is_err() {
                    log.allow_more(peko, ALL_VISITORS, *budget, now);
                }
            }
        }
        Limit::NewVisitors => with(peko, now, |state| {
            // As many again, from where the count stands.
            state.extra_new = state.new;
        }),
    }
    with(peko, now, |state| {
        state.reached.retain(|r| r.limit != limit)
    });
    Ok(match limit {
        Limit::Budget => format!(
            "Website visitors may spend as much again ({}).",
            reached.amount
        ),
        Limit::NewVisitors => format!(
            "{} more new website visitors may start a conversation today.",
            site.new_visitors
        ),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn site(new_visitors: u32) -> Site {
        Site {
            origins: vec!["https://bakery.example".into()],
            greeting: None,
            budget_all: default_budgets_all(),
            new_visitors,
            identity_keys: Vec::new(),
            anonymous: true,
        }
    }

    /// A key pair and a token it signs, as a business's backend would.
    pub(crate) fn identity_token(
        key: &ed25519_dalek::SigningKey,
        header: &serde_json::Value,
        claims: &serde_json::Value,
    ) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        use ed25519_dalek::Signer as _;
        let signed = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let signature = key.sign(signed.as_bytes());
        format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
    }

    pub(crate) fn public(key: &ed25519_dalek::SigningKey) -> String {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes())
    }

    #[test]
    fn an_identity_token_names_a_customer_only_when_it_holds() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]);
        let other = ed25519_dalek::SigningKey::from_bytes(&[4u8; 32]);
        let keys = vec![public(&key)];
        let now = 1_800_000_000;
        let header = serde_json::json!({"alg": "EdDSA", "typ": "JWT"});
        let claims = |sub: &str, aud: serde_json::Value, exp: i64| serde_json::json!({"sub": sub, "aud": aud, "exp": exp, "name": "Ada"});
        let good = identity_token(&key, &header, &claims("cust123", "desk".into(), now + 600));
        assert_eq!(
            verify_identity(&good, &keys, "desk", now),
            Ok(Identity {
                id: "cust123".into(),
                name: Some("Ada".into()),
                until: now + 600
            })
        );
        // A list of audiences, and a second key while rotating.
        let listed = identity_token(
            &other,
            &header,
            &claims("cust123", serde_json::json!(["shop", "desk"]), now + 600),
        );
        assert!(verify_identity(&listed, &keys, "desk", now).is_err());
        let rotating = vec![public(&key), public(&other)];
        assert!(verify_identity(&listed, &rotating, "desk", now).is_ok());

        for (token, why) in [
            (
                identity_token(
                    &other,
                    &header,
                    &claims("cust123", "desk".into(), now + 600),
                ),
                "not one",
            ),
            (
                identity_token(&key, &header, &claims("cust123", "shop".into(), now + 600)),
                "another peko",
            ),
            (
                identity_token(&key, &header, &claims("cust123", "desk".into(), now - 1)),
                "expired",
            ),
            (
                identity_token(
                    &key,
                    &header,
                    &claims("cust123", "desk".into(), now + 2 * 86_400),
                ),
                "too long",
            ),
            (
                identity_token(
                    &key,
                    &header,
                    &claims("web.k2f9a", "desk".into(), now + 600),
                ),
                "sub",
            ),
            (
                identity_token(&key, &header, &claims("a b", "desk".into(), now + 600)),
                "sub",
            ),
            (
                identity_token(&key, &header, &claims("../x", "desk".into(), now + 600)),
                "sub",
            ),
            (
                identity_token(
                    &key,
                    &serde_json::json!({"alg": "none"}),
                    &claims("cust123", "desk".into(), now + 600),
                ),
                "EdDSA",
            ),
            (
                identity_token(
                    &key,
                    &serde_json::json!({"alg": "HS256"}),
                    &claims("cust123", "desk".into(), now + 600),
                ),
                "EdDSA",
            ),
            (format!("{good}x"), "not one"),
            ("a.b".to_string(), "not one"),
        ] {
            let refused = verify_identity(&token, &keys, "desk", now).unwrap_err();
            assert!(refused.contains(why), "{why}: {refused}");
        }
        // A token whose claims were changed after signing.
        let (head, rest) = good.split_once('.').unwrap();
        let (_, signature) = rest.split_once('.').unwrap();
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let forged = format!(
            "{head}.{}.{signature}",
            URL_SAFE_NO_PAD.encode(claims("cust999", "desk".into(), now + 600).to_string())
        );
        assert!(verify_identity(&forged, &keys, "desk", now).is_err());
        assert!(verify_identity(&good, &[], "desk", now)
            .unwrap_err()
            .contains("no identity_key"));
    }

    #[test]
    fn a_web_visitor_is_told_from_other_visitors() {
        assert!(is_web_visitor("visitor:local:web.abc"));
        assert!(is_web_visitor(&visitor_address("web.abc")));
        assert!(!is_web_visitor("visitor:local:+15550100"));
        assert!(!is_web_visitor("user:local:web.abc"));
    }

    #[test]
    fn an_origin_is_matched_as_the_browser_sends_it() {
        let site = site(1);
        assert!(site.allows("https://bakery.example"));
        assert!(site.allows("HTTPS://Bakery.Example/"));
        assert!(!site.allows("https://evil.example"));
        assert!(!site.allows("http://bakery.example"));
    }

    #[test]
    fn new_visitors_stop_at_the_limit_until_the_owner_allows_more() {
        let peko = "test-new-visitors-limit";
        let now = Utc::now();
        let site = site(2);
        assert!(admit_new_visitor(peko, &site, now).is_ok());
        assert!(admit_new_visitor(peko, &site, now).is_ok());
        assert_eq!(admit_new_visitor(peko, &site, now), Err(Limit::NewVisitors));
        // Reached once, however often it is hit.
        assert_eq!(admit_new_visitor(peko, &site, now), Err(Limit::NewVisitors));
        let waiting = pending(peko, now);
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].amount, "2 a day");

        // The next day starts again without the owner.
        let tomorrow = now + Duration::days(1);
        assert!(admit_new_visitor(peko, &site, tomorrow).is_ok());
        assert!(pending(peko, tomorrow).is_empty());
    }

    #[test]
    fn a_declined_limit_asks_nothing_more() {
        let peko = "test-declined-limit";
        let now = Utc::now();
        let site = site(1);
        assert!(admit_new_visitor(peko, &site, now).is_ok());
        assert!(admit_new_visitor(peko, &site, now).is_err());
        let dir = tempfile::tempdir().unwrap();
        let log = UsageLog::new(dir.path().join("usage"));
        let said = decide(
            &log,
            peko,
            dir.path(),
            &request_id(Limit::NewVisitors),
            false,
            now,
        )
        .unwrap();
        assert!(said.starts_with("Website visitors wait until"), "{said}");
        assert!(pending(peko, now).is_empty());
        assert!(admit_new_visitor(peko, &site, now).is_err());
    }
}
