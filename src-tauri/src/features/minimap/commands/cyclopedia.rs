// Cyclopedia map commands: read the client's `map.dat` (tiles, subareas,
// areas, NPCs) and the player's explored minimap PNGs.

use crate::core::protobuf::map::{Area, AreaType, Map, Npc};
use crate::core::protobuf::shared::Coordinate;
use crate::features::minimap::client_guard::ensure_client_folder;
use crate::features::minimap::parsers::mapdat::{self, TileKind};
use std::path::{Path, PathBuf};
use tauri::ipc::Response;

/// World position (fields).
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct Pos {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

impl From<Pos> for Coordinate {
    fn from(p: Pos) -> Self {
        Coordinate {
            x: Some(p.x),
            y: Some(p.y),
            z: Some(p.z),
        }
    }
}

impl From<&Coordinate> for Pos {
    fn from(c: &Coordinate) -> Self {
        Pos {
            x: c.x.unwrap_or(0),
            y: c.y.unwrap_or(0),
            z: c.z.unwrap_or(0),
        }
    }
}

/// One minimap / satellite tile referenced by `map.dat`.
#[derive(serde::Serialize)]
pub struct MapTileDto {
    pub kind: TileKind,
    /// File-name scale (16, 32, 64): 32 / scale pixels per field.
    pub scale: u32,
    /// World top-left field.
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub fields_w: u32,
    pub fields_h: u32,
    pub file_name: String,
    /// Absolute path of the `.bmp.lzma`.
    pub path: String,
    /// Whether the file is present on disk (a missing tile renders empty in the client).
    pub exists: bool,
}

/// One subarea mask (`subarea-<area_id>-<sha>.bmp.lzma`, 1 px per field).
#[derive(serde::Serialize)]
pub struct SubareaDto {
    pub area_id: u32,
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub fields_w: u32,
    pub fields_h: u32,
    pub file_name: String,
    pub path: String,
    pub exists: bool,
}

/// `Area.area_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AreaKind {
    None,
    Area,
    Subarea,
}

/// Every field of a `map.dat` `Area` (also the input of an areas edit).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AreaDto {
    pub area_id: u32,
    pub name: String,
    pub area_type: AreaKind,
    pub subarea_ids: Vec<u32>,
    pub label: Option<Pos>,
    /// `None` when the field is absent (only 8 areas set it, all to `true`).
    pub reject_donations: Option<bool>,
    pub alias: Option<String>,
}

/// One `map.dat` NPC (also the input of an NPC edit, where the list order
/// is the new order and `index` is ignored).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NpcDto {
    /// Position in `Map.npcs` (stable id for later edits).
    #[serde(default)]
    pub index: usize,
    pub name: String,
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub subarea_id: Option<u32>,
}

impl From<AreaType> for AreaKind {
    fn from(t: AreaType) -> Self {
        match t {
            AreaType::None => AreaKind::None,
            AreaType::Area => AreaKind::Area,
            AreaType::Subarea => AreaKind::Subarea,
        }
    }
}

impl From<AreaKind> for AreaType {
    fn from(k: AreaKind) -> Self {
        match k {
            AreaKind::None => AreaType::None,
            AreaKind::Area => AreaType::Area,
            AreaKind::Subarea => AreaType::Subarea,
        }
    }
}

impl AreaDto {
    pub fn from_proto(a: &Area) -> Self {
        AreaDto {
            area_id: a.area_id.unwrap_or(0),
            name: a.name.clone().unwrap_or_default(),
            area_type: a.area_type().into(),
            subarea_ids: a.subarea_ids.clone(),
            label: a.label_coordinate.as_ref().map(Pos::from),
            reject_donations: a.reject_donations,
            alias: a.alias.clone(),
        }
    }

    /// Back to the wire model with id, name and type always present (like
    /// every official entry): an unchanged load → save is byte-identical.
    pub fn into_proto(self) -> Area {
        Area {
            area_id: Some(self.area_id),
            name: Some(self.name),
            area_type: Some(AreaType::from(self.area_type) as i32),
            subarea_ids: self.subarea_ids,
            label_coordinate: self.label.map(Coordinate::from),
            reject_donations: self.reject_donations,
            alias: self.alias,
        }
    }
}

