// Replace the whole Cyclopedia map from an OTClient `.otmm`: every minimap /
// satellite tile of the official grid (floors 0-7) is rebuilt from the .otmm
// colours (cropped to the grid, bounds kept), satellite included (flat, from
// the minimap colours). Areas / NPCs / subarea masks are kept or cleared.

use crate::core::protobuf::map::{Map, MapFile};
use crate::features::minimap::map_writer::{self, report, BackupKind, Changes, CommitResult, ProgressFn, Replaced, PROGRESS_EVENT};
use crate::features::minimap::parsers::mapdat::{self, MapGrid, Slot, TileKind, MAX_TILE_FLOOR, TILE_SETS};
use crate::features::minimap::parsers::otmm;
use anyhow::Context;
use image::RgbaImage;
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use tauri::{AppHandle, Emitter};

/// `minimap_replace_from_otmm` request.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ReplaceRequest {
    pub otmm_path: String,
    /// Keep the areas, NPCs and subarea masks (true) or clear them (false).
    pub keep_areas_npcs: bool,
}

/// One floor of the grid at 1 px per field, filled from the .otmm.
fn floor_image(data: &[u8], blocks: &[otmm::OtmmBlock], grid: &MapGrid, z: u32) -> anyhow::Result<RgbaImage> {
    let (w, h) = (grid.end_x - grid.origin_x, grid.end_y - grid.origin_y);
    let side = otmm::BLOCK as u32;
    let on_floor: Vec<&otmm::OtmmBlock> = blocks
        .iter()
        .filter(|b| {
            let (bx, by) = (u32::from(b.x), u32::from(b.y));
            u32::from(b.z) == z && bx < grid.end_x && bx + side > grid.origin_x && by < grid.end_y && by + side > grid.origin_y
        })
        .collect();
    let decoded: Vec<anyhow::Result<Vec<u8>>> = on_floor.par_iter().map(|b| otmm::block_colors(data, b)).collect();
    let mut img = RgbaImage::new(w, h);
    for (block, colors) in on_floor.iter().zip(decoded) {
        let colors = colors?;
        for (i, &color) in colors.iter().enumerate() {
            let x = u32::from(block.x) + (i % otmm::BLOCK) as u32;
            let y = u32::from(block.y) + (i / otmm::BLOCK) as u32;
            if !grid.contains(x, y, z) {
                continue;
            }
            if let Some(rgba) = otmm::color_rgba(color) {
                img.put_pixel(x - grid.origin_x, y - grid.origin_y, image::Rgba(rgba));
            }
        }
    }
    Ok(img)
}

/// A tile written by the replace.
struct NewTile {
    kind: TileKind,
    scale: u32,
    slot: Slot,
    name: String,
    created: bool,
}

/// Encode every non-void tile of floor `z` (all tile sets) in parallel.
fn floor_tiles(assets: &Path, floor: &RgbaImage, grid: &MapGrid, z: u32, done: &AtomicUsize, total: usize, progress: ProgressFn) -> Vec<anyhow::Result<Option<NewTile>>> {
    let jobs: Vec<(TileKind, u32, Slot)> = TILE_SETS.iter().flat_map(|&(kind, scale)| grid.slots(scale, z).into_iter().map(move |slot| (kind, scale, slot))).collect();
    jobs.par_iter()
        .map(|&(kind, scale, slot)| {
            let fields = image::imageops::crop_imm(floor, slot.x - grid.origin_x, slot.y - grid.origin_y, slot.w, slot.h).to_image();
            let result = if fields.pixels().all(|p| p.0[3] == 0) {
                Ok(None)
            } else {
                mapdat::render_at_scale(&fields, scale).and_then(|img| {
                    let (name, created) = map_writer::store_tile(assets, kind, scale, &slot, &img)?;
                    Ok(Some(NewTile {
                        kind,
                        scale,
                        slot,
                        name,
                        created,
                    }))
                })
            };
            report(progress, "encode", done.fetch_add(1, Ordering::Relaxed) + 1, total);
            result
        })
        .collect()
}

fn slot_key(kind: TileKind, scale: u32, slot: &Slot) -> (TileKind, u32, u32, u32, u32) {
    (kind, scale, slot.z, slot.x, slot.y)
}

/// Build the tiles; on failure the files created so far are listed in `created`.
fn build_tiles(assets: &Path, data: &[u8], grid: &MapGrid, created: &mut Vec<String>, progress: ProgressFn) -> anyhow::Result<Vec<NewTile>> {
    let blocks = otmm::parse_index_strict(data)?;
    let per_floor: usize = TILE_SETS.iter().map(|&(_, scale)| grid.slots(scale, 0).len()).sum();
    let total = per_floor * (MAX_TILE_FLOOR as usize + 1);
    let done = AtomicUsize::new(0);
    let mut tiles = Vec::new();
    for z in 0..=MAX_TILE_FLOOR {
        let floor = floor_image(data, &blocks, grid, z).with_context(|| format!("Failed to read floor {} of the .otmm", z))?;
        let results = floor_tiles(assets, &floor, grid, z, &done, total, progress);
        created.extend(results.iter().filter_map(|r| r.as_ref().ok()).flatten().filter(|t| t.created).map(|t| t.name.clone()));
        for result in results {
            tiles.extend(result?);
        }
    }
    Ok(tiles)
}

