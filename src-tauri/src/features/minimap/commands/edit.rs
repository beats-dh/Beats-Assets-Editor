// Commit the Cyclopedia map editor's pending edits: minimap colour edits and
// region imports (.otmm / PNG) applied to the minimap-32 tiles, the derived
// minimap-64 and satellite pixels patched at the edited fields only, and the
// areas / NPCs lists replaced. Written as a new map.dat (see `map_writer`).

use crate::core::protobuf::map::Map;
use crate::features::minimap::commands::cyclopedia::{AreaDto, AreaKind, NpcDto};
use crate::features::minimap::map_writer::{self, report, BackupKind, Changes, ClientMap, CommitResult, ProgressFn, Replaced, PROGRESS_EVENT};
use crate::features::minimap::parsers::mapdat::{self, MapGrid, Slot, TileKind, TILE_SETS};
use crate::features::minimap::parsers::otmm;
use anyhow::{bail, ensure, Context};
use image::{ImageFormat, RgbaImage};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::Path;
use tauri::ipc::Response;
use tauri::{AppHandle, Emitter};

/// Transparent pixel = no minimap data ("void").
const VOID: [u8; 4] = [0, 0, 0, 0];
/// PNG pixels with less alpha than this import as void.
const PNG_ALPHA_THRESHOLD: u8 = 128;
/// Largest PNG file a region import reads.
const MAX_IMPORT_PNG_BYTES: u64 = 64 * 1024 * 1024;
/// PNG file signature.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
/// Highest floor of an `.otmm` / world position.
const MAX_FLOOR: u32 = 15;

/// One field colour: `argb` = 0xAARRGGBB; alpha 0 = void, any other alpha is
/// written opaque.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
pub struct FieldEdit {
    pub x: u32,
    pub y: u32,
    pub argb: u32,
}

/// Source of a region import.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ImportSource {
    Otmm {
        path: String,
    },
    Png {
        path: String,
    },
}

/// Source rectangle: world fields of an `.otmm` floor `z`, or PNG pixels
/// (1 px = 1 field, `z` unused).
#[derive(Debug, Clone, Copy, serde::Deserialize)]
pub struct SourceRect {
    pub x: u32,
    pub y: u32,
    #[serde(default)]
    pub z: u32,
    pub w: u32,
    pub h: u32,
}

/// Destination top-left field of an import.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
pub struct DestPos {
    pub x: u32,
    pub y: u32,
    pub z: u32,
}

/// One pending edit, applied in list order (later ops win).
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum EditOp {
    /// Set single fields of floor `z` (0-7).
    Fields {
        z: u32,
        edits: Vec<FieldEdit>,
    },
    /// Copy a region (void included) to `dest`.
    Import {
        source: ImportSource,
        src: SourceRect,
        dest: DestPos,
    },
}

/// `minimap_commit_edits` request.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct CommitRequest {
    /// map.dat the edits were made against (refused when the catalog moved on).
    pub base_map_file: String,
    #[serde(default)]
    pub ops: Vec<EditOp>,
    /// Full replacement of `Map.areas` (absent = unchanged).
    #[serde(default)]
    pub areas: Option<Vec<AreaDto>>,
    /// Full replacement of `Map.npcs` (absent = unchanged).
    #[serde(default)]
    pub npcs: Option<Vec<NpcDto>>,
}

fn argb_to_rgba(argb: u32) -> [u8; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    if a == 0 {
        VOID
    } else {
        [r, g, b, 255]
    }
}

type SlotKey = (u32, u32, u32);

fn key(slot: &Slot) -> SlotKey {
    (slot.z, slot.x, slot.y)
}

/// Index of the minimap/satellite entries of a map by (kind, scale, slot origin).
fn tile_index(map: &Map) -> HashMap<(TileKind, u32, SlotKey), usize> {
    let mut index = HashMap::new();
    for (i, file) in map.resource_files.iter().enumerate() {
        let kind = TileKind::of(file);
        let (Some(scale), Some(tl)) = (file.scale_factor.and_then(mapdat::scale_number), file.top_left_coordinate.as_ref()) else {
            continue;
        };
        if kind != TileKind::Subarea {
            index.insert((kind, scale, (tl.z.unwrap_or(0), tl.x.unwrap_or(0), tl.y.unwrap_or(0))), i);
        }
    }
    index
}

