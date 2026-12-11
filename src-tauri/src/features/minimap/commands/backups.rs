// Cyclopedia map backups (`<client>/canary-studio-backups/`): list and restore.

use crate::features::minimap::client_guard::ensure_client_folder;
use crate::features::minimap::map_writer::{self, BackupInfo};

/// Restorable map backups of the client (edit, replace and the F3 gate
/// layout), newest first.
#[tauri::command]
pub async fn minimap_list_backups(tibia_path: String) -> Result<Vec<BackupInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = ensure_client_folder(&tibia_path)?;
        map_writer::list_backups(&root)
    })
    .await
    .map_err(|e| format!("Backup list task failed: {}", e))?
}

/// Make backup `name`'s map active again (missing files copied back, the
/// catalog's `map` entry repointed). Refused while the client runs; safe to
/// run twice. Returns the restored map file name.
#[tauri::command]
pub async fn minimap_restore_backup(tibia_path: String, name: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || map_writer::restore_backup(&tibia_path, &name)).await.map_err(|e| format!("Restore task failed: {}", e))?
}
