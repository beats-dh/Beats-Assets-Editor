// Cyclopedia map model: `assets/map-<sha256>.dat` (raw protobuf
// `tibia.protobuf.map.Map`, no compression, no unknown fields: a prost
// decode → encode round trip is byte-identical), the tile naming scheme and
// the pixel helpers used to (re)build tiles.
//
// Tiles: `<minimap|satellite>-<scale>-<x/32:04>-<y/32:04>-<z:02>-<sha256(BMP)>.bmp.lzma`
// with scale = 1 / scale_factor (16, 32, 64; px per field = 32 / scale) and
// `subarea-<area_id:04>-<sha256(BMP)>.bmp.lzma` (1 px per field, z = 7).

use crate::core::protobuf::map::{Map, MapFile, MapFileType};
use crate::core::protobuf::shared::Coordinate;
use anyhow::{bail, ensure, Context, Result};
use image::RgbaImage;
use prost::Message;
use std::path::{Path, PathBuf};

/// Side of a full tile BMP in pixels.
pub const TILE_PX: u32 = 512;
/// Grid origin of the official minimap/satellite tiles (all scales share it).
pub const OFFICIAL_GRID_ORIGIN_X: u32 = 31872;
pub const OFFICIAL_GRID_ORIGIN_Y: u32 = 30976;
/// Size in fields of the official minimap/satellite grid (x 31872..34271,
/// y 30976..33023).
pub const OFFICIAL_GRID_FIELDS_W: u32 = 2400;
pub const OFFICIAL_GRID_FIELDS_H: u32 = 2048;
/// Highest floor that carries minimap/satellite tiles (floors 0..=7).
pub const MAX_TILE_FLOOR: u32 = 7;
/// Tile sets of every floor, in the order the official `map.dat` lists them
/// (after the subarea masks).
pub const TILE_SETS: [(TileKind, u32); 5] = [(TileKind::Satellite, 16), (TileKind::Satellite, 32), (TileKind::Satellite, 64), (TileKind::Minimap, 32), (TileKind::Minimap, 64)];

/// Kind of a `MapFile` resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TileKind {
    Minimap,
    Satellite,
    Subarea,
}

impl TileKind {
    pub fn prefix(self) -> &'static str {
        match self {
            TileKind::Minimap => "minimap",
            TileKind::Satellite => "satellite",
            TileKind::Subarea => "subarea",
        }
    }

    pub fn of(file: &MapFile) -> TileKind {
        match file.file_type() {
            MapFileType::Minimap => TileKind::Minimap,
            MapFileType::Satellite => TileKind::Satellite,
            MapFileType::Subarea => TileKind::Subarea,
        }
    }
}

// ── map.dat I/O ─────────────────────────────────────────────────────────────

/// Resolve the active `map.dat` through `assets/catalog-content.json` (the
/// entry of type `map`). Returns `Ok(None)` when there is no catalog or no
/// `map` entry; errors when the catalog is unreadable.
pub fn find_map_dat(tibia_path: &Path) -> Result<Option<PathBuf>> {
    let assets = tibia_path.join("assets");
    let catalog = assets.join("catalog-content.json");
    if !catalog.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&catalog).with_context(|| format!("Failed to read {}", catalog.display()))?;
    let file = catalog_map_file(&text).with_context(|| format!("Invalid {}", catalog.display()))?;
    Ok(file.map(|f| assets.join(f)))
}

/// File name of the first `map` entry of a `catalog-content.json` text
/// (`None` when there is none). Errors on invalid JSON or an unsafe name.
pub fn catalog_map_file(catalog: &str) -> Result<Option<String>> {
    let entries: serde_json::Value = serde_json::from_str(catalog).context("catalog is not valid JSON")?;
    let Some(list) = entries.as_array() else {
        bail!("catalog is not a JSON array");
    };
    for entry in list {
        if entry.get("type").and_then(|t| t.as_str()) != Some("map") {
            continue;
        }
        let file = entry.get("file").and_then(|f| f.as_str()).context("catalog 'map' entry has no 'file'")?;
        ensure!(is_plain_file_name(file), "Invalid map file name in catalog: {:?}", file);
        return Ok(Some(file.to_string()));
    }
    Ok(None)
}

/// A bare file name the client can join to `assets/` (no separators, not `.`/`..`).
pub fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', ':']) && name != "." && name != ".."
}

/// Decode a `map.dat` (raw protobuf).
pub fn load_map_dat(path: &Path) -> Result<Map> {
    let data = std::fs::read(path).with_context(|| format!("Failed to read {}", path.display()))?;
    Map::decode(&data[..]).with_context(|| format!("Failed to decode map.dat {}", path.display()))
}

