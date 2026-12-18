//! No daemon or network access. The webview supplies only a manifest or ID.
use crate::mods::{Library, Store, Theme};

fn store() -> Result<Store, String> {
    Ok(Store::new(
        &crate::home::peko_home().ok_or("No open Peko folder")?,
    ))
}

#[tauri::command]
pub fn mods_list() -> Result<Library, String> {
    store()?.list().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn mod_preview(manifest: String) -> Result<Theme, String> {
    crate::mods::preview(&manifest).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn mod_install(manifest: String) -> Result<(), String> {
    store()?.install(&manifest).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn mod_select(id: Option<String>) -> Result<(), String> {
    store()?.select(id.as_deref()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn mod_remove(id: String) -> Result<(), String> {
    store()?.remove(&id).map_err(|e| e.to_string())
}
