use crate::core::protobuf::minimap::MinimapMarker;
use crate::core::protobuf::shared::Coordinate;
use crate::features::minimap::commands::cyclopedia;
use crate::features::minimap::parsers::mapdat::TileKind;
use crate::features::minimap::parsers::otmm;
use crate::features::minimap::parsers::{load_marker_file, RawMarker};
use base64::Engine;
use std::path::PathBuf;
use tauri::ipc::Response;

// ── Markers (minimap.proto) ────────────────────────────────────────────────

/// A minimap marker flattened for the frontend. Carries every field of
/// `minimap.proto` plus the raw bytes of unknown fields, so a load → save
/// round trip without edits is byte-identical.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct MinimapMarkerDto {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    /// Marker icon type (cell of `images/minimap/markers.png`).
    pub r#type: u32,
    pub description: String,
    /// `MinimapMarker.unknown_4`; the client writes 0.
    #[serde(default)]
    pub unknown_4: u32,
    /// Base64 of fields unknown to `minimap.proto` (absent when none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
}

impl MinimapMarkerDto {
    pub fn from_raw(raw: RawMarker) -> Self {
        let m = raw.marker;
        let pos = m.position.unwrap_or_default();
        MinimapMarkerDto {
            x: pos.x.unwrap_or(0),
            y: pos.y.unwrap_or(0),
            z: pos.z.unwrap_or(0),
            r#type: m.r#type.unwrap_or(0),
            description: m.description.unwrap_or_default(),
            unknown_4: m.unknown_4.unwrap_or(0),
            extra: if raw.extra.is_empty() {
                None
            } else {
                Some(base64::engine::general_purpose::STANDARD.encode(&raw.extra))
            },
        }
    }

    /// Back to the wire model, with every field present like the client writes it.
    pub fn into_raw(self) -> Result<RawMarker, String> {
        let extra = match self.extra {
            Some(b64) if !b64.is_empty() => base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| format!("Invalid marker extra bytes: {}", e))?,
            _ => Vec::new(),
        };
        Ok(RawMarker {
            marker: MinimapMarker {
                position: Some(Coordinate {
                    x: Some(self.x),
                    y: Some(self.y),
                    z: Some(self.z),
                }),
                r#type: Some(self.r#type),
                description: Some(self.description),
                unknown_4: Some(self.unknown_4),
            },
            extra,
        })
    }
}

/// Resolve the client's marker file, if present
/// (`<client>/minimap/minimapmarkers.bin`). It only exists once the player has
/// created markers in-game, so absence is normal.
#[tauri::command]
pub fn minimap_find_markers_file(tibia_path: String) -> Option<String> {
    let p = PathBuf::from(tibia_path).join("minimap").join("minimapmarkers.bin");
    if p.is_file() {
        Some(p.to_string_lossy().to_string())
    } else {
        None
    }
}

/// Load and flatten all markers from a marker file.
#[tauri::command]
pub fn minimap_load_markers(path: String) -> Result<Vec<MinimapMarkerDto>, String> {
    let file = load_marker_file(&path).map_err(|e| format!("Failed to load minimap markers: {}", e))?;
    Ok(file.markers.into_iter().map(MinimapMarkerDto::from_raw).collect())
}

/// Convenience: find the client marker file and load it, returning an empty list
/// when no marker file exists yet.
#[tauri::command]
pub fn minimap_load_markers_auto(tibia_path: String) -> Result<Vec<MinimapMarkerDto>, String> {
    match minimap_find_markers_file(tibia_path) {
        Some(p) => minimap_load_markers(p),
        None => Ok(Vec::new()),
    }
}

// ── Tiles (minimap-<scale>-<x>-<y>-<floor>-<hash>.bmp.lzma) ─────────────────

/// One on-disk minimap tile, located by its scale, sector coordinates and floor.
#[derive(serde::Serialize)]
pub struct MinimapTile {
    /// Always `minimap` here (satellite tiles come from `minimap_load_mapdat`).
    pub kind: TileKind,
    /// First field of the file name (smaller = more detailed: 32 ≈ 1 field per
    /// pixel, 64 ≈ 2 fields per pixel).
    pub scale: u32,
    /// Top-left field / 32 (the file-name units).
    pub x: u32,
    pub y: u32,
    pub floor: u32,
    /// Absolute path to the `.bmp.lzma` tile.
    pub path: String,
}

/// Parse `minimap-<scale>-<x>-<y>-<floor>-<hash>.bmp.lzma` → (scale, x, y, floor).
fn parse_tile_name(name: &str) -> Option<(u32, u32, u32, u32)> {
    let stem = name.strip_prefix("minimap-")?.strip_suffix(".bmp.lzma")?;
    let parts: Vec<&str> = stem.split('-').collect();
    // [scale, x, y, floor, hash]
    if parts.len() < 5 {
        return None;
    }
    let scale = parts[0].parse::<u32>().ok()?;
    let x = parts[1].parse::<u32>().ok()?;
    let y = parts[2].parse::<u32>().ok()?;
    let floor = parts[3].parse::<u32>().ok()?;
    Some((scale, x, y, floor))
}

/// Fallback when the client has no catalog / `map` entry: scan `assets/` for
/// `minimap-*.bmp.lzma` file names.
fn scan_tile_files(tibia_path: &str) -> Result<Vec<MinimapTile>, String> {
    let assets = PathBuf::from(tibia_path).join("assets");
    let entries = std::fs::read_dir(&assets).map_err(|e| format!("Failed to read assets directory: {}", e))?;

    let mut tiles = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("minimap-") || !name.ends_with(".bmp.lzma") {
            continue;
        }
        if let Some((scale, x, y, floor)) = parse_tile_name(name) {
            tiles.push(MinimapTile {
                kind: TileKind::Minimap,
                scale,
                x,
                y,
                floor,
                path: path.to_string_lossy().to_string(),
            });
        }
    }
    Ok(tiles)
}

