//! Invite tokens — PR #11's "share with one friend" primitive.
//!
//! An invite token is a short-lived, signed `auth` envelope that lets
//! one specific peer (a `ActorRef::User("fooid")` or
//! `ActorRef::Principal("did:...")`) chat with a principal whose
//! exposure is `Unexposed` or `Private`. The runtime mints the token
//! with its own `runtime_signing_key` (the same key that signs
//! [`super::a2a_signature`] envelopes), and the runtime's
//! `TunnelDispatcher::check_request_allowed` verifies the token on
//! inbound proxied requests before falling back to the existing
//! exposure-based ACL.
//!
//! ## Wire format
//!
//! ```text
//!   <base64url-no-pad JSON claims> "." <base64url-no-pad ed25519 sig>
//! ```
//!
//! The claims body is a compact JSON object (BTreeMap-shaped so the
//! field order is deterministic). The signing pre-image is the same
//! length-prefixed domain-separated form as
//! [`super::a2a_signature::build_pre_image`], with
//! `"invite:v1"` as the domain tag — a signature over an `a2a`
//! envelope CANNOT also validate against an invite token, and vice
//! versa, even if all of the signed fields happened to collide (the
//! domain tag is included as the first length-prefixed field).
//!
//! The companion `super::a2a_signature::sign_pre_image` /
//! `verify_pre_image` helpers are the canonical sign/verify entry
//! points — this module only owns the claims encoding and the
//! revocation bookkeeping.
//!
//! ## Revocation
//!
//! Revoked ids are kept with an expiry in
//! `runtime/invite_revocations.json` ([`InviteRevocationSet`]), so a
//! revoked link stays dead across a restart. At most [`MAX_REVOKED_JTIS`]
//! are kept, the ones that expire last.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use chrono::{DateTime, Utc};
use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use peko_auth::ownership::Permission;
use peko_auth::ActorRef;

use super::a2a_signature::{build_pre_image, sign_pre_image, verify_pre_image};

/// Domain-separation tag for the v1 invite-token pre-image. Embedded
/// as the first length-prefixed field so a signature over an invite
/// token cannot collide with a signature over an a2a envelope (or any
/// future signed envelope kind).
pub const INVITE_TOKEN_DOMAIN: &str = "invite:v1";

/// Most revoked ids kept. Past it the one that expires first gives way,
/// so a flood of `Revoke` calls cannot grow the set without bound.
pub const MAX_REVOKED_JTIS: usize = 1024;

/// The longest an invite may last. A revocation is kept this long: the
/// request to revoke names only the id, and no token minted before it
/// outlives this.
pub const MAX_INVITE_TTL_SECS: u64 = 30 * 24 * 60 * 60;

#[derive(Debug, thiserror::Error)]
pub enum InviteTokenError {
    #[error("invite token is malformed: {0}")]
    Malformed(&'static str),
    #[error("invite token signature did not verify")]
    BadSignature,
    #[error("invite token has expired (exp = {0})")]
    Expired(DateTime<Utc>),
    #[error("invite token has been revoked (jti = {0})")]
    Revoked(Uuid),
    #[error("invite token does not match the requested peko (expected {expected}, got {actual})")]
    PrincipalMismatch { expected: String, actual: String },
}

/// The claims embedded in an invite token. All fields are required
/// (no `Option`s) — refusing a token for any missing field is part of
/// the security model: a token whose `scope` is missing entirely must
/// not silently mean "everything".
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct InviteClaims {
    /// The runtime's DID for the principal this token grants access to.
    /// (The recipient's runtime does NOT need to know this — the
    /// runtime_checker uses it to disambiguate which principal the
    /// token is for if the same owner owns multiple principals.)
    pub principal_did: String,
    /// The principal name, also used as the dispatcher match key.
    pub principal_name: String,
    /// ActorRef this token is restricted to. The dispatcher's
    /// `x-pekohub-user-id` header (or the resolved JWT `sub`) MUST
    /// equal this value for the token to be accepted.
    pub owner_subject: ActorRef,
    /// Permissions the token grants. The dispatcher currently only
    /// enforces `Chat` (the only operation that crosses the tunnel),
    /// but other permissions are recorded so the token can later be
    /// used for finer-grained operations without a re-issue.
    pub scope: Vec<Permission>,
    /// Expiry instant (UTC). The verifier rejects tokens past this.
    pub exp: DateTime<Utc>,
    /// Unique token ID — used by the revocation set. A fresh UUID v4
    /// per mint; the runtime's `InviteRevocationSet` is keyed on this.
    pub jti: Uuid,
}

/// The mint output that callers persist / display. Exposes both the
/// raw token string (for the URL) and the structured claims so the
/// caller can render the expiry without re-parsing the token.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MintedInvite {
    pub token: String,
    pub claims: InviteClaims,
}