impl NpcDto {
    pub fn from_proto(index: usize, n: &Npc) -> Self {
        let p = n.tile_coordinate.as_ref().map(Pos::from).unwrap_or(Pos {
            x: 0,
            y: 0,
            z: 0,
        });
        NpcDto {
            index,
            name: n.name.clone().unwrap_or_default(),
            x: p.x,
            y: p.y,
            z: p.z,
            subarea_id: n.subarea_id,
        }
    }

    pub fn into_proto(self) -> Npc {
        Npc {
            name: Some(self.name),
            tile_coordinate: Some(Coordinate::from(Pos {
                x: self.x,
                y: self.y,
                z: self.z,
            })),
            subarea_id: self.subarea_id,
        }
    }
}

/// `Map.top_left_tile_coordinate` .. `bottom_right_tile_coordinate`.
#[derive(serde::Serialize)]
pub struct MapBounds {
    pub top_left: Option<Pos>,
    pub bottom_right: Option<Pos>,
}

/// Summary of the active `map.dat`.
#[derive(serde::Serialize)]
pub struct MapDatSummary {
    pub map_file: String,
    pub map_path: String,
    pub bounds: MapBounds,
    pub grid: mapdat::MapGrid,
    pub tiles: Vec<MapTileDto>,
    pub subareas: Vec<SubareaDto>,
    pub areas: Vec<AreaDto>,
    pub npcs: Vec<NpcDto>,
}

/// `assets/<name>`, with the client's fallback to `<name>.lzma` when only that exists.
pub(crate) fn resolve_asset(assets: &Path, name: &str) -> PathBuf {
    let path = assets.join(name);
    if !path.exists() {
        let lzma = assets.join(format!("{}.lzma", name));
        if lzma.exists() {
            return lzma;
        }
    }
    path
}

/// Locate and decode the active `map.dat`. `Ok(None)` when the client has no
/// catalog or no `map` entry.
pub(crate) fn load_active_map(tibia_path: &Path) -> Result<Option<(PathBuf, Map)>, String> {
    let Some(path) = mapdat::find_map_dat(tibia_path).map_err(|e| format!("Failed to read the catalog: {:#}", e))? else {
        return Ok(None);
    };
    let map = mapdat::load_map_dat(&path).map_err(|e| format!("Failed to load map.dat: {:#}", e))?;
    Ok(Some((path, map)))
}

/// Minimap / satellite tiles of a map (subareas excluded), sorted by (z, kind,
/// scale, y, x). `only` keeps one kind; it is applied before any path is
/// resolved so the filesystem is only touched for the tiles returned.
pub(crate) fn map_tiles(assets: &Path, map: &Map, only: Option<TileKind>) -> Vec<MapTileDto> {
    let mut tiles = Vec::new();
    for file in &map.resource_files {
        let kind = TileKind::of(file);
        if kind == TileKind::Subarea || only.is_some_and(|k| k != kind) {
            continue;
        }
        let Some(scale) = file.scale_factor.and_then(mapdat::scale_number) else {
            log::warn!("map.dat tile {:?} has no valid scale_factor", file.file_name);
            continue;
        };
        let tl = file.top_left_coordinate.as_ref().map(Pos::from).unwrap_or(Pos {
            x: 0,
            y: 0,
            z: 0,
        });
        let file_name = file.file_name.clone().unwrap_or_default();
        let path = resolve_asset(assets, &file_name);
        tiles.push(MapTileDto {
            kind,
            scale,
            x: tl.x,
            y: tl.y,
            z: tl.z,
            fields_w: file.fields_width.unwrap_or(0),
            fields_h: file.fields_height.unwrap_or(0),
            exists: path.is_file(),
            path: path.to_string_lossy().to_string(),
            file_name,
        });
    }
    tiles.sort_by_key(|t| (t.z, t.kind == TileKind::Satellite, t.scale, t.y, t.x));
    tiles
}