/// New resource list + the changes against the old one.
fn new_resources(old: &Map, tiles: Vec<NewTile>, keep: bool) -> (Vec<MapFile>, Changes) {
    let mut changes = Changes::default();
    let mut old_tiles: HashMap<(TileKind, u32, u32, u32, u32), String> = HashMap::new();
    let mut files = Vec::new();
    for file in &old.resource_files {
        let name = file.file_name.clone().unwrap_or_default();
        let kind = TileKind::of(file);
        if kind == TileKind::Subarea {
            if keep {
                files.push(file.clone());
            } else {
                changes.dropped.push(name);
            }
            continue;
        }
        let tl = file.top_left_coordinate.unwrap_or_default();
        match file.scale_factor.and_then(mapdat::scale_number) {
            Some(scale) => {
                old_tiles.insert((kind, scale, tl.z.unwrap_or(0), tl.x.unwrap_or(0), tl.y.unwrap_or(0)), name);
            }
            None => changes.dropped.push(name),
        }
    }
    let mut tiles = tiles;
    tiles.sort_by_key(|t| (TILE_SETS.iter().position(|&(k, s)| k == t.kind && s == t.scale), t.slot.z, t.slot.y, t.slot.x));
    for tile in tiles {
        match old_tiles.remove(&slot_key(tile.kind, tile.scale, &tile.slot)) {
            Some(old_name) if old_name == tile.name => {}
            Some(old_name) => {
                changes.written.push(tile.name.clone());
                changes.replaced.push(Replaced {
                    old: old_name,
                    new: tile.name.clone(),
                });
            }
            None => changes.written.push(tile.name.clone()),
        }
        files.push(mapdat::tile_entry(tile.kind, tile.scale, &tile.slot, tile.name));
    }
    let mut leftover: Vec<String> = old_tiles.into_values().collect();
    leftover.sort();
    changes.dropped.extend(leftover);
    (files, changes)
}

/// The whole replace (blocking). Public for the command and for probes.
pub fn replace_from_otmm(tibia_path: &str, request: ReplaceRequest, progress: ProgressFn) -> Result<CommitResult, String> {
    report(progress, "load", 0, 1);
    let cm = map_writer::open_client_map(tibia_path)?;
    let data = std::fs::read(&request.otmm_path).map_err(|e| format!("Failed to read {}: {}", request.otmm_path, e))?;
    report(progress, "load", 1, 1);
    let grid = MapGrid::official();

    let mut created = Vec::new();
    let tiles = match build_tiles(&cm.assets, &data, &grid, &mut created, progress) {
        Ok(tiles) => tiles,
        Err(e) => {
            map_writer::remove_created(&cm.assets, &created);
            return Err(format!("{:#}", e));
        }
    };
    if tiles.is_empty() {
        map_writer::remove_created(&cm.assets, &created);
        return Err("The .otmm has no fields on the Cyclopedia map grid (floors 0-7)".to_string());
    }

    let (resource_files, changes) = new_resources(&cm.map, tiles, request.keep_areas_npcs);
    let mut map = cm.map.clone();
    map.resource_files = resource_files;
    if !request.keep_areas_npcs {
        map.areas.clear();
        map.npcs.clear();
    }

    report(progress, "commit", 0, 1);
    let result = map_writer::commit_map(&cm, &map, BackupKind::Replace, changes);
    match &result {
        Ok(_) => report(progress, "commit", 1, 1),
        Err(_) => map_writer::remove_created(&cm.assets, &created),
    }
    result
}

/// Replace the client's Cyclopedia map (minimap + satellite, floors 0-7) with
/// the contents of an `.otmm`; areas / NPCs / subarea masks are kept or
/// cleared. Backup kind `replace`. Progress: `minimap://commit-progress`.
#[tauri::command]
pub async fn minimap_replace_from_otmm(app: AppHandle, tibia_path: String, request: ReplaceRequest) -> Result<CommitResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let progress = |p: map_writer::Progress| {
            if let Err(e) = app.emit(PROGRESS_EVENT, p) {
                log::warn!("Failed to emit replace progress: {}", e);
            }
        };
        replace_from_otmm(&tibia_path, request, &progress)
    })
    .await
    .map_err(|e| format!("Replace task failed: {}", e))?
}