/// Serialize `claims` to compact JSON, sign, and emit the wire
/// `claims_b64.signature_b64` format. The signing key is the
/// runtime's `runtime_signing_key` (the same key that signs a2a
/// envelopes).
#[must_use]
pub fn mint_token(signing_key: &SigningKey, claims: &InviteClaims) -> MintedInvite {
    // BTreeMap-shaped JSON so the field order is deterministic — the
    // verifier builds the same claims struct on its side and the
    // re-serialized bytes will match. (serde_json's default
    // `Serializer` does not promise key order; deriving `Serialize`
    // on a struct with named fields IS order-stable as long as the
    // struct order doesn't change, which is what we want.)
    let claims_json = serde_json::to_vec(claims).expect("InviteClaims is always serializable");
    let claims_b64 = URL_SAFE_NO_PAD.encode(&claims_json);

    // The pre-image carries the DOMAIN as the first field, then the
    // key/value pairs in namespaced order. Field names are kept
    // short — the verifier builds the same names verbatim.
    let pre_image = build_pre_image(
        INVITE_TOKEN_DOMAIN,
        &[
            ("principal_did", claims.principal_did.as_bytes()),
            ("principal_name", claims.principal_name.as_bytes()),
            ("owner_subject", &encode_subject(&claims.owner_subject)),
            ("scope", &encode_scope(&claims.scope)),
            ("exp", claims.exp.to_rfc3339().as_bytes()),
            ("jti", claims.jti.to_string().as_bytes()),
        ],
    );

    let signature = sign_pre_image(signing_key, &pre_image);
    let token = format!("{claims_b64}.{signature}");
    MintedInvite {
        token,
        claims: claims.clone(),
    }
}

/// Verify a token against the runtime's verifying key. On success
/// returns the parsed claims so the caller can render / surface them.
///
/// # Errors
///
/// - [`InviteTokenError::Malformed`] — the token is not
///   `claims.signature` shaped, the claims JSON fails to parse, or
///   the signature is wrong-length.
/// - [`InviteTokenError::BadSignature`] — the signature does not
///   verify against the pre-image with this key.
/// - [`InviteTokenError::Expired`] — `exp` is in the past.
pub fn verify_token(
    verifying_key: &VerifyingKey,
    token: &str,
    now: DateTime<Utc>,
) -> Result<InviteClaims, InviteTokenError> {
    let (claims_b64, signature_b64) = token
        .split_once('.')
        .ok_or(InviteTokenError::Malformed("missing '.' separator"))?;

    let claims_json = URL_SAFE_NO_PAD
        .decode(claims_b64)
        .map_err(|_| InviteTokenError::Malformed("claims are not valid base64url-no-pad"))?;
    let claims: InviteClaims = serde_json::from_slice(&claims_json)
        .map_err(|_| InviteTokenError::Malformed("claims JSON does not match InviteClaims"))?;

    let pre_image = build_pre_image(
        INVITE_TOKEN_DOMAIN,
        &[
            ("principal_did", claims.principal_did.as_bytes()),
            ("principal_name", claims.principal_name.as_bytes()),
            ("owner_subject", &encode_subject(&claims.owner_subject)),
            ("scope", &encode_scope(&claims.scope)),
            ("exp", claims.exp.to_rfc3339().as_bytes()),
            ("jti", claims.jti.to_string().as_bytes()),
        ],
    );

    verify_pre_image(verifying_key, &pre_image, signature_b64)
        .map_err(|_| InviteTokenError::BadSignature)?;

    if claims.exp <= now {
        return Err(InviteTokenError::Expired(claims.exp));
    }

    Ok(claims)
}

/// The revoked invites, by `jti`, and the file they are kept in.
#[derive(Debug)]
pub struct InviteRevocationSet {
    /// `None`: in memory only.
    path: Option<PathBuf>,
    revoked: Mutex<Revoked>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Revoked {
    /// `jti` → when no token with it can be valid any more.
    #[serde(default)]
    revoked: BTreeMap<Uuid, DateTime<Utc>>,
    /// Why the file could not be read. Which invites it revokes is then
    /// unknown, so all of them are refused.
    #[serde(skip)]
    unreadable: Option<String>,
}

impl Revoked {
    fn insert(&mut self, jti: Uuid, now: DateTime<Utc>) {
        self.revoked.retain(|_, exp| *exp > now);
        self.revoked.insert(
            jti,
            now + chrono::Duration::seconds(MAX_INVITE_TTL_SECS as i64),
        );
        while self.revoked.len() > MAX_REVOKED_JTIS {
            let first = self.revoked.iter().min_by_key(|(_, exp)| **exp);
            let Some(jti) = first.map(|(jti, _)| *jti) else {
                break;
            };
            self.revoked.remove(&jti);
        }
    }
}

impl Default for InviteRevocationSet {
    fn default() -> Self {
        Self::new()
    }
}

impl InviteRevocationSet {
    /// An empty set, in memory only.
    #[must_use]
    pub fn new() -> Self {
        Self {
            path: None,
            revoked: Mutex::new(Revoked::default()),
        }
    }

