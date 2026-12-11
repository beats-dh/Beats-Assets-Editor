// BMP codec for the Cyclopedia map tiles (`minimap-*`, `satellite-*`,
// `subarea-*` `.bmp.lzma`). The official tiles are BITMAPV4HEADER, 32 bpp,
// BI_BITFIELDS (A ff000000 R 00ff0000 G 0000ff00 B 000000ff), bottom-up rows,
// no row padding. `encode_bmp` reproduces that layout byte for byte (including
// the odd CSType = 1 and the 2925 px/m resolution of the originals);
// `decode_bmp` also accepts BI_RGB 24/32 bpp and top-down files.

use anyhow::{bail, ensure, Context, Result};
use image::RgbaImage;
use sha2::{Digest, Sha256};

/// BITMAPFILEHEADER (14) + BITMAPV4HEADER (108).
pub const BMP_HEADER_LEN: usize = 122;
const FILE_HEADER_LEN: usize = 14;
const V4_HEADER_LEN: u32 = 108;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const BI_ALPHABITFIELDS: u32 = 6;
/// Pixels per metre stored by the official tiles (≈ 74 DPI).
const OFFICIAL_PPM: i32 = 2925;
const MASK_R: u32 = 0x00FF_0000;
const MASK_G: u32 = 0x0000_FF00;
const MASK_B: u32 = 0x0000_00FF;
const MASK_A: u32 = 0xFF00_0000;

