//! What crosses between a peko's host and a computer that lends it tools
//! (ADR-145 D4, D7). Each frame carries one statement: a compact JWS by
//! the sending runtime's key over one of the structs below. The frame is
//! sealed to the computer it is for (ADR-110) like every other.

use chrono::Utc;
use ed25519_dalek::SigningKey;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::tunnel::did_key::did_key_to_verifying_key;
use crate::tunnel::tunnel_channel_signature::{jws_sign, jws_verify};

/// Version tags, one per statement.
pub const CALL_VERSION: &str = "peko-lent-call/1";
pub const RESULT_VERSION: &str = "peko-lent-result/1";
pub const CANCEL_VERSION: &str = "peko-lent-cancel/1";
pub const OFFER_VERSION: &str = "peko-lending-offer/1";
pub const ASK_VERSION: &str = "peko-lending-ask/1";
pub const WITHDRAW_VERSION: &str = "peko-lending-withdraw/1";
pub const RECEIPT_VERSION: &str = "peko-lending-receipt/1";

/// A statement older than this is not believed. A call the router asks
/// again after a path change (ADR-125 D6) keeps its first `iat`, so the
/// window is generous.
const FRESH_FOR_SECS: i64 = 15 * 60;

/// What every statement says about itself.
pub trait Statement: Serialize + DeserializeOwned {
    const VERSION: &'static str;
    fn version(&self) -> &str;
    /// The runtime that signed it.
    fn runtime_id(&self) -> &str;
    /// The runtime it is for.
    fn recipient(&self) -> &str;
    fn iat(&self) -> i64;
}

macro_rules! statement {
    ($ty:ident, $version:ident) => {
        impl Statement for $ty {
            const VERSION: &'static str = $version;
            fn version(&self) -> &str {
                &self.v
            }
            fn runtime_id(&self) -> &str {
                &self.runtime_id
            }
            fn recipient(&self) -> &str {
                &self.recipient
            }
            fn iat(&self) -> i64 {
                self.iat
            }
        }
    };
}

/// One tool call, host → lending computer (`tunnel_tool_call`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient: String,
    pub call_id: String,
    /// The peko's key (`did:key:…`).
    pub peko: String,
    /// The host's run the call belongs to: calls of one run share the
    /// lending computer's desk the way one run does there.
    pub run: String,
    pub tool: String,
    pub params: serde_json::Value,
    /// Whom the run acts for, as the host claims it (`ActingFor::ledger_label`).
    pub acting_for: String,
    /// Whether the host says the run has owner trust and is not capped.
    pub owner: bool,
    pub iat: i64,
}
statement!(CallStatement, CALL_VERSION);

/// Its answer, lending computer → host (`tunnel_tool_result`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient: String,
    pub call_id: String,
    pub success: bool,
    /// What the model reads.
    pub text: String,
    pub json: serde_json::Value,
    /// Why it did not run there (ADR-145 D9): `not_lent`, `withdrawn`,
    /// `denied`, `too_large`, `refused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
    pub iat: i64,
}
statement!(ResultStatement, RESULT_VERSION);

/// Stop a call, host → lending computer (`tunnel_tool_cancel`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient: String,
    pub call_id: String,
    pub iat: i64,
}
statement!(CancelStatement, CANCEL_VERSION);

/// One peko's share of an offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedTo {
    pub peko: String,
    pub tools: Vec<String>,
    pub roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask: Vec<String>,
}

/// A peko the sending computer hosts, so the owner's other computers
/// can lend to it by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostedPeko {
    pub peko: String,
    pub name: String,
}

/// What a computer lends the pekos one host hosts, lending computer →
/// host (`tunnel_lending_offer`). Empty `pekos`: nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient: String,
    /// The lending computer's name, as it calls itself.
    pub name: String,
    /// `macOS`, `Windows` or `Linux`.
    pub system: String,
    pub pekos: Vec<OfferedTo>,
    /// The pekos the sending computer hosts itself.
    #[serde(default)]
    pub hosted: Vec<HostedPeko>,
    pub iat: i64,
}
statement!(OfferStatement, OFFER_VERSION);

/// "What do you lend my pekos?", host → any of the account's computers
/// (`tunnel_lending_ask`). A computer that lends answers with an offer,
/// an empty one when it lends nothing here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient: String,
    /// The asking computer's name and the pekos it hosts.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub hosted: Vec<HostedPeko>,
    pub iat: i64,
}
statement!(AskStatement, ASK_VERSION);