    /// The set kept at `path`. A missing file holds none; while one that
    /// cannot be read is there, every invite is refused.
    #[must_use]
    pub fn open(path: PathBuf) -> Self {
        let read = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::from),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Revoked::default()),
            Err(e) => Err(e),
        };
        let revoked = read.unwrap_or_else(|e| {
            let unreadable = format!(
                "{} cannot be read ({e}), so every invite link is refused until it is repaired \
                 or removed and Peko restarts",
                path.display()
            );
            tracing::error!("{unreadable}");
            Revoked {
                unreadable: Some(unreadable),
                ..Revoked::default()
            }
        });
        Self {
            path: Some(path),
            revoked: Mutex::new(revoked),
        }
    }

    /// Revoke the token `jti`, for good once this returns `Ok`.
    ///
    /// # Errors
    ///
    /// It could not be saved. The token is refused until the engine
    /// restarts.
    pub async fn revoke(&self, jti: Uuid) -> Result<(), String> {
        let mut revoked = self.revoked.lock().await;
        revoked.insert(jti, Utc::now());
        if let Some(why) = &revoked.unreadable {
            return Err(why.clone());
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        serde_json::to_vec_pretty(&*revoked)
            .map_err(std::io::Error::from)
            .and_then(|bytes| peko_fs_persistence::atomic_write_private(path, &bytes))
            .map_err(|e| {
                format!(
                    "the link is refused until Peko restarts, but {} could not be written: {e}",
                    path.display()
                )
            })
    }

    /// Whether the token `jti` is refused: revoked, or the file that would
    /// say so cannot be read.
    pub async fn is_revoked(&self, jti: &Uuid) -> bool {
        let revoked = self.revoked.lock().await;
        revoked.unreadable.is_some() || revoked.revoked.contains_key(jti)
    }

    /// Number of revoked JTIs currently held (used by tests).
    pub async fn len(&self) -> usize {
        self.revoked.lock().await.revoked.len()
    }

    /// Whether the revocation set is currently empty.
    pub async fn is_empty(&self) -> bool {
        self.revoked.lock().await.revoked.is_empty()
    }
}

/// Encode a `ActorRef` to a stable byte sequence for the pre-image.
/// The verifier MUST build the same bytes — any drift here means
/// minted tokens fails to verify on the daemon side.
fn encode_subject(subject: &ActorRef) -> Vec<u8> {
    match subject {
        // Stable wire form: `kind:id` (lowercase kind). The
        // `ActorRef::Display` impl already produces this; we rebuild
        // it explicitly so the verifier doesn't depend on a
        // Display format that may evolve.
        ActorRef::User(id) => format!("user:{id}").into_bytes(),
        ActorRef::Principal(id) => format!("principal:{id}").into_bytes(),
        ActorRef::Visitor(id) => format!("visitor:{id}").into_bytes(),
        ActorRef::Public => b"public".to_vec(),
    }
}

/// Encode a `Vec<Permission>` to a stable byte sequence. Order must
/// match between the signer and the verifier — we sort the
/// permissions lexically by their `Debug` form here so the verifier
/// (which produces the same sort) gets the same bytes regardless of
/// insertion order.
fn encode_scope(scope: &[Permission]) -> Vec<u8> {
    let mut names: Vec<String> = scope.iter().map(permission_name).collect();
    names.sort();
    names.join(",").into_bytes()
}