/// Decode an existing tile, padded with void to at least the slot's pixel size.
fn load_padded(assets: &Path, name: &str, slot: &Slot, scale: u32) -> anyhow::Result<RgbaImage> {
    let img = map_writer::read_tile(assets, name)?;
    let (pw, ph) = slot.px_size(scale);
    if img.width() >= pw && img.height() >= ph {
        return Ok(img);
    }
    let mut padded = RgbaImage::new(pw.max(img.width()), ph.max(img.height()));
    image::imageops::replace(&mut padded, &img, 0, 0);
    Ok(padded)
}

/// One minimap-32 slot: its pixels (1 per field, `None` = no tile and nothing
/// painted) and which fields were edited.
struct MinimapTile {
    slot: Slot,
    img: Option<RgbaImage>,
    entry: Option<usize>,
    dirty: Vec<bool>,
    /// Edited fields per quarter (the satellite-16 slots inside this slot).
    quarters: [bool; 4],
    max_dirty: (u32, u32),
}

impl MinimapTile {
    fn is_dirty(&self) -> bool {
        self.quarters.iter().any(|&q| q)
    }

    fn color(&self, lx: u32, ly: u32) -> [u8; 4] {
        match &self.img {
            Some(img) if lx < img.width() && ly < img.height() => img.get_pixel(lx, ly).0,
            _ => VOID,
        }
    }
}

/// The minimap-32 layer being edited (tiles loaded on first use).
struct Canvas<'a> {
    assets: &'a Path,
    grid: MapGrid,
    map: &'a Map,
    index: &'a HashMap<(TileKind, u32, SlotKey), usize>,
    tiles: HashMap<SlotKey, MinimapTile>,
}

impl<'a> Canvas<'a> {
    fn tile(&mut self, slot: Slot) -> anyhow::Result<&mut MinimapTile> {
        if !self.tiles.contains_key(&key(&slot)) {
            let entry = self.index.get(&(TileKind::Minimap, 32, key(&slot))).copied();
            let img = match entry {
                Some(i) => {
                    let name = self.map.resource_files[i].file_name.as_deref().unwrap_or_default();
                    Some(load_padded(self.assets, name, &slot, 32)?)
                }
                None => None,
            };
            self.tiles.insert(
                key(&slot),
                MinimapTile {
                    slot,
                    img,
                    entry,
                    dirty: Vec::new(),
                    quarters: [false; 4],
                    max_dirty: (0, 0),
                },
            );
        }
        self.tiles.get_mut(&key(&slot)).context("minimap tile cache")
    }

    fn slot_of(&self, x: u32, y: u32, z: u32) -> anyhow::Result<Slot> {
        self.grid.slot(32, x, y, z).with_context(|| {
            format!("Field {},{},{} is outside the Cyclopedia map grid (x {}..{}, y {}..{}, floors 0-7)", x, y, z, self.grid.origin_x, self.grid.end_x - 1, self.grid.origin_y, self.grid.end_y - 1)
        })
    }

    fn set(&mut self, x: u32, y: u32, z: u32, px: [u8; 4]) -> anyhow::Result<()> {
        let slot = self.slot_of(x, y, z)?;
        let tile = self.tile(slot)?;
        let (lx, ly) = (x - slot.x, y - slot.y);
        let img = tile.img.get_or_insert_with(|| RgbaImage::new(slot.w, slot.h));
        ensure!(lx < img.width() && ly < img.height(), "Field {},{},{} lies outside its tile bitmap", x, y, z);
        img.put_pixel(lx, ly, image::Rgba(px));
        if tile.dirty.is_empty() {
            tile.dirty = vec![false; (slot.w * slot.h) as usize];
        }
        tile.dirty[(ly * slot.w + lx) as usize] = true;
        tile.quarters[usize::from(lx >= 256) + 2 * usize::from(ly >= 256)] = true;
        tile.max_dirty = (tile.max_dirty.0.max(lx + 1), tile.max_dirty.1.max(ly + 1));
        Ok(())
    }

    /// Current minimap colour of a field (void outside the grid / without a tile).
    fn color(&mut self, x: u32, y: u32, z: u32) -> anyhow::Result<[u8; 4]> {
        let Some(slot) = self.grid.slot(32, x, y, z) else {
            return Ok(VOID);
        };
        let tile = self.tile(slot)?;
        Ok(tile.color(x - slot.x, y - slot.y))
    }

