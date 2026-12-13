//! ADR-151: signing in adds this computer to its person's devices
//! (`tunnel::sign_in` has the rules), and a folder whose person signed out
//! keeps its pekos paused (`principal::paused`).

use std::time::{Duration, Instant};

use peko_subject::ActorRef;
use secrecy::SecretString;

use super::AppState;
use crate::ipc::handlers::credential::CredentialHost as _;
use crate::ipc::handlers::tunnel::TunnelHost as _;
use crate::principal::paused;
use crate::tunnel::registration::{actor_store, hub_http_origin, linked_account};
use crate::tunnel::sign_in::{
    self as rules, Admission, HubAccount, SignInAnswer, SignInState, TOKEN_NAME, TOKEN_NAMESPACE,
};

/// A sign-in waiting for a code from a device already on the list (D2).
pub(crate) struct PendingSignIn {
    account: HubAccount,
    token: String,
    bundle: Option<String>,
    /// The folder was local before this sign-in: stopping it undoes the
    /// registration.
    was_local: bool,
    /// The folder's pekos were paused when it started.
    was_paused: bool,
    /// The person's own name before, put back if the sign-in is undone
    /// (registering takes the account's name from PekoHub).
    name_before: Option<String>,
    /// ADR-151 §8 R2: the account's devices start over with this computer:
    /// stopping the sign-in leaves the folder the account's, signed out,
    /// for when PekoHub has the new list.
    starting_over: bool,
}

/// How long a sign-in waits for PekoHub to send the account's device
/// list (and, for a first device, to take the list it starts).
const LIST_WAIT: Duration = Duration::from_secs(40);

/// Where the account's device list stands for this computer.
enum ListState {
    /// This computer is on it.
    OnIt,
    /// The list is here, and this computer is not on it.
    NotOnIt,
    /// Nothing arrived in time.
    Unknown,
}

impl AppState {
    /// ADR-152 D8: PekoHub refused this computer as unknown: it was
    /// removed on PekoHub's website, or another device took it off the
    /// list. Mark it, once, for the owner to decide here (sign in again,
    /// or remove it from this computer), and stop knocking.
    pub(crate) async fn forgotten_by_hub(&self) {
        if rules::removed(&self.path_resolver).is_some() {
            return;
        }
        let how = if self.device_sync().status().await.on_list {
            "forgotten"
        } else {
            "off_list"
        };
        if let Err(e) = rules::mark_removed(&self.path_resolver, how) {
            tracing::warn!("could not mark this computer as removed: {e}");
            return;
        }
        tracing::warn!(how, "PekoHub no longer knows this computer");
        let state = self.clone();
        tokio::spawn(async move {
            if let Err(e) = state.sign_out_because(how).await {
                tracing::warn!("could not sign out a computer PekoHub forgot: {e:#}");
                AppState::stop_tunnel(&state).await;
            }
        });
    }

    /// ADR-151 §9: a folder is signed in only while this computer is on
    /// its account's devices. Signed in and not on them (a folder from
    /// before ADR-151, a start-over cut short by a restart), it signs out:
    /// its pekos wait, and the app shows the sign-in screen, saying why.
    pub(crate) async fn sign_out_if_off_list(&self) {
        if rules::is_signed_out(&self.path_resolver)
            || self.pending_sign_in.lock().await.is_some()
            || !self.tunnel_connected().await
        {
            return;
        }
        // Only a list that came over this connection says it is not on it
        // (one held from before names it, or is none).
        let status = self.device_sync().status().await;
        if status.on_list || status.devices.is_empty() || status.account.is_none() {
            return;
        }
        if linked_account(&self.path_resolver).await.is_none() {
            return;
        }
        tracing::warn!("this computer is not on its account's devices: signing out");
        if let Err(e) = rules::mark_removed(&self.path_resolver, "not_on_list") {
            tracing::warn!("could not note why the folder signed out: {e}");
        }
        if let Err(e) = self.sign_out_because("not_on_list").await {
            tracing::warn!("could not sign out a computer off its list: {e:#}");
        }
    }