/// Stable lexical name for a `Permission`. Mirror of `Display` used
/// on the encoding side; the verifier uses the same matcher.
fn permission_name(p: &Permission) -> String {
    match p {
        Permission::Chat => "Chat".to_string(),
        Permission::ViewSettings => "ViewSettings".to_string(),
        Permission::ManageSettings => "ManageSettings".to_string(),
        Permission::Trusted => "Trusted".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peko_identity::keys::KeyPair;

    fn sample_claims(exp_offset_secs: i64) -> InviteClaims {
        InviteClaims {
            principal_did: "did:peko:agent:target-hash".to_string(),
            principal_name: "coding-assistant".to_string(),
            owner_subject: ActorRef::User("alice@example.com".into()),
            scope: vec![Permission::Chat],
            exp: Utc::now() + chrono::Duration::seconds(exp_offset_secs),
            jti: Uuid::new_v4(),
        }
    }

    #[test]
    fn test_mint_then_verify_roundtrip() {
        let kp = KeyPair::generate();
        let claims = sample_claims(3600);
        let minted = mint_token(&kp.signing_key, &claims);
        let verified = verify_token(&kp.verifying_key, &minted.token, Utc::now()).unwrap();
        assert_eq!(verified, claims);
    }

    #[test]
    fn test_token_format_is_claims_dot_signature() {
        let kp = KeyPair::generate();
        let minted = mint_token(&kp.signing_key, &sample_claims(3600));
        let (claims_part, sig_part) = minted.token.split_once('.').unwrap();
        assert!(!claims_part.is_empty());
        assert!(!sig_part.is_empty());
        // The signature part is base64url-no-pad — should not
        // contain '+' or '/' or '='.
        assert!(!sig_part.contains('+'));
        assert!(!sig_part.contains('/'));
        assert!(!sig_part.contains('='));
    }

    #[test]
    fn test_verify_rejects_token_signed_by_other_key() {
        let kp_signer = KeyPair::generate();
        let kp_other = KeyPair::generate();
        let minted = mint_token(&kp_signer.signing_key, &sample_claims(3600));
        let err = verify_token(&kp_other.verifying_key, &minted.token, Utc::now()).unwrap_err();
        assert!(matches!(err, InviteTokenError::BadSignature));
    }

    #[test]
    fn test_verify_rejects_expired_token() {
        let kp = KeyPair::generate();
        // 5 seconds in the past — well below any clock skew the
        // verifier would tolerate.
        let minted = mint_token(&kp.signing_key, &sample_claims(-5));
        let err = verify_token(&kp.verifying_key, &minted.token, Utc::now()).unwrap_err();
        match err {
            InviteTokenError::Expired(exp) => {
                assert_eq!(exp, minted.claims.exp);
            }
            other => panic!("expected Expired, got {other:?}"),
        }
    }

    #[test]
    fn test_verify_rejects_malformed_token() {
        let kp = KeyPair::generate();
        let err = verify_token(&kp.verifying_key, "no-separator", Utc::now()).unwrap_err();
        assert!(matches!(err, InviteTokenError::Malformed(_)));

        let err = verify_token(&kp.verifying_key, ".only-sig", Utc::now()).unwrap_err();
        assert!(matches!(err, InviteTokenError::Malformed(_)));

        let err = verify_token(&kp.verifying_key, "claims.", Utc::now()).unwrap_err();
        assert!(matches!(err, InviteTokenError::Malformed(_)));
    }

    #[test]
    fn test_verify_rejects_garbage_signature() {
        let kp = KeyPair::generate();
        let minted = mint_token(&kp.signing_key, &sample_claims(3600));
        let (claims_part, _sig) = minted.token.split_once('.').unwrap();
        let tampered = format!("{claims_part}.AAAA");
        let err = verify_token(&kp.verifying_key, &tampered, Utc::now()).unwrap_err();
        assert!(matches!(err, InviteTokenError::BadSignature));
    }

    #[test]
    fn test_tampering_with_principal_name_invalidates_signature() {
        let kp = KeyPair::generate();
        let mut claims = sample_claims(3600);
        let minted = mint_token(&kp.signing_key, &claims);
        // Mutate AFTER minting — the encoded bytes don't match the
        // signature anymore.
        claims.principal_name = "evil-name".to_string();
        let forged = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap()),
            minted.token.split_once('.').unwrap().1,
        );
        let err = verify_token(&kp.verifying_key, &forged, Utc::now()).unwrap_err();
        assert!(matches!(err, InviteTokenError::BadSignature));
    }

    #[test]
    fn test_tampering_with_scope_invalidates_signature() {
        let kp = KeyPair::generate();
        let mut claims = sample_claims(3600);
        claims.scope = vec![Permission::ManageSettings, Permission::Chat];
        let minted = mint_token(&kp.signing_key, &claims);
        // Strip the scope and re-mint to a "blank" claims shape;
        // the verifier's pre-image build will produce a different
        // pre-image than the signer used.
        let mut tampered = minted.claims.clone();
        tampered.scope = vec![];
        let forged = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&tampered).unwrap()),
            minted.token.split_once('.').unwrap().1,
        );
        let err = verify_token(&kp.verifying_key, &forged, Utc::now()).unwrap_err();
        assert!(matches!(err, InviteTokenError::BadSignature));
    }

    #[test]
    fn test_tampering_with_exp_invalidates_signature() {
        let kp = KeyPair::generate();
        let claims = sample_claims(3600);
        let minted = mint_token(&kp.signing_key, &claims);
        // Push the expiry into the past — the verifier sees a
        // different pre-image than the signer used.
        let tampered = InviteClaims {
            exp: Utc::now() - chrono::Duration::seconds(60),
            ..minted.claims.clone()
        };
        let forged = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&tampered).unwrap()),
            minted.token.split_once('.').unwrap().1,
        );
        let err = verify_token(&kp.verifying_key, &forged, Utc::now()).unwrap_err();
        // Could be BadSignature (because we changed the pre-image)
        // or Expired (if the verifier rejects on exp first). Both
        // are acceptable outcomes — the token is rejected either way.
        assert!(matches!(
            err,
            InviteTokenError::BadSignature | InviteTokenError::Expired(_)
        ));
    }

    #[test]
    fn test_invite_token_domain_separates_from_a2a() {
        // The invite-token domain tag MUST be different from the
        // a2a domain tag. If both used the same prefix, a signature
        // over an a2a envelope could validate against an invite
        // token (or vice versa) — a transversal collision.
        assert_ne!(
            INVITE_TOKEN_DOMAIN,
            super::super::a2a_signature::A2A_SIGNATURE_DOMAIN
        );
    }

    #[tokio::test]
    async fn test_revoke_set_adds_and_checks() {
        let set = InviteRevocationSet::new();
        let jti = Uuid::new_v4();
        assert!(!set.is_revoked(&jti).await);
        set.revoke(jti).await.unwrap();
        assert!(set.is_revoked(&jti).await);
        assert_eq!(set.len().await, 1);
    }

    #[tokio::test]
    async fn test_revoke_set_caps_at_max() {
        let set = InviteRevocationSet::new();
        let first = Uuid::new_v4();
        set.revoke(first).await.unwrap();
        let mut last = first;
        for _ in 0..(MAX_REVOKED_JTIS + 10) {
            last = Uuid::new_v4();
            set.revoke(last).await.unwrap();
        }
        // The oldest revocations give way, one for each new one.
        assert_eq!(set.len().await, MAX_REVOKED_JTIS);
        assert!(!set.is_revoked(&first).await);
        assert!(set.is_revoked(&last).await);
    }

    #[tokio::test]
    async fn a_revoked_invite_stays_revoked_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime/invite_revocations.json");
        let jti = Uuid::new_v4();
        InviteRevocationSet::open(path.clone())
            .revoke(jti)
            .await
            .unwrap();

        let set = InviteRevocationSet::open(path.clone());
        assert!(set.is_revoked(&jti).await);
        assert!(!set.is_revoked(&Uuid::new_v4()).await);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // One whose tokens have all expired goes at the next change.
        let old = Uuid::new_v4();
        let file = serde_json::json!({"revoked": {
            old.to_string(): Utc::now() - chrono::Duration::days(1),
            jti.to_string(): Utc::now() + chrono::Duration::days(1),
        }});
        std::fs::write(&path, file.to_string()).unwrap();
        let set = InviteRevocationSet::open(path);
        set.revoke(Uuid::new_v4()).await.unwrap();
        assert!(!set.is_revoked(&old).await);
        assert!(set.is_revoked(&jti).await);
        assert_eq!(set.len().await, 2);
    }

    #[tokio::test]
    async fn an_unreadable_revocation_file_refuses_every_invite_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invite_revocations.json");
        std::fs::write(&path, "{broken").unwrap();
        let set = InviteRevocationSet::open(path.clone());
        assert!(set.is_revoked(&Uuid::new_v4()).await);
        let refused = set.revoke(Uuid::new_v4()).await.unwrap_err();
        assert!(refused.contains("cannot be read"), "{refused}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");
    }

    #[tokio::test]
    async fn a_revocation_that_is_not_saved_is_an_error_and_holds_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("runtime");
        std::fs::create_dir(&folder).unwrap();
        let set = InviteRevocationSet::open(folder.join("invite_revocations.json"));
        // A file where the folder was: nothing can be written there.
        std::fs::remove_dir(&folder).unwrap();
        std::fs::write(&folder, "").unwrap();
        let jti = Uuid::new_v4();
        assert!(set.revoke(jti).await.is_err());
        assert!(set.is_revoked(&jti).await);
    }
}
