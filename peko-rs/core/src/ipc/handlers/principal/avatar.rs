//! `PrincipalAvatarSet` / `AvatarPrepare` / `AvatarGet`: a peko's own
//! picture (ADR-137), made and kept by this computer and drawn by the app
//! through it.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use peko_auth::caller::CallerContext;
use peko_auth::ownership::{check_permission, principal_resource, Permission};
use tracing::warn;

use super::{host_keys, load_principal, PrincipalHost};
use crate::ipc::packet::ResponsePacket;
use crate::ipc::response_sink::ResponseSink;
use crate::ipc::send_response::send_response;
use crate::principal::avatar::{self, Picture};
use crate::tunnel::AvatarPeko;

/// A picture that could not be found is not looked for again sooner
/// than this (D4).
const RETRY_AFTER: Duration = Duration::from_mins(10);

async fn error(sink: &dyn ResponseSink, request_id: u64, message: String) -> anyhow::Result<()> {
    send_response(
        sink,
        ResponsePacket::Error {
            request_id,
            message,
        },
    )
    .await
}

async fn picture(
    sink: &dyn ResponseSink,
    request_id: u64,
    picture: &Picture,
) -> anyhow::Result<()> {
    send_response(
        sink,
        ResponsePacket::AvatarPicture {
            request_id,
            hash: picture.hash.clone(),
            content_type: picture.content_type.to_string(),
            image: STANDARD.encode(&picture.bytes),
        },
    )
    .await
}

/// Make a picture from base64 `image`, off the async runtime.
async fn made(image: &str) -> Result<Picture, String> {
    let bytes = STANDARD
        .decode(image.trim().as_bytes())
        .map_err(|_| "the picture is not base64".to_string())?;
    tokio::task::spawn_blocking(move || avatar::make(&bytes))
        .await
        .map_err(|e| format!("could not make the picture: {e}"))?
}

/// `principal_avatar_set`: make the peko's picture and name it as its
/// avatar.
pub(super) async fn set(
    host: &dyn PrincipalHost,
    caller: &CallerContext,
    sink: &dyn ResponseSink,
    request_id: u64,
    name: String,
    image: String,
) -> anyhow::Result<()> {
    if let Err(e) = crate::common::identifiers::validate_agent_name(&name) {
        return error(
            sink,
            request_id,
            format!("[unsafe_name] invalid peko name: {e}"),
        )
        .await;
    }
    let Some(principal) = load_principal(host, &name).await else {
        return error(sink, request_id, format!("Peko '{name}' not found")).await;
    };
    {
        let config = principal.config.read().await;
        let resource = principal_resource(&*config);
        if let Err(denied) = check_permission(
            &resource,
            Permission::ManageSettings,
            &caller.permission_subject(resource.owner()),
            &*host_keys(host),
        ) {
            return error(sink, request_id, denied.to_string()).await;
        }
    }
    if let Err(e) = host
        .authority_for(caller)
        .shared_config_write_for_name(&name)
        .await
    {
        return error(sink, request_id, format!("[permission_denied] {e}")).await;
    }
    let picture = match made(&image).await {
        Ok(picture) => picture,
        Err(e) => return error(sink, request_id, format!("[bad_request] {e}")).await,
    };
    if let Err(e) = avatar::store(&principal.workspace_path, &picture) {
        return error(sink, request_id, format!("Couldn't keep the picture: {e}")).await;
    }
    let value = picture.avatar();
    match host
        .principal_manager()
        .update_config(&name, |config| config.identity.avatar = Some(value))
        .await
    {
        Ok(principal) => {
            // PekoHub shows the avatar with the profile; a public peko's
            // picture goes with it (D6).
            if let Some(dispatcher) = host.tunnel_dispatcher().await {
                if let Err(e) = dispatcher.announce_single_instance(&name).await {
                    warn!(principal = %name, "re-announce after picture change failed: {e}");
                }
            }
            send_response(
                sink,
                ResponsePacket::PrincipalUpdated {
                    request_id,
                    principal: principal.summary_in(host.principal_manager()).await,
                },
            )
            .await
        }
        Err(e) => error(sink, request_id, format!("Failed to update peko: {e}")).await,
    }
}

