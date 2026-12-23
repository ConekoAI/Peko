/// The folder the engine keeps pekos, models, and keys in
/// (`crate::home::peko_home`).
#[tauri::command]
pub fn peko_home_dir() -> Result<String, String> {
    peko_home()
        .map(|p| p.display().to_string())
        .ok_or_else(|| "could not determine the peko folder".to_string())
}

/// [`peko_home_dir`] as a path, for commands that confine file access
/// to the engine's folder.
pub(crate) fn peko_home() -> Option<std::path::PathBuf> {
    crate::home::peko_home()
}