    /// Reject a destination rectangle that leaves the grid.
    fn check_rect(&self, x: u32, y: u32, z: u32, w: u32, h: u32) -> anyhow::Result<()> {
        ensure!(w > 0 && h > 0, "Empty import rectangle");
        let (x1, y1) = (x.checked_add(w - 1).context("rectangle overflow")?, y.checked_add(h - 1).context("rectangle overflow")?);
        self.slot_of(x, y, z)?;
        self.slot_of(x1, y1, z)?;
        Ok(())
    }
}

/// Decode a region-import PNG to RGBA8. The commit and the preview
/// (`minimap_read_image`) share it, so the preview shows the pixels the commit
/// writes. Only `.png` files with the PNG signature, at most 64 MB, and no
/// larger than the map grid (a bigger image can never be placed); the size is
/// checked from the header before decoding.
pub fn read_import_png(path: &str) -> anyhow::Result<RgbaImage> {
    let p = Path::new(path);
    ensure!(p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")), "Not a .png file: {}", path);
    let meta = std::fs::metadata(p).with_context(|| format!("Failed to read {}", path))?;
    ensure!(meta.is_file(), "Not a file: {}", path);
    ensure!(meta.len() <= MAX_IMPORT_PNG_BYTES, "{} is {} bytes: larger than the {} MB import limit", path, meta.len(), MAX_IMPORT_PNG_BYTES / (1024 * 1024));
    let bytes = std::fs::read(p).with_context(|| format!("Failed to read {}", path))?;
    ensure!(bytes.starts_with(&PNG_SIGNATURE), "{} is not a PNG file", path);
    let grid = MapGrid::official();
    let (gw, gh) = (grid.end_x - grid.origin_x, grid.end_y - grid.origin_y);
    let (w, h) = image::ImageReader::with_format(Cursor::new(&bytes), ImageFormat::Png).into_dimensions().with_context(|| format!("Failed to read the PNG header of {}", path))?;
    ensure!(w <= gw && h <= gh, "The PNG is {}x{}: larger than the map grid ({}x{})", w, h, gw, gh);
    Ok(image::load_from_memory_with_format(&bytes, ImageFormat::Png).with_context(|| format!("Failed to decode {}", path))?.to_rgba8())
}

fn apply_png(canvas: &mut Canvas, path: &str, src: &SourceRect, dest: &DestPos) -> anyhow::Result<()> {
    canvas.check_rect(dest.x, dest.y, dest.z, src.w, src.h)?;
    let img = read_import_png(path)?;
    let fits = src.x.checked_add(src.w).is_some_and(|r| r <= img.width()) && src.y.checked_add(src.h).is_some_and(|b| b <= img.height());
    ensure!(fits, "The source rectangle {}x{} at {},{} is outside the {}x{} image", src.w, src.h, src.x, src.y, img.width(), img.height());
    for dy in 0..src.h {
        for dx in 0..src.w {
            let p = img.get_pixel(src.x + dx, src.y + dy).0;
            let px = if p[3] < PNG_ALPHA_THRESHOLD {
                VOID
            } else {
                mapdat::quantize_web_safe([p[0], p[1], p[2]])
            };
            canvas.set(dest.x + dx, dest.y + dy, dest.z, px)?;
        }
    }
    Ok(())
}

fn apply_otmm(canvas: &mut Canvas, path: &str, src: &SourceRect, dest: &DestPos) -> anyhow::Result<()> {
    canvas.check_rect(dest.x, dest.y, dest.z, src.w, src.h)?;
    ensure!(src.z <= MAX_FLOOR, "Invalid source floor {}", src.z);
    let (sx1, sy1) = (src.x.checked_add(src.w).context("rectangle overflow")?, src.y.checked_add(src.h).context("rectangle overflow")?);
    let data = std::fs::read(path).with_context(|| format!("Failed to read {}", path))?;
    let blocks = otmm::parse_index_strict(&data)?;
    let side = otmm::BLOCK as u32;
    // Fields without a block are void (unexplored).
    let mut colors = vec![0u8; (src.w as usize) * (src.h as usize)];
    let overlaps = |b: &otmm::OtmmBlock| {
        let (bx, by) = (u32::from(b.x), u32::from(b.y));
        u32::from(b.z) == src.z && bx < sx1 && bx + side > src.x && by < sy1 && by + side > src.y
    };
    otmm::for_each_field(&data, &blocks, overlaps, |x, y, _, color| {
        if (src.x..sx1).contains(&x) && (src.y..sy1).contains(&y) {
            colors[((y - src.y) as usize) * (src.w as usize) + (x - src.x) as usize] = color;
        }
    })?;
    for (i, &color) in colors.iter().enumerate() {
        let (dx, dy) = ((i % src.w as usize) as u32, (i / src.w as usize) as u32);
        canvas.set(dest.x + dx, dest.y + dy, dest.z, otmm::color_rgba(color).unwrap_or(VOID))?;
    }
    Ok(())
}

fn apply_op(canvas: &mut Canvas, op: &EditOp) -> anyhow::Result<()> {
    match op {
        EditOp::Fields {
            z,
            edits,
        } => {
            for e in edits {
                canvas.set(e.x, e.y, *z, argb_to_rgba(e.argb))?;
            }
            Ok(())
        }
        EditOp::Import {
            source,
            src,
            dest,
        } => match source {
            ImportSource::Png {
                path,
            } => apply_png(canvas, path, src, dest),
            ImportSource::Otmm {
                path,
            } => apply_otmm(canvas, path, src, dest),
        },
    }
}

/// A derived tile (minimap-64 or satellite) to rewrite.
struct Derived {
    kind: TileKind,
    scale: u32,
    slot: Slot,
    img: RgbaImage,
    entry: Option<usize>,
    /// Built from the minimap colours of the whole slot (no tile existed).
    created: bool,
}

/// The 2x2 fields averaged into one pixel of a 64 tile, read from a
/// minimap-32 tile (the block never crosses a minimap-32 slot: both grids
/// start at the same origin and 512 is even).
fn box2_from(tile: &MinimapTile, lx: u32, ly: u32) -> [u8; 4] {
    let (bx, by) = (lx & !1, ly & !1);
    mapdat::box2_pixel(&[tile.color(bx, by), tile.color(bx + 1, by), tile.color(bx, by + 1), tile.color(bx + 1, by + 1)])
}

/// Write the pixels of field (lx, ly) of `tile` (world x, y) into a derived tile.
fn patch_field(d: &mut Derived, tile: &MinimapTile, lx: u32, ly: u32) {
    let (x, y) = (tile.slot.x + lx, tile.slot.y + ly);
    let (ox, oy) = (x - d.slot.x, y - d.slot.y);
    match d.scale {
        16 => {
            let c = image::Rgba(tile.color(lx, ly));
            for (px, py) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                if ox * 2 + px < d.img.width() && oy * 2 + py < d.img.height() {
                    d.img.put_pixel(ox * 2 + px, oy * 2 + py, c);
                }
            }
        }
        32 => {
            if ox < d.img.width() && oy < d.img.height() {
                d.img.put_pixel(ox, oy, image::Rgba(tile.color(lx, ly)));
            }
        }
        _ => {
            if ox / 2 < d.img.width() && oy / 2 < d.img.height() {
                d.img.put_pixel(ox / 2, oy / 2, image::Rgba(box2_from(tile, lx, ly)));
            }
        }
    }
}