/// Take something back, any of the owner's computers → the lending
/// computer (`tunnel_lending_withdraw`, ADR-145 D3). Never widens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WithdrawStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient: String,
    /// Named again in the lending computer's receipt, which is the only
    /// word that it was applied.
    pub id: String,
    #[serde(flatten)]
    pub withdrawal: super::settings::Withdrawal,
    pub iat: i64,
}
statement!(WithdrawStatement, WITHDRAW_VERSION);

/// What a receipt answers.
pub const RECEIPT_CALL: &str = "call";
pub const RECEIPT_WITHDRAW: &str = "withdraw";

/// "I have it", lending computer → the computer that sent a call or a
/// withdrawal (`tunnel_lending_receipt`). For a call it says the call
/// arrived and will be answered; for a withdrawal, that it was applied
/// (`ok`) or could not be (`message`). Only a receipt naming that call or
/// withdrawal counts: an offer does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient: String,
    /// [`RECEIPT_CALL`] or [`RECEIPT_WITHDRAW`].
    pub of: String,
    /// The call's or the withdrawal's id.
    pub id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub iat: i64,
}
statement!(ReceiptStatement, RECEIPT_VERSION);

/// Sign `statement` with `key`.
#[must_use]
pub fn sign<S: Statement>(key: &SigningKey, statement: &S) -> String {
    jws_sign(
        key,
        &serde_json::to_vec(statement).expect("statement serializes"),
    )
}

/// Check a statement that came from `source` for `me`: signed by the
/// runtime it names, which is `source`, addressed to `me`, of the right
/// version, and fresh.
///
/// # Errors
///
/// Any of those does not hold.
pub fn verify<S: Statement>(compact: &str, source: &str, me: &str) -> Result<S, String> {
    let key = did_key_to_verifying_key(source).map_err(|e| format!("{source}: {e}"))?;
    let (_, bytes) = jws_verify(&key, compact).map_err(|e| e.to_string())?;
    let statement: S = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if statement.version() != S::VERSION {
        return Err(format!("version must be {:?}", S::VERSION));
    }
    if statement.runtime_id() != source {
        return Err("the statement names another runtime".into());
    }
    if statement.recipient() != me {
        return Err("the statement is for another computer".into());
    }
    if (Utc::now().timestamp() - statement.iat()).abs() > FRESH_FOR_SECS {
        return Err("the statement is stale".into());
    }
    Ok(statement)
}

/// This system's name as an offer gives it.
#[must_use]
pub fn system_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(windows) {
        "Windows"
    } else {
        "Linux"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::device_list::did_of;

    #[test]
    fn a_statement_holds_only_from_its_signer_for_its_recipient() {
        let host = SigningKey::from_bytes(&[1; 32]);
        let lender = SigningKey::from_bytes(&[2; 32]);
        let (host_id, lender_id) = (did_of(&host), did_of(&lender));
        let call = CallStatement {
            v: CALL_VERSION.into(),
            runtime_id: host_id.clone(),
            recipient: lender_id.clone(),
            call_id: "lc_1".into(),
            peko: "did:key:ada".into(),
            run: "run_1".into(),
            tool: "Read".into(),
            params: serde_json::json!({"file_path": "/tmp/x"}),
            acting_for: "owner".into(),
            owner: true,
            iat: Utc::now().timestamp(),
        };
        let compact = sign(&host, &call);
        let back: CallStatement = verify(&compact, &host_id, &lender_id).unwrap();
        assert_eq!(back, call);
        // Another source, another recipient, another kind: refused.
        assert!(verify::<CallStatement>(&compact, &lender_id, &lender_id).is_err());
        assert!(verify::<CallStatement>(&compact, &host_id, &host_id).is_err());
        assert!(verify::<CancelStatement>(&compact, &host_id, &lender_id).is_err());
        // Signed by the lender while naming the host: refused.
        let forged = sign(&lender, &call);
        assert!(verify::<CallStatement>(&forged, &host_id, &lender_id).is_err());
        // Stale.
        let old = CallStatement {
            iat: Utc::now().timestamp() - 3600,
            ..call
        };
        assert!(verify::<CallStatement>(&sign(&host, &old), &host_id, &lender_id).is_err());
    }
}
