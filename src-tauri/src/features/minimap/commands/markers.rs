// Marker editing: save `minimap/minimapmarkers.bin` and serve the client's
// marker icon sheet from its RCC.

use crate::core::fs_util::write_atomic;
use crate::features::minimap::client_guard::{ensure_client_folder, ensure_client_not_running};
use crate::features::minimap::commands::io::MinimapMarkerDto;
use crate::features::minimap::parsers::{encode_marker_file, parse_marker_file, MarkerFile};
use crate::features::rcc::rcc_parser::RccFile;
use std::path::PathBuf;
use tauri::ipc::Response;

/// Path of the marker icon sheet inside `bin/graphics_resources.rcc`
/// (one 11x11 cell per marker type, left to right).
const MARKER_ICONS_PATH: &str = "images/minimap/markers.png";

/// Result of a marker save.
#[derive(serde::Serialize)]
pub struct SaveMarkersResult {
    pub path: String,
    /// One-time backup of the client's original file (`None` when there was no
    /// file to back up).
    pub backup_path: Option<String>,
}

/// Write the markers to `<client>/minimap/minimapmarkers.bin` (raw protobuf,
/// field order like the client; unknown fields kept). The first save copies
/// the existing file to `minimapmarkers.original.bin`. Refuses while the
/// client is running.
#[tauri::command]
pub async fn minimap_save_markers(tibia_path: String, markers: Vec<MinimapMarkerDto>) -> Result<SaveMarkersResult, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<SaveMarkersResult, String> {
        let root = ensure_client_folder(&tibia_path)?;
        ensure_client_not_running(&root)?;

        let dir = root.join("minimap");
        let path = dir.join("minimapmarkers.bin");
        let backup = dir.join("minimapmarkers.original.bin");

        // Keep unknown top-level fields of the current file.
        let mut file = MarkerFile::default();
        if path.is_file() {
            let current = std::fs::read(&path).map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
            if let Ok(parsed) = parse_marker_file(&current) {
                file.extra = parsed.extra;
            }
            // Atomic (temp + rename): a failed copy must not leave a truncated
            // backup that later saves would then never replace.
            if !backup.exists() {
                write_atomic(&backup, &current).map_err(|e| format!("Failed to back up {}: {:#}", path.display(), e))?;
            }
        } else {
            std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create {}: {}", dir.display(), e))?;
        }

        file.markers = markers.into_iter().map(MinimapMarkerDto::into_raw).collect::<Result<_, _>>()?;
        let bytes = encode_marker_file(&file);
        write_atomic(&path, &bytes).map_err(|e| format!("Failed to write {}: {:#}", path.display(), e))?;

        Ok(SaveMarkersResult {
            path: path.to_string_lossy().to_string(),
            backup_path: backup.is_file().then(|| backup.to_string_lossy().to_string()),
        })
    })
    .await
    .map_err(|e| format!("Save task failed: {}", e))?
}

/// Read one resource out of an RCC file without touching the RCC browser's state.
pub fn read_rcc_resource(rcc_path: &std::path::Path, resource: &str) -> Result<Vec<u8>, String> {
    let data = std::fs::read(rcc_path).map_err(|e| format!("Failed to read {}: {}", rcc_path.display(), e))?;
    let rcc = RccFile::parse(&data).map_err(|e| format!("Failed to parse {}: {}", rcc_path.display(), e))?;
    rcc.entries.into_iter().find(|e| !e.is_directory && e.path == resource).map(|e| e.data).ok_or_else(|| format!("{} not found in {}", resource, rcc_path.display()))
}

/// PNG bytes of the client's marker icon sheet (`images/minimap/markers.png`
/// in `<client>/bin/graphics_resources.rcc`), as binary IPC. Errors when it
/// can't be found (the UI then draws plain dots).
#[tauri::command]
pub async fn minimap_marker_icons(tibia_path: String) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Response, String> {
        let rcc_path = PathBuf::from(&tibia_path).join("bin").join("graphics_resources.rcc");
        let png = read_rcc_resource(&rcc_path, MARKER_ICONS_PATH)?;
        if !png.starts_with(b"\x89PNG") {
            return Err(format!("{} is not a PNG", MARKER_ICONS_PATH));
        }
        Ok(Response::new(png))
    })
    .await
    .map_err(|e| format!("Marker icon task failed: {}", e))?
}