/// Derived (kind, scale) slots touched by the dirty minimap-32 tiles.
fn derived_slots(canvas: &Canvas) -> Vec<(TileKind, u32, Slot)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tile in canvas.tiles.values().filter(|t| t.is_dirty()) {
        let s = tile.slot;
        let mut push = |kind: TileKind, scale: u32, slot: Option<Slot>| {
            if let Some(slot) = slot {
                if seen.insert((kind, scale, key(&slot))) {
                    out.push((kind, scale, slot));
                }
            }
        };
        for (q, _) in tile.quarters.iter().enumerate().filter(|(_, &d)| d) {
            let (qx, qy) = (s.x + 256 * (q as u32 % 2), s.y + 256 * (q as u32 / 2));
            push(TileKind::Satellite, 16, canvas.grid.slot(16, qx, qy, s.z));
        }
        push(TileKind::Satellite, 32, Some(s));
        push(TileKind::Satellite, 64, canvas.grid.slot(64, s.x, s.y, s.z));
        push(TileKind::Minimap, 64, canvas.grid.slot(64, s.x, s.y, s.z));
    }
    out
}

/// Fields (1 px each) of a whole slot from the current minimap colours.
fn slot_fields(canvas: &mut Canvas, slot: &Slot) -> anyhow::Result<RgbaImage> {
    let mut img = RgbaImage::new(slot.w, slot.h);
    for ly in 0..slot.h {
        for lx in 0..slot.w {
            img.put_pixel(lx, ly, image::Rgba(canvas.color(slot.x + lx, slot.y + ly, slot.z)?));
        }
    }
    Ok(img)
}

