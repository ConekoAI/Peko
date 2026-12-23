//! Root-side adapter that exposes the in-memory credential vault to
//! `peko-providers` through the [`peko_provider_api::CredentialProvider`]
//! trait.
//!
//! `peko-providers` cannot take a direct dependency on
//! `crate::common::vault::Vault` (which depends on `peko-identity` for
//! encryption); instead it consumes `Arc<dyn CredentialProvider>`,
//! and the daemon-side composition code wraps the live vault in a
//! [`VaultCredentialProvider`] before handing it to
//! `LlmResolver::with_credential_provider`.
//!
//! Phase 6 of the post-migration cleanup.

use std::sync::Arc;

#[cfg(test)]
use secrecy::SecretString;

use peko_provider_api::credentials::{CredentialError, CredentialMaterial, CredentialProvider};

use crate::common::vault::Vault;

/// `peko-provider-api::CredentialProvider` implementation backed by
/// the in-memory [`Vault`].
///
/// The trait methods delegate to the underlying vault; the `Vault` is
/// held through an `Arc` so `VaultCredentialProvider` itself is cheap
/// to clone and to share across `LlmResolver` instances.
#[derive(Clone)]
pub struct VaultCredentialProvider {
    vault: Arc<Vault>,
}

impl VaultCredentialProvider {
    /// Wrap a live [`Vault`] in the trait adapter.
    #[must_use]
    pub fn new(vault: Arc<Vault>) -> Self {
        Self { vault }
    }

    /// Borrow the underlying vault. Used by tests that need the full
    /// vault API (e.g., to seed a credential before constructing a
    /// `VaultCredentialProvider`).
    #[must_use]
    pub fn vault(&self) -> &Arc<Vault> {
        &self.vault
    }
}

impl CredentialProvider for VaultCredentialProvider {
    fn get_credential(&self, id: &str) -> Result<Option<Arc<CredentialMaterial>>, CredentialError> {
        // `Vault::get_credential` never errors — it returns `None` on
        // poisoned-lock / missing-id. Map the success value and wrap
        // in `Ok` since the trait signature demands `Result<_, _>`.
        Ok(self.vault.get_credential(id).map(|c| {
            Arc::new(CredentialMaterial {
                material: c.material,
            })
        }))
    }

    fn token_source(&self, id: &str) -> Option<Arc<dyn peko_provider_api::TokenSource>> {
        let credential = self.vault.get_credential(id)?;
        crate::common::chatgpt_plan::is_plan_credential(&credential).then(|| {
            Arc::new(crate::common::chatgpt_plan::PlanTokenSource::new(
                self.vault.clone(),
                id,
            )) as Arc<dyn peko_provider_api::TokenSource>
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::vault::{Credential, CredentialKind};
    use secrecy::ExposeSecret;

    fn test_vault() -> (tempfile::TempDir, Arc<Vault>) {
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(Vault::for_test(dir.path(), "test-passphrase"));
        (dir, vault)
    }

    #[test]
    fn get_credential_returns_material_for_known_id() {
        let (_dir, vault) = test_vault();
        let cred = Credential::now(
            "provider:openai",
            "default",
            CredentialKind::ApiKey,
            SecretString::new("sk-test".into()),
        );
        vault.set_credential(&cred).unwrap();

        let provider = VaultCredentialProvider::new(vault);
        let material = provider
            .get_credential(&cred.id)
            .unwrap()
            .expect("credential must be present");
        assert_eq!(material.material.expose_secret(), "sk-test");
    }

    #[test]
    fn get_credential_returns_none_for_unknown_id() {
        let (_dir, vault) = test_vault();
        let provider = VaultCredentialProvider::new(vault);
        assert!(provider.get_credential("missing").unwrap().is_none());
    }
}
