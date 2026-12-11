// OTClient minimap format (`.otmm`).
//
// Layout (little-endian):
//   "OTMM" (u32 signature)
//   u16 data_start  (absolute offset where the block list begins; = 22)
//   u16 version
//   u32 flags
//   u16 desc_len + desc bytes
//   blocks from `data_start`:
//     [u16 x][u16 y][u8 z][u16 clen][zlib(clen) -> 64*64 MinimapTile]
//   end marker: [u16 0xFFFF][u16 0xFFFF][u8 0xFF] (an invalid position)
//
// A MinimapTile is 3 bytes: [flags][color][speed]. `color` is an 8-bit palette
// index (6x6x6 colour cube, the same index the Cyclopedia minimap tiles use);
// 0 and 255 mean "nothing" (void). 64x64 tiles per block, one map tile per
// pixel.

use anyhow::{bail, Context, Result};
use flate2::read::ZlibDecoder;
use std::io::Read;

/// Side of a block in fields.
pub const BLOCK: usize = 64;
const TILE_BYTES: usize = 3;
const COLOR_BYTE: usize = 1;
/// Inflated size of one block (64x64 MinimapTiles).
const BLOCK_BYTES: usize = BLOCK * BLOCK * TILE_BYTES;

/// A block's position and where its compressed tile data lives in the file.
pub struct OtmmBlock {
    pub x: u16,
    pub y: u16,
    pub z: u8,
    pub data_offset: usize,
    pub clen: usize,
}

/// Block directory plus whether the explicit end marker was found.
struct OtmmScan {
    blocks: Vec<OtmmBlock>,
    end_marker: bool,
}

/// Walk the block directory without decompressing. Stops at the end marker
/// (`end_marker = true`) or at the first truncated record.
fn scan(data: &[u8]) -> Result<OtmmScan> {
    if data.len() < 6 || &data[0..4] != b"OTMM" {
        bail!("Not an OTMM file (bad signature)");
    }
    let data_start = usize::from(u16::from_le_bytes([data[4], data[5]]));
    let mut p = data_start.max(6);
    let mut blocks = Vec::new();
    let mut end_marker = false;
    while p + 5 <= data.len() {
        let x = u16::from_le_bytes([data[p], data[p + 1]]);
        let y = u16::from_le_bytes([data[p + 2], data[p + 3]]);
        let z = data[p + 4];
        if x == u16::MAX && y == u16::MAX && z == u8::MAX {
            end_marker = true;
            break;
        }
        if p + 7 > data.len() {
            break;
        }
        let clen = usize::from(u16::from_le_bytes([data[p + 5], data[p + 6]]));
        let off = p + 7;
        if off + clen > data.len() {
            break;
        }
        blocks.push(OtmmBlock {
            x,
            y,
            z,
            data_offset: off,
            clen,
        });
        p = off + clen;
    }
    if blocks.is_empty() {
        bail!("OTMM file has no blocks");
    }
    Ok(OtmmScan {
        blocks,
        end_marker,
    })
}

/// Parse the block directory without decompressing (cheap; for floor listing
/// and the preview). Lenient: a file cut short keeps the complete blocks.
pub fn parse_index(data: &[u8]) -> Result<Vec<OtmmBlock>> {
    Ok(scan(data)?.blocks)
}

/// Like [`parse_index`] but requires the end marker, so a truncated file
/// (e.g. one still being written by OTClient) is refused before it is used to
/// write map tiles.
pub fn parse_index_strict(data: &[u8]) -> Result<Vec<OtmmBlock>> {
    let scanned = scan(data)?;
    if !scanned.end_marker {
        bail!("OTMM file is truncated (no end marker after {} blocks)", scanned.blocks.len());
    }
    Ok(scanned.blocks)
}

/// Palette colour of an `.otmm` colour byte as RGBA; `None` for void (0, 255
/// and the unused indices 216..=254, which are not in the 6x6x6 cube).
pub fn color_rgba(c: u8) -> Option<[u8; 4]> {
    if c == 0 || c >= 216 {
        return None;
    }
    let [r, g, b] = color_from_8bit(c);
    Some([r, g, b, 255])
}

/// Colour byte of every field of one block (64x64, row-major, `BLOCK * y + x`).
pub fn block_colors(data: &[u8], block: &OtmmBlock) -> Result<Vec<u8>> {
    let packed = data.get(block.data_offset..block.data_offset + block.clen).context("OTMM block out of range")?;
    let raw = zlib_decompress(packed, BLOCK_BYTES)?;
    if raw.len() < BLOCK_BYTES {
        bail!("OTMM block at {},{},{} inflates to {} bytes (expected {})", block.x, block.y, block.z, raw.len(), BLOCK_BYTES);
    }
    Ok(raw.chunks_exact(TILE_BYTES).map(|t| t[COLOR_BYTE]).collect())
}

/// Call `f(x, y, z, color)` for every field of every block accepted by
/// `keep` (no outlier filter, no downscale). Fields keep their raw colour byte;
/// use [`color_rgba`] to map it.
pub fn for_each_field(data: &[u8], blocks: &[OtmmBlock], keep: impl Fn(&OtmmBlock) -> bool, mut f: impl FnMut(u32, u32, u8, u8)) -> Result<()> {
    for block in blocks.iter().filter(|b| keep(b)) {
        let colors = block_colors(data, block)?;
        for (i, &color) in colors.iter().enumerate() {
            let (tx, ty) = ((i % BLOCK) as u32, (i / BLOCK) as u32);
            f(u32::from(block.x) + tx, u32::from(block.y) + ty, block.z, color);
        }
    }
    Ok(())
}