/// List the client's minimap tiles, sorted by (floor, scale, y, x). The list
/// comes from the active `map.dat` (the only thing the client reads); without
/// a catalog / `map` entry it falls back to scanning `assets/` file names.
/// Tiles whose file is missing are skipped. The frontend groups by floor and
/// scale and stitches one scale at a time into a map. Reads and decodes
/// `map.dat` and stats every tile → runs on the blocking pool.
#[tauri::command]
pub async fn minimap_list_tiles(tibia_path: String) -> Result<Vec<MinimapTile>, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<MinimapTile>, String> {
        let root = PathBuf::from(&tibia_path);
        let mut tiles = match cyclopedia::load_active_map(&root)? {
            Some((map_path, map)) => {
                let assets = map_path.parent().map(PathBuf::from).unwrap_or_else(|| root.join("assets"));
                cyclopedia::map_tiles(&assets, &map, Some(TileKind::Minimap))
                    .into_iter()
                    .filter(|t| t.exists)
                    .map(|t| MinimapTile {
                        kind: t.kind,
                        scale: t.scale,
                        x: t.x / 32,
                        y: t.y / 32,
                        floor: t.z,
                        path: t.path,
                    })
                    .collect()
            }
            None => scan_tile_files(&tibia_path)?,
        };

        tiles.sort_by_key(|t| (t.floor, t.scale, t.y, t.x));
        Ok(tiles)
    })
    .await
    .map_err(|e| format!("Tile list task failed: {}", e))?
}

/// Decompress one tile (`.bmp.lzma`) and return the raw BMP bytes as binary
/// IPC (an `ArrayBuffer` in the frontend, which renders the BMP via a blob
/// URL). CPU heavy (~1 MB BMP per tile) → runs on the blocking pool.
#[tauri::command]
pub async fn minimap_get_tile(path: String) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Response, String> {
        let data = std::fs::read(&path).map_err(|e| format!("Failed to read tile: {}", e))?;
        let bmp = crate::core::lzma::decompress_cip(&data).map_err(|e| format!("Failed to decompress tile: {:#}", e))?;
        if !bmp.starts_with(b"BM") {
            return Err(format!("Failed to decompress tile: not a BMP ({} bytes)", bmp.len()));
        }
        Ok(Response::new(bmp))
    })
    .await
    .map_err(|e| format!("Tile task failed: {}", e))?
}

// ── OTClient minimap (.otmm) ───────────────────────────────────────────────

/// Per-floor summary of an `.otmm`.
#[derive(serde::Serialize)]
pub struct OtmmFloorInfo {
    pub floor: u32,
    pub blocks: usize,
    pub min_x: u32,
    pub min_y: u32,
    pub width: u32,
    pub height: u32,
}

/// A rendered `.otmm` floor (PNG as base64 + placement metadata).
#[derive(serde::Serialize)]
pub struct OtmmRender {
    pub image_base64: String,
    pub width: u32,
    pub height: u32,
    pub min_x: u32,
    pub min_y: u32,
    pub scale: f32,
}

/// List the floors present in an `.otmm` with their block counts and bounds.
#[tauri::command]
pub fn minimap_otmm_info(path: String) -> Result<Vec<OtmmFloorInfo>, String> {
    let data = std::fs::read(&path).map_err(|e| format!("Failed to read .otmm: {}", e))?;
    let index = otmm::parse_index(&data).map_err(|e| format!("Failed to parse .otmm: {}", e))?;

    let mut floors: std::collections::BTreeMap<u8, usize> = std::collections::BTreeMap::new();
    for b in &index {
        *floors.entry(b.z).or_insert(0) += 1;
    }
    let mut out = Vec::new();
    for (floor, blocks) in floors {
        let (min_x, min_y, w, h) = otmm::floor_bounds(&index, floor).unwrap_or((0, 0, 0, 0));
        out.push(OtmmFloorInfo {
            floor: floor as u32,
            blocks,
            min_x,
            min_y,
            width: w,
            height: h,
        });
    }
    Ok(out)
}

/// Render one floor of an `.otmm` to a PNG (downscaled so neither side exceeds
/// `max_dim`). CPU heavy (zlib + raster) → runs on the blocking pool.
#[tauri::command]
pub async fn minimap_render_otmm(path: String, floor: u32, max_dim: u32) -> Result<OtmmRender, String> {
    let max_dim = max_dim.clamp(256, 16384);
    tauri::async_runtime::spawn_blocking(move || -> Result<OtmmRender, String> {
        let data = std::fs::read(&path).map_err(|e| format!("Failed to read .otmm: {}", e))?;
        let index = otmm::parse_index(&data).map_err(|e| format!("Failed to parse .otmm: {}", e))?;
        let floor_u8 = u8::try_from(floor).map_err(|_| "Invalid floor".to_string())?;
        let r = otmm::render_floor(&data, &index, floor_u8, max_dim).map_err(|e| format!("Failed to render floor: {}", e))?;
        Ok(OtmmRender {
            image_base64: base64::engine::general_purpose::STANDARD.encode(&r.png),
            width: r.width,
            height: r.height,
            min_x: r.min_x,
            min_y: r.min_y,
            scale: r.scale,
        })
    })
    .await
    .map_err(|e| format!("Render task failed: {}", e))?
}