fn summarize(map_path: &Path, map: &Map) -> MapDatSummary {
    let assets = map_path.parent().map(Path::to_path_buf).unwrap_or_default();
    let tiles = map_tiles(&assets, map, None);

    let subareas = map
        .resource_files
        .iter()
        .filter(|f| TileKind::of(f) == TileKind::Subarea)
        .map(|file| {
            let tl = file.top_left_coordinate.as_ref().map(Pos::from).unwrap_or(Pos {
                x: 0,
                y: 0,
                z: 0,
            });
            let file_name = file.file_name.clone().unwrap_or_default();
            let path = resolve_asset(&assets, &file_name);
            SubareaDto {
                area_id: file.area_id.unwrap_or(0),
                x: tl.x,
                y: tl.y,
                z: tl.z,
                fields_w: file.fields_width.unwrap_or(0),
                fields_h: file.fields_height.unwrap_or(0),
                exists: path.is_file(),
                path: path.to_string_lossy().to_string(),
                file_name,
            }
        })
        .collect();

    let areas = map.areas.iter().map(AreaDto::from_proto).collect();
    let npcs = map.npcs.iter().enumerate().map(|(index, n)| NpcDto::from_proto(index, n)).collect();

    MapDatSummary {
        map_file: map_path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        map_path: map_path.to_string_lossy().to_string(),
        bounds: MapBounds {
            top_left: map.top_left_tile_coordinate.as_ref().map(Pos::from),
            bottom_right: map.bottom_right_tile_coordinate.as_ref().map(Pos::from),
        },
        grid: mapdat::MapGrid::official(),
        tiles,
        subareas,
        areas,
        npcs,
    }
}

/// Load the client's active `map.dat` (via `catalog-content.json`) and
/// summarise it: bounds, minimap/satellite tiles, subarea masks, areas, NPCs.
#[tauri::command]
pub async fn minimap_load_mapdat(tibia_path: String) -> Result<MapDatSummary, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<MapDatSummary, String> {
        let root = PathBuf::from(&tibia_path);
        let (path, map) = load_active_map(&root)?.ok_or_else(|| "The client's catalog-content.json has no 'map' entry".to_string())?;
        Ok(summarize(&path, &map))
    })
    .await
    .map_err(|e| format!("map.dat task failed: {}", e))?
}

// ── Explored minimap (player's `minimap/Minimap_Color_<x>_<y>_<z>.png`) ─────

/// One explored-minimap chunk (256x256 fields, 8-bit palette PNG).
#[derive(serde::Serialize)]
pub struct ExploredChunk {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub path: String,
}

/// Parse `Minimap_Color_<x>_<y>_<z>.png` → (x, y, z).
fn parse_explored_name(name: &str) -> Option<(u32, u32, u32)> {
    let stem = name.strip_prefix("Minimap_Color_")?.strip_suffix(".png")?;
    let mut parts = stem.split('_');
    let x = parts.next()?.parse().ok()?;
    let y = parts.next()?.parse().ok()?;
    let z = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((x, y, z))
}

/// List the player's explored minimap chunks, sorted by (z, y, x). Empty when
/// the client has no `minimap/` folder yet. Directory scan (~1400 entries) →
/// runs on the blocking pool.
#[tauri::command]
pub async fn minimap_list_explored(tibia_path: String) -> Result<Vec<ExploredChunk>, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<ExploredChunk>, String> {
        let dir = PathBuf::from(tibia_path).join("minimap");
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("Failed to read {}: {}", dir.display(), e)),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some((x, y, z)) = path.file_name().and_then(|n| n.to_str()).and_then(parse_explored_name) else {
                continue;
            };
            out.push(ExploredChunk {
                x,
                y,
                z,
                path: path.to_string_lossy().to_string(),
            });
        }
        out.sort_by_key(|c| (c.z, c.y, c.x));
        Ok(out)
    })
    .await
    .map_err(|e| format!("Explored list task failed: {}", e))?
}

/// Raw bytes of a file inside the client folder `tibia_path` (explored PNGs
/// etc.), returned as binary IPC. Same root as `minimap_list_explored`; paths
/// outside it (after resolving `..`, links and junctions) are refused.
#[tauri::command]
pub async fn minimap_read_file(tibia_path: String, path: String) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Response, String> {
        let base = ensure_client_folder(&tibia_path)?;
        let root = std::fs::canonicalize(&base).map_err(|e| format!("Invalid client folder {}: {}", base.display(), e))?;
        let file = std::fs::canonicalize(&path).map_err(|e| format!("File not found {}: {}", path, e))?;
        if !file.starts_with(&root) || !file.is_file() {
            return Err(format!("Refusing to read a file outside the client folder: {}", path));
        }
        let bytes = std::fs::read(&file).map_err(|e| format!("Failed to read {}: {}", path, e))?;
        Ok(Response::new(bytes))
    })
    .await
    .map_err(|e| format!("Read task failed: {}", e))?
}