/// Encode a `Map` back to the on-disk form.
pub fn encode_map_dat(map: &Map) -> Vec<u8> {
    map.encode_to_vec()
}

// ── Grid & names ────────────────────────────────────────────────────────────

/// File-name scale number of a resource (`1 / scale_factor`, e.g. 0.03125 → 32).
pub fn scale_number(scale_factor: f64) -> Option<u32> {
    if !(scale_factor.is_finite() && scale_factor > 0.0) {
        return None;
    }
    let n = (1.0 / scale_factor).round();
    if n < 1.0 || n > f64::from(u16::MAX) || ((1.0 / n) - scale_factor).abs() > 1e-9 {
        return None;
    }
    Some(n as u32)
}

/// `scale_factor` for a file-name scale number.
pub fn scale_factor(scale: u32) -> f64 {
    1.0 / f64::from(scale)
}

/// Fields covered by one full tile side at a scale (16 → 256, 32 → 512, 64 → 1024).
pub fn fields_per_tile(scale: u32) -> u32 {
    TILE_PX * scale / 32
}

/// A tile slot of the grid: world rectangle of one tile file (fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub w: u32,
    pub h: u32,
}

impl Slot {
    /// BMP size of the slot at a scale (`ceil(fields * 32 / scale)` per side).
    pub fn px_size(&self, scale: u32) -> (u32, u32) {
        ((self.w * 32).div_ceil(scale), (self.h * 32).div_ceil(scale))
    }
}

/// The minimap/satellite tile grid with its extent: tiles exist only for
/// fields in `[origin, end)` on floors 0..=7; edge slots are narrower. Tile
/// top-left = origin + k * fields_per_tile(scale) at every scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MapGrid {
    pub origin_x: u32,
    pub origin_y: u32,
    pub end_x: u32,
    pub end_y: u32,
}

impl MapGrid {
    /// The official grid (x 31872..34271, y 30976..33023). Reads and writes
    /// always use it, whatever tiles the current map lists: deriving it from
    /// the tiles would let a sparse map (e.g. after a replace that omitted the
    /// all-void slots) shrink or shift it for every later write.
    pub const fn official() -> MapGrid {
        MapGrid {
            origin_x: OFFICIAL_GRID_ORIGIN_X,
            origin_y: OFFICIAL_GRID_ORIGIN_Y,
            end_x: OFFICIAL_GRID_ORIGIN_X + OFFICIAL_GRID_FIELDS_W,
            end_y: OFFICIAL_GRID_ORIGIN_Y + OFFICIAL_GRID_FIELDS_H,
        }
    }

    /// Whether the field lies on the grid (floors 0..=7 only).
    pub fn contains(&self, x: u32, y: u32, z: u32) -> bool {
        z <= MAX_TILE_FLOOR && (self.origin_x..self.end_x).contains(&x) && (self.origin_y..self.end_y).contains(&y)
    }

    /// Slot of `scale` containing field (x, y, z); `None` outside the grid.
    pub fn slot(&self, scale: u32, x: u32, y: u32, z: u32) -> Option<Slot> {
        if !self.contains(x, y, z) {
            return None;
        }
        let step = fields_per_tile(scale);
        let sx = self.origin_x + (x - self.origin_x) / step * step;
        let sy = self.origin_y + (y - self.origin_y) / step * step;
        Some(Slot {
            x: sx,
            y: sy,
            z,
            w: step.min(self.end_x - sx),
            h: step.min(self.end_y - sy),
        })
    }

    /// Every slot of `scale` on floor `z`, row by row.
    pub fn slots(&self, scale: u32, z: u32) -> Vec<Slot> {
        let step = fields_per_tile(scale);
        let mut out = Vec::new();
        let mut y = self.origin_y;
        while y < self.end_y {
            let mut x = self.origin_x;
            while x < self.end_x {
                out.extend(self.slot(scale, x, y, z));
                x += step;
            }
            y += step;
        }
        out
    }
}

/// A `map.dat` resource entry for a minimap/satellite tile filling `slot`,
/// with the fields the official tile entries carry (no `area_id`).
pub fn tile_entry(kind: TileKind, scale: u32, slot: &Slot, file_name: String) -> MapFile {
    let file_type = match kind {
        TileKind::Minimap => MapFileType::Minimap,
        TileKind::Satellite => MapFileType::Satellite,
        TileKind::Subarea => MapFileType::Subarea,
    };
    MapFile {
        file_type: Some(file_type as i32),
        top_left_coordinate: Some(Coordinate {
            x: Some(slot.x),
            y: Some(slot.y),
            z: Some(slot.z),
        }),
        file_name: Some(file_name),
        fields_width: Some(slot.w),
        fields_height: Some(slot.h),
        area_id: None,
        scale_factor: Some(scale_factor(scale)),
    }
}