/// `avatar_prepare`: make a picture without keeping it.
pub(super) async fn prepare(
    caller: &CallerContext,
    sink: &dyn ResponseSink,
    request_id: u64,
    image: String,
) -> anyhow::Result<()> {
    if !caller.is_local() {
        return error(
            sink,
            request_id,
            "[permission_denied] only from this computer".into(),
        )
        .await;
    }
    match made(&image).await {
        Ok(made) => picture(sink, request_id, &made).await,
        Err(e) => error(sink, request_id, format!("[bad_request] {e}")).await,
    }
}

/// When each picture last could not be found.
fn misses() -> &'static Mutex<HashMap<String, Instant>> {
    static MISSES: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    MISSES.get_or_init(Mutex::default)
}

fn missed_lately(hash: &str) -> bool {
    let mut misses = misses()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    misses.retain(|_, at| at.elapsed() < RETRY_AFTER);
    misses.contains_key(hash)
}

fn missed(hash: &str) {
    misses()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(hash.to_string(), Instant::now());
}

/// `avatar_get`: the picture named `hash`, from this computer's pekos,
/// the cache, the peko's computer, or PekoHub's copy, in that order (D4).
#[allow(clippy::too_many_arguments)]
pub(super) async fn get(
    host: &dyn PrincipalHost,
    caller: &CallerContext,
    sink: &dyn ResponseSink,
    request_id: u64,
    hash: String,
    name: Option<String>,
    peko: AvatarPeko,
    public: bool,
) -> anyhow::Result<()> {
    if !caller.is_local() {
        return error(
            sink,
            request_id,
            "[permission_denied] only from this computer".into(),
        )
        .await;
    }
    if !avatar::is_hash(&hash) {
        return error(
            sink,
            request_id,
            "[bad_request] not a picture's name".into(),
        )
        .await;
    }

    // 1. A peko on this computer.
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        if crate::common::identifiers::validate_agent_name(&name).is_ok() {
            if let Some(principal) = load_principal(host, &name).await {
                if let Some(found) = avatar::load(&principal.workspace_path, &hash) {
                    return picture(sink, request_id, &found).await;
                }
            }
        }
    }
    let shown = format!("{}{hash}", avatar::PREFIX);
    for principal in host.principal_manager().list_all().await {
        if principal.config.read().await.identity.avatar.as_deref() == Some(shown.as_str()) {
            if let Some(found) = avatar::load(&principal.workspace_path, &hash) {
                return picture(sink, request_id, &found).await;
            }
        }
    }

    // This computer's person's own picture.
    let person_dir = crate::tunnel::registration::actor_store(&host.path_resolver()).person_dir();
    if let Some(found) = avatar::load(&person_dir, &hash) {
        return picture(sink, request_id, &found).await;
    }

    // 2. The cache.
    let cache = avatar::Cache::new(&host.cache_dir());
    if let Some(found) = cache.get(&hash) {
        return picture(sink, request_id, &found).await;
    }
    if missed_lately(&hash) {
        return error(
            sink,
            request_id,
            "[unavailable] not found lately; asked again later".into(),
        )
        .await;
    }

    // 3. The peko's computer; 4. PekoHub's copy of a public picture.
    let mut why = "this computer is not connected to other computers".to_string();
    if let Some(port) = host.tunnel_channel_port() {
        match port.fetch_avatar(&peko, &hash).await {
            Ok(found) => {
                if let Err(e) = cache.put(&found) {
                    warn!("picture not cached: {e}");
                }
                return picture(sink, request_id, &found).await;
            }
            Err(e) => why = e.to_string(),
        }
        if public {
            if let Some(found) = port.fetch_public_avatar(&hash).await {
                if let Err(e) = cache.put(&found) {
                    warn!("picture not cached: {e}");
                }
                return picture(sink, request_id, &found).await;
            }
        }
    }
    missed(&hash);
    error(sink, request_id, format!("[unavailable] {why}")).await
}