fn build_derived(canvas: &mut Canvas) -> anyhow::Result<Vec<Derived>> {
    let mut derived = Vec::new();
    for (kind, scale, slot) in derived_slots(canvas) {
        let entry = canvas.index.get(&(kind, scale, key(&slot))).copied();
        let d = match entry {
            Some(i) => {
                let name = canvas.map.resource_files[i].file_name.as_deref().unwrap_or_default();
                Derived {
                    kind,
                    scale,
                    slot,
                    img: load_padded(canvas.assets, name, &slot, scale)?,
                    entry,
                    created: false,
                }
            }
            None => Derived {
                kind,
                scale,
                slot,
                img: mapdat::render_at_scale(&slot_fields(canvas, &slot)?, scale)?,
                entry: None,
                created: true,
            },
        };
        derived.push(d);
    }
    // Patch the edited fields into the existing tiles.
    let by_slot: HashMap<(TileKind, u32, SlotKey), usize> = derived.iter().enumerate().map(|(i, d)| ((d.kind, d.scale, key(&d.slot)), i)).collect();
    for tile in canvas.tiles.values().filter(|t| t.is_dirty()) {
        let s = tile.slot;
        for ly in 0..s.h {
            for lx in 0..s.w {
                if !tile.dirty[(ly * s.w + lx) as usize] {
                    continue;
                }
                for &(kind, scale) in TILE_SETS.iter().filter(|&&set| set != (TileKind::Minimap, 32)) {
                    let Some(slot) = canvas.grid.slot(scale, s.x + lx, s.y + ly, s.z) else {
                        continue;
                    };
                    if let Some(&i) = by_slot.get(&(kind, scale, key(&slot))) {
                        if !derived[i].created {
                            patch_field(&mut derived[i], tile, lx, ly);
                        }
                    }
                }
            }
        }
    }
    Ok(derived)
}

/// One tile to (re)write.
struct Job<'a> {
    kind: TileKind,
    scale: u32,
    slot: Slot,
    img: &'a RgbaImage,
    entry: Option<usize>,
    /// minimap-32: declared fields grown to cover an edit beyond them.
    fields: Option<(u32, u32)>,
}

fn is_void(img: &RgbaImage) -> bool {
    img.pixels().all(|p| p.0[3] == 0)
}

/// Encode the jobs in parallel and update `map`'s resource list. New tiles
/// (no entry) that are fully void are skipped like the official set omits them.
fn write_jobs(assets: &Path, map: &mut Map, jobs: Vec<Job>, changes: &mut Changes, created: &mut Vec<String>, progress: ProgressFn) -> anyhow::Result<()> {
    let mut jobs: Vec<Job> = jobs.into_iter().filter(|j| j.entry.is_some() || !is_void(j.img)).collect();
    // Deterministic output (new entries, manifest lists) whatever the hash map order.
    jobs.sort_by_key(|j| (TILE_SETS.iter().position(|&(k, s)| k == j.kind && s == j.scale), j.slot.z, j.slot.y, j.slot.x));
    let total = jobs.len();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<anyhow::Result<(String, bool)>> = jobs
        .par_iter()
        .map(|j| {
            let r = map_writer::store_tile(assets, j.kind, j.scale, &j.slot, j.img);
            report(progress, "encode", done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, total);
            r
        })
        .collect();
    // Record every file created before reporting a failure, so the caller
    // can remove all of them.
    created.extend(results.iter().filter_map(|r| r.as_ref().ok()).filter(|(_, was_created)| *was_created).map(|(name, _)| name.clone()));
    let mut new_entries = Vec::new();
    for (job, result) in jobs.iter().zip(results) {
        let (name, _) = result?;
        match job.entry {
            Some(i) => {
                let file = &mut map.resource_files[i];
                let old = file.file_name.clone().unwrap_or_default();
                if let Some((w, h)) = job.fields {
                    file.fields_width = Some(w);
                    file.fields_height = Some(h);
                }
                if old != name {
                    changes.written.push(name.clone());
                    changes.replaced.push(Replaced {
                        old,
                        new: name.clone(),
                    });
                    file.file_name = Some(name);
                }
            }
            None => {
                changes.written.push(name.clone());
                new_entries.push(mapdat::tile_entry(job.kind, job.scale, &job.slot, name));
            }
        }
    }
    map.resource_files.extend(new_entries);
    // Stable: existing entries keep their order, new ones end their group.
    map.resource_files.sort_by_key(mapdat::resource_group);
    Ok(())
}