/// OTClient `Color::from8bit`: a 6x6x6 colour cube; 0 and >=216 are black.
pub fn color_from_8bit(c: u8) -> [u8; 3] {
    if c == 0 || c >= 216 {
        return [0, 0, 0];
    }
    let c = c as u32;
    [((c / 36) % 6 * 51) as u8, ((c / 6) % 6 * 51) as u8, (c % 6 * 51) as u8]
}

/// Inflate at most `limit` bytes: a block only needs its 64x64 tiles, and a
/// crafted stream could otherwise inflate a 64 KB block to ~64 MB per block
/// (blocks are decoded in parallel). Bytes past the limit are ignored.
fn zlib_decompress(data: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut dec = ZlibDecoder::new(data).take(limit as u64);
    let mut out = Vec::with_capacity(limit);
    dec.read_to_end(&mut out).context("OTMM block zlib decompress")?;
    Ok(out)
}

/// Far-apart explored regions (gap > this many tiles) are treated as outliers
/// and excluded from the render bounds — otherwise a couple of stray blocks
/// (e.g. a brief teleport) blow up the bbox and shrink the real map to dots.
const CLUSTER_GAP: u32 = 4096;

/// Main contiguous range of `values`: expand from the median while consecutive
/// (deduped, sorted) values are within `gap`. Drops far-flung outliers.
fn cluster_range(values: &mut Vec<u32>, gap: u32) -> Option<(u32, u32)> {
    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        return None;
    }
    let mid = values.len() / 2;
    let mut lo = mid;
    while lo > 0 && values[lo] - values[lo - 1] <= gap {
        lo -= 1;
    }
    let mut hi = mid;
    while hi + 1 < values.len() && values[hi + 1] - values[hi] <= gap {
        hi += 1;
    }
    Some((values[lo], values[hi]))
}

/// Bounding box (in map tiles) of a floor's MAIN explored cluster:
/// (min_x, min_y, w, h). Outlier regions far from the main cluster are excluded.
pub fn floor_bounds(blocks: &[OtmmBlock], floor: u8) -> Option<(u32, u32, u32, u32)> {
    let mut xs: Vec<u32> = blocks.iter().filter(|b| b.z == floor).map(|b| b.x as u32).collect();
    let mut ys: Vec<u32> = blocks.iter().filter(|b| b.z == floor).map(|b| b.y as u32).collect();
    if xs.is_empty() {
        return None;
    }
    let (x0, x1) = cluster_range(&mut xs, CLUSTER_GAP)?;
    let (y0, y1) = cluster_range(&mut ys, CLUSTER_GAP)?;
    Some((x0, y0, x1 + BLOCK as u32 - x0, y1 + BLOCK as u32 - y0))
}

/// A rendered floor: PNG bytes + placement metadata.
pub struct OtmmFloorRender {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub min_x: u32,
    pub min_y: u32,
    pub scale: f32,
}

/// Render one floor of the minimap into a PNG, downscaling so neither dimension
/// exceeds `max_dim` (the explored area can span the whole world).
pub fn render_floor(data: &[u8], blocks: &[OtmmBlock], floor: u8, max_dim: u32) -> Result<OtmmFloorRender> {
    let (min_x, min_y, w, h) = floor_bounds(blocks, floor).ok_or_else(|| anyhow::anyhow!("No blocks on floor {}", floor))?;

    let scale = (max_dim as f32 / w as f32).min(max_dim as f32 / h as f32).min(1.0);
    let out_w = ((w as f32 * scale).round() as u32).max(1);
    let out_h = ((h as f32 * scale).round() as u32).max(1);

    let mut img = image::RgbaImage::new(out_w, out_h);
    for b in blocks.iter().filter(|b| b.z == floor) {
        // Skip outlier blocks outside the main cluster bbox (keeps subtraction
        // below non-negative and avoids drawing stray dots far from the map).
        let (bx, by) = (b.x as u32, b.y as u32);
        if bx < min_x || by < min_y || bx >= min_x + w || by >= min_y + h {
            continue;
        }
        let Ok(colors) = block_colors(data, b) else {
            continue;
        };
        for ty in 0..BLOCK {
            for tx in 0..BLOCK {
                let Some(rgba) = color_rgba(colors[ty * BLOCK + tx]) else {
                    continue; // void: drawn transparent
                };
                let px = (b.x as u32 - min_x + tx as u32) as f32 * scale;
                let py = (b.y as u32 - min_y + ty as u32) as f32 * scale;
                let (dx, dy) = (px as u32, py as u32);
                if dx < out_w && dy < out_h {
                    img.put_pixel(dx, dy, image::Rgba(rgba));
                }
            }
        }
    }

    let mut png = Vec::new();
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).context("Encode OTMM floor PNG")?;

    Ok(OtmmFloorRender {
        png,
        width: out_w,
        height: out_h,
        min_x,
        min_y,
        scale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_otmm_when_env_set() {
        let Ok(path) = std::env::var("CANARY_OTMM") else {
            return;
        };
        let data = std::fs::read(&path).expect("read otmm");
        let index = parse_index(&data).expect("parse index");
        let floors: std::collections::BTreeSet<u8> = index.iter().map(|b| b.z).collect();
        println!("otmm blocks={} floors={:?}", index.len(), floors);
        assert!(!floors.is_empty());
        // Render a floor and confirm we produced a valid, non-trivial PNG.
        let floor = *floors.iter().next().unwrap();
        let r = render_floor(&data, &index, floor, 2048).expect("render");
        println!("floor {} -> {}x{} scale {} png {} bytes", floor, r.width, r.height, r.scale, r.png.len());
        assert!(r.png.len() > 8 && &r.png[1..4] == b"PNG");
    }
}