fn u16_at(b: &[u8], off: usize) -> Result<u16> {
    let s = b.get(off..off + 2).context("Truncated BMP header")?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], off: usize) -> Result<u32> {
    let s = b.get(off..off + 4).context("Truncated BMP header")?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn i32_at(b: &[u8], off: usize) -> Result<i32> {
    Ok(u32_at(b, off)? as i32)
}

/// One channel described by a BITFIELDS mask.
#[derive(Clone, Copy)]
struct Channel {
    mask: u32,
    shift: u32,
    max: u32,
}

impl Channel {
    fn new(mask: u32) -> Self {
        if mask == 0 {
            return Self {
                mask: 0,
                shift: 0,
                max: 0,
            };
        }
        let shift = mask.trailing_zeros();
        Self {
            mask,
            shift,
            max: mask >> shift,
        }
    }

    /// Extract and scale the channel to 8 bits; `default` when the mask is absent.
    #[inline]
    fn get(&self, px: u32, default: u8) -> u8 {
        if self.mask == 0 {
            return default;
        }
        let v = (px & self.mask) >> self.shift;
        if self.max == 0xFF {
            v as u8
        } else {
            // u64: masks wider than 24 bits would overflow `v * 255` in u32.
            // v <= max, so the result always fits in a u8.
            ((u64::from(v) * 255 + u64::from(self.max) / 2) / u64::from(self.max)) as u8
        }
    }
}

/// Decode a BMP into top-down RGBA rows. Supports 32 bpp BI_BITFIELDS /
/// BI_ALPHABITFIELDS (masks in the V4/V5 header or right after a 40-byte
/// header), 32 bpp BI_RGB (4th byte ignored, opaque) and 24 bpp BI_RGB, both
/// bottom-up (positive height) and top-down (negative height). Pixel values of
/// fully transparent pixels are kept as stored (no premultiplication).
pub fn decode_bmp(bytes: &[u8]) -> Result<RgbaImage> {
    ensure!(bytes.len() >= FILE_HEADER_LEN + 40 && bytes.starts_with(b"BM"), "Not a BMP file");
    let data_offset = usize::try_from(u32_at(bytes, 10)?).context("BMP data offset")?;
    let dib_len = u32_at(bytes, 14)?;
    ensure!(dib_len >= 40, "Unsupported BMP header size {}", dib_len);
    let width = i32_at(bytes, 18)?;
    let raw_height = i32_at(bytes, 22)?;
    let bpp = u16_at(bytes, 28)?;
    let compression = u32_at(bytes, 30)?;
    ensure!(width > 0 && raw_height != 0 && raw_height != i32::MIN, "Invalid BMP size {}x{}", width, raw_height);
    let width = width.unsigned_abs();
    let height = raw_height.unsigned_abs();
    let top_down = raw_height < 0;

    let (r, g, b, a) = match (compression, bpp) {
        (BI_BITFIELDS | BI_ALPHABITFIELDS, 32) => {
            let masks_at = FILE_HEADER_LEN + 40;
            let r = u32_at(bytes, masks_at)?;
            let g = u32_at(bytes, masks_at + 4)?;
            let b = u32_at(bytes, masks_at + 8)?;
            // The alpha mask lives in V3+ headers or, for ALPHABITFIELDS, after
            // the RGB masks; a 40-byte BITFIELDS header has no alpha.
            let a = if dib_len >= 56 || compression == BI_ALPHABITFIELDS {
                u32_at(bytes, masks_at + 12)?
            } else {
                0
            };
            (Channel::new(r), Channel::new(g), Channel::new(b), Channel::new(a))
        }
        (BI_RGB, 32) | (BI_RGB, 24) => (Channel::new(MASK_R), Channel::new(MASK_G), Channel::new(MASK_B), Channel::new(0)),
        _ => bail!("Unsupported BMP format: {} bpp, compression {}", bpp, compression),
    };

    let bytes_pp = usize::from(bpp / 8);
    let w = usize::try_from(width).context("BMP width")?;
    let h = usize::try_from(height).context("BMP height")?;
    let stride = (w * bytes_pp).div_ceil(4) * 4;
    let needed = stride.checked_mul(h).and_then(|n| n.checked_add(data_offset)).context("BMP size overflow")?;
    ensure!(bytes.len() >= needed, "BMP pixel data truncated ({} < {} bytes)", bytes.len(), needed);

    let mut out = vec![0u8; w * h * 4];
    for row in 0..h {
        let src_row = if top_down {
            row
        } else {
            h - 1 - row
        };
        let src = &bytes[data_offset + src_row * stride..][..w * bytes_pp];
        let dst = &mut out[row * w * 4..][..w * 4];
        for (px, d) in src.chunks_exact(bytes_pp).zip(dst.chunks_exact_mut(4)) {
            let v = if bytes_pp == 4 {
                u32::from_le_bytes([px[0], px[1], px[2], px[3]])
            } else {
                u32::from_le_bytes([px[0], px[1], px[2], 0])
            };
            d[0] = r.get(v, 0);
            d[1] = g.get(v, 0);
            d[2] = b.get(v, 0);
            d[3] = a.get(v, 0xFF);
        }
    }
    RgbaImage::from_raw(width, height, out).context("BMP buffer size mismatch")
}

/// Encode RGBA (top-down rows) into the exact layout of the official tiles:
/// BITMAPV4HEADER, data offset 122, 32 bpp BI_BITFIELDS, masks A ff000000
/// R 00ff0000 G 0000ff00 B 000000ff, bottom-up, bfSize = file size, 2925 px/m,
/// CSType 1 with the same endpoint words as the originals.
pub fn encode_bmp(img: &RgbaImage) -> Result<Vec<u8>> {
    let (width, height) = img.dimensions();
    ensure!(width > 0 && height > 0, "Empty image");
    let w_i = i32::try_from(width).context("BMP width too large")?;
    let h_i = i32::try_from(height).context("BMP height too large")?;
    let w = usize::try_from(width).context("BMP width")?;
    let h = usize::try_from(height).context("BMP height")?;
    let image_size = w.checked_mul(h).and_then(|n| n.checked_mul(4)).context("BMP too large")?;
    let file_size = image_size.checked_add(BMP_HEADER_LEN).context("BMP too large")?;
    let file_size_u32 = u32::try_from(file_size).context("BMP too large")?;
    let image_size_u32 = u32::try_from(image_size).context("BMP too large")?;

    let mut out = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size_u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved
    out.extend_from_slice(&(BMP_HEADER_LEN as u32).to_le_bytes());
    // BITMAPV4HEADER
    out.extend_from_slice(&V4_HEADER_LEN.to_le_bytes());
    out.extend_from_slice(&w_i.to_le_bytes());
    out.extend_from_slice(&h_i.to_le_bytes()); // positive = bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bpp
    out.extend_from_slice(&BI_BITFIELDS.to_le_bytes());
    out.extend_from_slice(&image_size_u32.to_le_bytes());
    out.extend_from_slice(&OFFICIAL_PPM.to_le_bytes());
    out.extend_from_slice(&OFFICIAL_PPM.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // colours used
    out.extend_from_slice(&0u32.to_le_bytes()); // important colours
    for mask in [MASK_R, MASK_G, MASK_B, MASK_A] {
        out.extend_from_slice(&mask.to_le_bytes());
    }
    // CSType 1, endpoints (0,0,1) x3, gamma 0 x3 — as written by the originals.
    for word in [1u32, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 0] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    debug_assert_eq!(out.len(), BMP_HEADER_LEN);

    let raw = img.as_raw();
    for row in (0..h).rev() {
        for px in raw[row * w * 4..][..w * 4].chunks_exact(4) {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
    }
    Ok(out)
}

/// Lower-case hex SHA-256 of a tile's (uncompressed) BMP bytes — the hash the
/// official tile file names carry.
pub fn tile_hash(bmp: &[u8]) -> String {
    let digest = Sha256::digest(bmp);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{:02x}", byte));
    }
    hex
}