/// Apply the tile ops and write the touched tiles; returns the files created.
fn commit_tiles(cm: &ClientMap, map: &mut Map, ops: &[EditOp], changes: &mut Changes, created: &mut Vec<String>, progress: ProgressFn) -> anyhow::Result<()> {
    if ops.is_empty() {
        return Ok(());
    }
    let index = tile_index(&cm.map);
    let mut canvas = Canvas {
        assets: &cm.assets,
        grid: MapGrid::official(),
        map: &cm.map,
        index: &index,
        tiles: HashMap::new(),
    };
    for (i, op) in ops.iter().enumerate() {
        apply_op(&mut canvas, op).with_context(|| format!("Edit {} of {}", i + 1, ops.len()))?;
        report(progress, "apply", i + 1, ops.len());
    }
    report(progress, "derive", 0, 1);
    let derived = build_derived(&mut canvas)?;
    report(progress, "derive", 1, 1);

    let mut jobs = Vec::new();
    for tile in canvas.tiles.values().filter(|t| t.is_dirty()) {
        let Some(img) = tile.img.as_ref() else {
            continue;
        };
        // Some official edge tiles declare fewer fields than their bitmap
        // (320 of 352): an edit beyond the declared extent grows it to the
        // bitmap's slot so the client draws the edited fields.
        let fields = tile.entry.and_then(|i| {
            let file = &cm.map.resource_files[i];
            let (fw, fh) = (file.fields_width.unwrap_or(0), file.fields_height.unwrap_or(0));
            let (mw, mh) = tile.max_dirty;
            let grow = |declared: u32, needed: u32, full: u32| {
                if needed > declared {
                    full.max(declared)
                } else {
                    declared
                }
            };
            (mw > fw || mh > fh).then(|| (grow(fw, mw, tile.slot.w.min(img.width())), grow(fh, mh, tile.slot.h.min(img.height()))))
        });
        jobs.push(Job {
            kind: TileKind::Minimap,
            scale: 32,
            slot: tile.slot,
            img,
            entry: tile.entry,
            fields,
        });
    }
    for d in &derived {
        jobs.push(Job {
            kind: d.kind,
            scale: d.scale,
            slot: d.slot,
            img: &d.img,
            entry: d.entry,
            fields: None,
        });
    }
    write_jobs(&cm.assets, map, jobs, changes, created, progress)
}

/// Replace `map.areas`: ids unique and non-zero; references to removed areas
/// are dropped from their parents; the remaining references must exist;
/// subarea masks of areas that are no longer SUBAREA are dropped.
fn replace_areas(map: &mut Map, areas: Vec<AreaDto>, changes: &mut Changes) -> anyhow::Result<()> {
    let old_ids: HashSet<u32> = map.areas.iter().filter_map(|a| a.area_id).collect();
    let mut ids = HashSet::new();
    for a in &areas {
        ensure!(a.area_id != 0, "Area {:?} has id 0", a.name);
        ensure!(ids.insert(a.area_id), "Duplicate area id {}", a.area_id);
        if let Some(label) = &a.label {
            ensure!(label.z <= MAX_FLOOR, "Area {} has an invalid label floor {}", a.area_id, label.z);
        }
    }
    let removed: HashSet<u32> = old_ids.difference(&ids).copied().collect();
    let mut areas = areas;
    for a in &mut areas {
        a.subarea_ids.retain(|id| !removed.contains(id));
        if let Some(missing) = a.subarea_ids.iter().find(|id| !ids.contains(id)) {
            bail!("Area {} references unknown subarea {}", a.area_id, missing);
        }
    }
    let subareas: HashSet<u32> = areas.iter().filter(|a| a.area_type == AreaKind::Subarea).map(|a| a.area_id).collect();
    map.resource_files.retain(|f| {
        if TileKind::of(f) != TileKind::Subarea || f.area_id.is_some_and(|id| subareas.contains(&id)) {
            return true;
        }
        changes.dropped.push(f.file_name.clone().unwrap_or_default());
        false
    });
    map.areas = areas.into_iter().map(AreaDto::into_proto).collect();
    Ok(())
}