    /// D2: sign this folder in as the account `token` belongs to.
    pub(super) async fn sign_in(
        &self,
        hub: &str,
        token: &str,
        bundle: Option<String>,
        bring: bool,
    ) -> anyhow::Result<SignInAnswer> {
        let origin = crate::tunnel::credential::official_hub_url(&hub_http_origin(hub)?);
        let account = rules::account_of(&origin, token).await?;
        let linked = linked_account(&self.path_resolver).await;
        let handle = actor_store(&self.path_resolver).person_handle().await;
        let pekos =
            u32::try_from(self.principal_manager.list_all().await.len()).unwrap_or(u32::MAX);
        match rules::admit(
            linked.as_ref().map(|l| l.id.as_str()),
            handle.as_deref(),
            &account,
            pekos,
            bring,
        ) {
            Admission::Refuse(said) => anyhow::bail!(said),
            Admission::Ask { pekos } => {
                return Ok(SignInAnswer {
                    state: SignInState::NeedsDecision { pekos },
                    account,
                    restart: false,
                })
            }
            Admission::Proceed => {}
        }
        let pending = PendingSignIn {
            account,
            token: token.to_string(),
            bundle,
            was_local: linked.is_none(),
            was_paused: paused::is(),
            name_before: actor_store(&self.path_resolver).person_chosen_name().await,
            starting_over: false,
        };
        // A sign-in started again replaces one that waits, and waits for
        // PekoHub's current list, not one held from before. It is held from
        // here on, so nothing takes the folder for one off its list.
        let account = pending.account.clone();
        *self.pending_sign_in.lock().await = Some(pending);
        self.principal_manager.device_lists().forget_unanchored();
        if let Err(e) = self.register_runtime(hub, token).await {
            self.pending_sign_in.lock().await.take();
            return Err(e);
        }
        match self.wait_for_list().await {
            ListState::OnIt => {
                let pending = self.take_pending().await?;
                self.finish_sign_in(pending).await
            }
            ListState::NotOnIt => {
                // ADR-151 §8 R2: this computer asked to start the devices
                // over, and PekoHub has not done it yet.
                if let Some((reset, true)) = self.device_sync().reset_view() {
                    return self.starting_over(reset.due_at).await;
                }
                // ADR-153 D1: ask the account's devices; a code still works
                // for one release (D5).
                match self.device_sync().ask().await {
                    Ok(number) => Ok(SignInAnswer {
                        state: SignInState::NeedsApproval {
                            number: Some(number),
                            devices: self.approving_devices().await,
                            ended: None,
                        },
                        account,
                        restart: false,
                    }),
                    Err(e) => {
                        if let Some(pending) = self.pending_sign_in.lock().await.take() {
                            self.undo_sign_in(&pending).await;
                        }
                        anyhow::bail!(e);
                    }
                }
            }
            ListState::Unknown => {
                if let Some(pending) = self.pending_sign_in.lock().await.take() {
                    self.undo_sign_in(&pending).await;
                }
                anyhow::bail!(
                    "PekoHub did not send your account's devices in time. Check the connection \
                     and sign in again."
                )
            }
        }
    }

    /// The sign-in that waits, taken to be finished.
    async fn take_pending(&self) -> anyhow::Result<PendingSignIn> {
        self.pending_sign_in
            .lock()
            .await
            .take()
            .ok_or_else(|| anyhow::anyhow!("[no_sign_in] The sign-in was stopped meanwhile"))
    }