/// Position of a resource in the official `map.dat` order: subarea masks,
/// then [`TILE_SETS`] in order (unknown scales last).
pub fn resource_group(file: &MapFile) -> usize {
    let kind = TileKind::of(file);
    if kind == TileKind::Subarea {
        return 0;
    }
    let scale = file.scale_factor.and_then(scale_number);
    TILE_SETS.iter().position(|&(k, s)| k == kind && Some(s) == scale).map_or(TILE_SETS.len() + 1, |i| i + 1)
}

/// `minimap-32-0996-0968-07-<sha>.bmp.lzma` / `satellite-16-...`.
pub fn tile_file_name(kind: TileKind, scale: u32, x: u32, y: u32, z: u32, sha256: &str) -> String {
    format!("{}-{}-{:04}-{:04}-{:02}-{}.bmp.lzma", kind.prefix(), scale, x / 32, y / 32, z, sha256)
}

// ── Pixels ──────────────────────────────────────────────────────────────────

/// One output pixel of [`downscale_box2`] from its source pixels: RGB =
/// ceil(mean over the sources with alpha > 0) (0 when none) and A = floor(sum
/// of the alphas / 4); pass a transparent pixel for a missing source.
pub fn box2_pixel(samples: &[[u8; 4]; 4]) -> [u8; 4] {
    let (mut sum, mut opaque, mut alpha) = ([0u32; 3], 0u32, 0u32);
    for p in samples {
        alpha += u32::from(p[3]);
        if p[3] > 0 {
            opaque += 1;
            for c in 0..3 {
                sum[c] += u32::from(p[c]);
            }
        }
    }
    let mut px = [0u8; 4];
    if opaque > 0 {
        for c in 0..3 {
            // Mean of u8 values: always <= 255.
            px[c] = sum[c].div_ceil(opaque) as u8;
        }
    }
    px[3] = (alpha / 4) as u8;
    px
}

/// 2x2 box downscale with alpha (per pixel: [`box2_pixel`]). Source pixels
/// beyond an odd edge count as transparent. This approximates the official
/// resampler (minimap-64 from minimap-32): alpha is exact and RGB identical on
/// 99.6% of pixels, off by up to ~10 elsewhere.
pub fn downscale_box2(src: &RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    RgbaImage::from_fn(w.div_ceil(2), h.div_ceil(2), |ox, oy| {
        let mut samples = [[0u8; 4]; 4];
        for (sample, (dx, dy)) in samples.iter_mut().zip([(0, 0), (1, 0), (0, 1), (1, 1)]) {
            let (sx, sy) = (ox * 2 + dx, oy * 2 + dy);
            if sx < w && sy < h {
                *sample = src.get_pixel(sx, sy).0;
            }
        }
        image::Rgba(box2_pixel(&samples))
    })
}

/// Nearest colour of the 6x6x6 web-safe cube the minimap tiles use (each
/// channel rounded to the nearest multiple of 51), opaque.
pub fn quantize_web_safe(rgb: [u8; 3]) -> [u8; 4] {
    // (c + 25) / 51 <= 5, so the product fits in a u8.
    let q = |c: u8| ((u16::from(c) + 25) / 51 * 51) as u8;
    [q(rgb[0]), q(rgb[1]), q(rgb[2]), 255]
}

/// Nearest-neighbour 2x upscale.
pub fn upscale_nearest2(src: &RgbaImage) -> RgbaImage {
    let (w, h) = src.dimensions();
    RgbaImage::from_fn(w * 2, h * 2, |x, y| *src.get_pixel(x / 2, y / 2))
}

/// Render a region given at 1 px per field (minimap colours) at a file scale:
/// 16 = nearest 2x upscale, 32 = 1:1, 64 = 2x2 box downscale. Builds the
/// minimap-64 tiles and the satellite tiles generated from the minimap
/// colours (flat by design: no sprite render).
pub fn render_at_scale(fields_1px: &RgbaImage, scale: u32) -> Result<RgbaImage> {
    Ok(match scale {
        16 => upscale_nearest2(fields_1px),
        32 => fields_1px.clone(),
        64 => downscale_box2(fields_1px),
        other => bail!("Unsupported tile scale {}", other),
    })
}