/// NPC subarea ids must name an existing area (or be 0 / none).
fn check_npcs(map: &Map) -> anyhow::Result<()> {
    let ids: HashSet<u32> = map.areas.iter().filter_map(|a| a.area_id).collect();
    for npc in &map.npcs {
        let name = npc.name.as_deref().unwrap_or_default();
        if let Some(id) = npc.subarea_id.filter(|&id| id != 0) {
            ensure!(ids.contains(&id), "NPC {:?} references unknown subarea {}", name, id);
        }
        let z = npc.tile_coordinate.as_ref().and_then(|c| c.z).unwrap_or(0);
        ensure!(z <= MAX_FLOOR, "NPC {:?} has an invalid floor {}", name, z);
    }
    Ok(())
}

/// The whole commit (blocking). Public for the command and for probes.
pub fn commit_edits(tibia_path: &str, request: CommitRequest, progress: ProgressFn) -> Result<CommitResult, String> {
    report(progress, "load", 0, 1);
    let cm = map_writer::open_client_map(tibia_path)?;
    if cm.map_file != request.base_map_file {
        return Err(format!("stale: the client's map is now {} but the edits were made against {}. Reload the map and redo the edits.", cm.map_file, request.base_map_file));
    }
    report(progress, "load", 1, 1);

    let mut map = cm.map.clone();
    let mut changes = Changes::default();
    let mut created = Vec::new();
    let staged = (|| -> anyhow::Result<()> {
        commit_tiles(&cm, &mut map, &request.ops, &mut changes, &mut created, progress)?;
        if let Some(areas) = request.areas {
            replace_areas(&mut map, areas, &mut changes)?;
        }
        if let Some(npcs) = request.npcs {
            map.npcs = npcs.into_iter().map(NpcDto::into_proto).collect();
        }
        check_npcs(&map)
    })();
    if let Err(e) = staged {
        map_writer::remove_created(&cm.assets, &created);
        return Err(format!("{:#}", e));
    }

    report(progress, "commit", 0, 1);
    let result = map_writer::commit_map(&cm, &map, BackupKind::Edit, changes);
    match &result {
        Ok(_) => report(progress, "commit", 1, 1),
        Err(_) => map_writer::remove_created(&cm.assets, &created),
    }
    result
}

/// Commit pending Cyclopedia map edits (minimap colours, region imports,
/// areas, NPCs) into the client: new tile files + new map.dat, backup, then
/// the catalog repoint. Refused while the client runs or when `base_map_file`
/// is no longer the active map. Progress: `minimap://commit-progress`.
#[tauri::command]
pub async fn minimap_commit_edits(app: AppHandle, tibia_path: String, request: CommitRequest) -> Result<CommitResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let progress = |p: map_writer::Progress| {
            if let Err(e) = app.emit(PROGRESS_EVENT, p) {
                log::warn!("Failed to emit commit progress: {}", e);
            }
        };
        commit_edits(&tibia_path, request, &progress)
    })
    .await
    .map_err(|e| format!("Commit task failed: {}", e))?
}

/// Pixels of a region-import PNG for its preview, decoded exactly like the
/// commit decodes them (`read_import_png`): an 8-byte header (width, height as
/// u32 little-endian) followed by the RGBA8 rows, top row first.
#[tauri::command]
pub async fn minimap_read_image(path: String) -> Result<Response, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Response, String> {
        let img = read_import_png(&path).map_err(|e| format!("{:#}", e))?;
        let (w, h) = img.dimensions();
        let raw = img.into_raw();
        let mut out = Vec::with_capacity(8 + raw.len());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
        out.extend_from_slice(&raw);
        Ok(Response::new(out))
    })
    .await
    .map_err(|e| format!("Read task failed: {}", e))?
}