    /// ADR-153: the account's devices that can approve this computer.
    async fn approving_devices(&self) -> Vec<(String, String)> {
        use crate::security::device_list::DeviceKind;
        self.device_sync()
            .status()
            .await
            .devices
            .into_iter()
            .filter_map(|m| {
                let kind = match m.device.kind {
                    DeviceKind::Computer => "computer",
                    DeviceKind::Phone => "phone",
                    DeviceKind::Recovery => return None,
                };
                Some((
                    m.device.name.unwrap_or_else(|| kind.to_string()),
                    kind.into(),
                ))
            })
            .fold(Vec::new(), |mut seen: Vec<(String, String)>, device| {
                // Two computers of the same name are one to the person reading.
                if !seen.contains(&device) {
                    seen.push(device);
                }
                seen
            })
    }

    /// ADR-153: wait for a device already on the list to approve this
    /// computer: up to `ASK_WAIT`, then say where the ask stands. `again`
    /// asks anew.
    pub(super) async fn sign_in_wait(&self, again: bool) -> anyhow::Result<SignInAnswer> {
        const ASK_WAIT: Duration = Duration::from_secs(20);
        let account = match self.pending_sign_in.lock().await.as_ref() {
            Some(pending) => pending.account.clone(),
            None => anyhow::bail!("[no_sign_in] No sign-in is waiting. Sign in again."),
        };
        let sync = self.device_sync();
        if again || sync.ask_view().is_none() {
            sync.ask().await.map_err(|e| anyhow::anyhow!(e))?;
        }
        let deadline = Instant::now() + ASK_WAIT;
        let view = loop {
            let view = sync.ask_view();
            let over = view.as_ref().is_none_or(|v| v.outcome.is_some());
            if over || Instant::now() >= deadline {
                break view;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        let ended = match view {
            Some(view) => match view.outcome {
                Some(Ok(())) => {
                    sync.close_ask().await;
                    let pending = self.pending_sign_in.lock().await.take().ok_or_else(|| {
                        anyhow::anyhow!("[no_sign_in] The sign-in was stopped meanwhile")
                    })?;
                    return self.finish_sign_in(pending).await;
                }
                Some(Err(why)) => {
                    sync.close_ask().await;
                    Some(why)
                }
                None => {
                    return Ok(SignInAnswer {
                        state: SignInState::NeedsApproval {
                            number: Some(view.number),
                            devices: self.approving_devices().await,
                            ended: None,
                        },
                        account,
                        restart: false,
                    })
                }
            },
            None => Some("The request ended. Ask again.".to_string()),
        };
        Ok(SignInAnswer {
            state: SignInState::NeedsApproval {
                number: None,
                devices: self.approving_devices().await,
                ended,
            },
            account,
            restart: false,
        })
    }

    /// ADR-151 §8 R2: a sign-in that waits for approval starts the
    /// account's devices over instead, with this computer as the first.
    /// The wait is the account's, on PekoHub: this computer is not signed
    /// in meanwhile (once the person has read the date, the sign-in ends
    /// as `park_start_over` says), and signing in after it finishes.
    pub(super) async fn sign_in_start_over(&self) -> anyhow::Result<SignInAnswer> {
        let account = match self.pending_sign_in.lock().await.as_ref() {
            Some(pending) => pending.account.clone(),
            None => anyhow::bail!("[no_sign_in] No sign-in is waiting. Sign in again."),
        };
        self.device_sync().close_ask().await;
        let due_at = self
            .device_sync()
            .start_over()
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        let _ = self
            .observability()
            .audit_security_with_caller(
                Some(&ActorRef::User("local".into())),
                "account.start_over_requested",
                None,
                serde_json::json!({
                    "account": format!("user:hub:{}", account.id),
                    "due_at": due_at,
                }),
            )
            .await;
        self.starting_over(due_at).await
    }

    /// The account's devices start over with this computer on `due_at`:
    /// the sign-in waits on the screen that says so, where *Don't start
    /// over* stops it.
    async fn starting_over(&self, due_at: String) -> anyhow::Result<SignInAnswer> {
        let mut held = self.pending_sign_in.lock().await;
        let Some(pending) = held.as_mut() else {
            anyhow::bail!("[no_sign_in] The sign-in was stopped meanwhile");
        };
        pending.starting_over = true;
        Ok(SignInAnswer {
            state: SignInState::StartingOver { due_at },
            account: pending.account.clone(),
            restart: false,
        })
    }

    /// R2: the sign-in ends without the list. The folder stays the
    /// account's (its key is the new list's first device) and is signed
    /// out: its pekos wait, and the next sign-in finishes once PekoHub has
    /// the new list.
    async fn park_start_over(&self, pending: &PendingSignIn) -> anyhow::Result<()> {
        rules::mark_signed_out(&self.path_resolver, &pending.account.id)?;
        paused::set(true);
        AppState::stop_tunnel(self).await;
        Ok(())
    }

    /// An undone sign-in leaves the person's name as it was.
    async fn restore_name(&self, name: Option<&str>) {
        let store = actor_store(&self.path_resolver);
        if let Err(e) = store.set_person_chosen_name(name).await {
            tracing::warn!("could not put the person's name back: {e:#}");
            return;
        }
        let _ = crate::tunnel::people::name_local_user(&store).await;
    }

    /// ADR-151 §8 R2: stop the account's reset, from one of its devices or
    /// from the sign-in that asked for it (which then asks the devices
    /// again).
    pub(crate) async fn stop_start_over(&self) -> anyhow::Result<()> {
        self.device_sync()
            .stop_reset()
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        if let Some(pending) = self.pending_sign_in.lock().await.as_mut() {
            pending.starting_over = false;
        }
        Ok(())
    }

    /// D2: finish a sign-in that waits, with a code from a device already
    /// on the list. A wrong code leaves it waiting.
    pub(super) async fn sign_in_with_code(&self, code: &str) -> anyhow::Result<SignInAnswer> {
        if self.pending_sign_in.lock().await.is_none() {
            anyhow::bail!("[no_sign_in] No sign-in is waiting for a code. Sign in again.");
        }
        self.device_sync().close_ask().await;
        self.device_sync()
            .join(code)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        let pending = self.take_pending().await?;
        self.finish_sign_in(pending).await
    }

    /// D3: finish a sign-in that waits with the account's recovery key.
    pub(super) async fn sign_in_with_recovery_key(
        &self,
        key: &str,
    ) -> anyhow::Result<SignInAnswer> {
        if self.pending_sign_in.lock().await.is_none() {
            anyhow::bail!("[no_sign_in] No sign-in is waiting. Sign in again.");
        }
        self.device_sync().close_ask().await;
        self.device_sync()
            .join_with_recovery_key(key)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        let pending = self.take_pending().await?;
        self.finish_sign_in(pending).await
    }

    /// D2: stop a sign-in that waits for a code.
    pub(super) async fn cancel_sign_in(&self) -> anyhow::Result<()> {
        self.device_sync().close_ask().await;
        if let Some(pending) = self.pending_sign_in.lock().await.take() {
            if pending.starting_over {
                self.park_start_over(&pending).await?;
            } else {
                self.undo_sign_in(&pending).await;
            }
        }
        Ok(())
    }

    /// D7: sign this folder's person out. The folder stays theirs and this
    /// computer stays on their list; their pekos pause until they sign in
    /// again.
    pub(super) async fn sign_out(&self) -> anyhow::Result<()> {
        self.sign_out_because("asked").await
    }

    /// Sign out, for `why`: `asked` by the person, or the computer is not
    /// on the account's devices (`not_on_list`, ADR-151 §9) or PekoHub
    /// forgot it (ADR-152 D8).
    async fn sign_out_because(&self, why: &str) -> anyhow::Result<()> {
        let Some(account) = linked_account(&self.path_resolver).await else {
            anyhow::bail!("[not_signed_in] This Peko folder is not signed in to PekoHub");
        };
        *self.pending_sign_in.lock().await = None;
        rules::mark_signed_out(&self.path_resolver, &account.id)?;
        paused::set(true);
        AppState::stop_tunnel(self).await;
        self.forget_sign_in_token();
        let _ = self
            .observability()
            .audit_security_with_caller(
                Some(&ActorRef::User("local".into())),
                "account.sign_out",
                None,
                serde_json::json!({ "account": format!("user:hub:{}", account.id), "why": why }),
            )
            .await;
        Ok(())
    }

    /// Wait for the account's list to say where this computer stands.
    async fn wait_for_list(&self) -> ListState {
        let deadline = Instant::now() + LIST_WAIT;
        loop {
            let status = self.device_sync().status().await;
            if status.on_list {
                return ListState::OnIt;
            }
            // Only a list that came over a live connection says this
            // computer is not on it: a code is sent over the same one.
            if !status.devices.is_empty() && self.tunnel_connected().await {
                return ListState::NotOnIt;
            }
            if Instant::now() >= deadline {
                return ListState::Unknown;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// The computer is on the list: the folder is the account's.
    async fn finish_sign_in(&self, pending: PendingSignIn) -> anyhow::Result<SignInAnswer> {
        if let Some(bundle) = pending.bundle.as_deref() {
            self.set_credential(
                TOKEN_NAMESPACE,
                TOKEN_NAME,
                crate::common::vault::CredentialKind::OAuthToken,
                &SecretString::from(bundle.to_string()),
                None,
                None,
            )
            .await?;
        }
        rules::clear_signed_out(&self.path_resolver)?;
        // ADR-152 D8: signed in again, PekoHub knows this computer again.
        rules::clear_removed(&self.path_resolver)?;
        paused::set(false);
        let audit = self.observability();
        let local = ActorRef::User("local".into());
        let to = format!("user:hub:{}", pending.account.id);
        // D5: a local folder's pekos came along; they are the account's now.
        if pending.was_local {
            for principal in self.principal_manager.list_all().await {
                let _ = audit
                    .audit_security_with_caller(
                        Some(&local),
                        "principal.owner_transfer",
                        Some(&principal.id.0),
                        serde_json::json!({ "from": "user:local", "to": to, "via": "sign_in" }),
                    )
                    .await;
            }
        }
        let _ = audit
            .audit_security_with_caller(
                Some(&local),
                "account.sign_in",
                None,
                serde_json::json!({ "account": to }),
            )
            .await;
        // Pekos waiting to go online go now that this computer is listed.
        if let Some(dispatcher) = self.tunnel_dispatcher.read().await.clone() {
            tokio::spawn(async move { dispatcher.register_pending_principals().await });
        }
        Ok(SignInAnswer {
            state: SignInState::SignedIn,
            account: pending.account,
            restart: pending.was_paused,
        })
    }

    /// Put the folder back as it was before a sign-in that did not end on
    /// the list.
    async fn undo_sign_in(&self, pending: &PendingSignIn) {
        if pending.was_local {
            if let Err(e) = self.unregister_runtime(&pending.token, true).await {
                tracing::warn!("could not undo the sign-in's registration: {e:#}");
            }
            self.restore_name(pending.name_before.as_deref()).await;
        } else if pending.was_paused {
            AppState::stop_tunnel(self).await;
        }
    }

    /// Delete the folder's PekoHub sign-in from its vault.
    pub(crate) fn forget_sign_in_token(&self) {
        let found = self
            .vault
            .list_credentials(&crate::common::vault::CredentialFilter {
                namespace: Some(TOKEN_NAMESPACE.to_string()),
                kind: None,
                include_system: true,
            })
            .into_iter()
            .filter(|c| c.name == TOKEN_NAME);
        for credential in found {
            if let Err(e) = self.vault.delete_credential(&credential.id) {
                tracing::warn!("could not forget the PekoHub sign-in: {e}");
            }
        }
    }
}
