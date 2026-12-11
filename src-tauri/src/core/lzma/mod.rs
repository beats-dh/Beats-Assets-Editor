use anyhow::{Context, Result};
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use xz2::read::XzDecoder;
use xz2::write::XzEncoder;

/// Magic bytes that identify an XZ container.
pub const XZ_MAGIC: [u8; 6] = [0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00];

/// Returns true if `data` is an XZ stream.
#[inline]
pub fn is_xz(data: &[u8]) -> bool {
    data.starts_with(&XZ_MAGIC)
}

/// Lazily patches Tibia's incorrect LZMA header without cloning the payload.
struct HeaderPatcher<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> HeaderPatcher<'a> {
    #[inline]
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
        }
    }
}

impl<'a> Read for HeaderPatcher<'a> {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }

        let remaining = &self.data[self.pos..];
        let len = remaining.len().min(buf.len());
        buf[..len].copy_from_slice(&remaining[..len]);

        if self.data.len() >= 13 && self.pos < 13 && self.pos + len > 5 {
            let start = self.pos.max(5);
            let end = (self.pos + len).min(13);
            for idx in start..end {
                buf[idx - self.pos] = 0xFF;
            }
        }

        self.pos += len;
        Ok(len)
    }
}

#[inline]
fn try_lzma<R: BufRead>(reader: R, output: &mut Vec<u8>) -> std::result::Result<(), lzma_rs::error::Error> {
    let mut reader = reader;
    output.clear();
    match lzma_rs::lzma_decompress(&mut reader, output) {
        Ok(()) => Ok(()),
        Err(err) => {
            output.clear();
            Err(err)
        }
    }
}

/// Decompress LZMA data (Tibia uses a custom LZMA format)
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    // According to Reddit research, Tibia uses LZMA format but with incorrect uncompressed size field
    // We need to fix the header before decompression

    anyhow::ensure!(data.len() >= 13, "LZMA data too short");

    let mut decompressed = Vec::new();
    let mut errors = Vec::with_capacity(3);

    match try_lzma(BufReader::new(HeaderPatcher::new(data)), &mut decompressed) {
        Ok(()) => return Ok(decompressed),
        Err(err) => errors.push(format!("lzma-rs with corrected header: {}", err)),
    }

    match try_lzma(Cursor::new(data), &mut decompressed) {
        Ok(()) => return Ok(decompressed),
        Err(err) => errors.push(format!("lzma-rs with original header: {}", err)),
    }

    decompressed.clear();
    match XzDecoder::new(Cursor::new(data)).read_to_end(&mut decompressed) {
        Ok(_) => Ok(decompressed),
        Err(err) => {
            errors.push(format!("xz2 fallback: {}", err));
            Err(anyhow::anyhow!("Failed to decompress LZMA data ({})", errors.join("; ")))
        }
    }
}

/// Leading byte of a CIP compressed asset (after any zero padding).
pub const CIP_MAGIC: u8 = 0x70;
/// CIP method byte written by the official tools (LZMA). The client also
/// accepts `0x05` as LZMA.
pub const CIP_METHOD_LZMA: u8 = 0x0A;
/// Offset at which the official assets start the LZMA-alone stream: the zero
/// padding plus `70 0A` and both varints always total 32 bytes.
pub const CIP_STREAM_OFFSET: usize = 32;
/// Size of an LZMA-alone header: props (1) + dictionary size (4) + unpacked size (8).
const LZMA_ALONE_HEADER_LEN: usize = 13;
/// Dictionary size advertised in the LZMA header of the official assets (32 MiB).
const CIP_LZMA_DICT_SIZE: u32 = 1 << 25;

/// Parsed CIP framing of a `.lzma` asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CipHeader {
    /// Compression method (`0x0A` / `0x05` = LZMA).
    pub method: u8,
    /// Varint #1: decompressed size (the client sizes its output buffer with it).
    pub unpacked_size: usize,
    /// Varint #2: length of the compressed stream, including the 13-byte LZMA header.
    pub stream_len: usize,
    /// Offset of the compressed stream in the file.
    pub stream_offset: usize,
}

/// Read one LEB128 varint (7 bits per byte, little-endian, high bit = more).
fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64> {
    let mut value: u64 = 0;
    for shift in (0..64).step_by(7) {
        let byte = *data.get(*pos).ok_or_else(|| anyhow::anyhow!("Truncated CIP varint"))?;
        *pos += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(anyhow::anyhow!("CIP varint is too long"))
}

/// Append one LEB128 varint.
fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Parse the CIP framing the way the client does (`FUN_1405ed670`): skip any
/// number of leading `0x00`, then require `0x70` followed by a method byte
/// below `0x18`, then varint #1 (unpacked size) and varint #2 (stream length).
/// Returns `Ok(None)` when the buffer is not CIP framed (the client passes such
/// files through unchanged).
pub fn parse_cip_header(data: &[u8]) -> Result<Option<CipHeader>> {
    let Some(start) = data.iter().position(|&b| b != 0) else {
        return Ok(None);
    };
    if data.len() - start < 2 || data[start] != CIP_MAGIC || data[start + 1] >= 0x18 {
        return Ok(None);
    }
    let method = data[start + 1];
    let mut pos = start + 2;
    let unpacked = read_varint(data, &mut pos)?;
    let stream_len = read_varint(data, &mut pos)?;
    let unpacked_size = usize::try_from(unpacked).map_err(|_| anyhow::anyhow!("CIP unpacked size {} does not fit in memory", unpacked))?;
    let stream_len = usize::try_from(stream_len).map_err(|_| anyhow::anyhow!("CIP stream length {} does not fit in memory", stream_len))?;
    Ok(Some(CipHeader {
        method,
        unpacked_size,
        stream_len,
        stream_offset: pos,
    }))
}

/// Upper bound accepted for a CIP unpacked size (varint #1). Official tiles are
/// at most ~1 MiB and sprite sheets less; anything larger is treated as corrupt
/// so a crafted header can't make the decoder allocate gigabytes.
pub const CIP_MAX_UNPACKED_SIZE: usize = 256 << 20;
/// Longest LZMA match: a sized decode can run past the requested size by at
/// most this many bytes before lzma-rs stops.
const LZMA_MAX_MATCH_LEN: usize = 273;

/// `Write` sink that accepts at most `limit` bytes and fails beyond that, so a
/// stream that decodes to more than the CIP unpacked size can't grow the output.
struct BoundedWriter<'a> {
    out: &'a mut Vec<u8>,
    limit: usize,
}

impl Write for BoundedWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.out.len().saturating_add(buf.len()) > self.limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("LZMA stream decodes to more than {} bytes", self.limit)));
        }
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Decode an LZMA-alone stream whose 8-byte size field must be ignored (CIP
/// writes the compressed length there), producing at most `unpacked_size`
/// bytes. Memory stays bounded by `unpacked_size` (plus one match) on both
/// paths: the decoder's window buffer is capped with `memlimit` and the output
/// can't grow past the requested size.
fn decode_cip_lzma(stream: &[u8], unpacked_size: usize) -> Result<Vec<u8>> {
    use lzma_rs::decompress::{Options, UnpackedSize};

    anyhow::ensure!(stream.len() >= LZMA_ALONE_HEADER_LEN, "LZMA stream too short ({} bytes)", stream.len());
    let target = u64::try_from(unpacked_size).context("CIP unpacked size does not fit in u64")?;
    // Cap the pre-allocation: the size comes from the file.
    let mut out = Vec::with_capacity(unpacked_size.min(64 << 20));
    let mut errors = Vec::with_capacity(2);

    // 1) Like the client: decode exactly varint #1 bytes and ignore the
    //    header's size field. Works with and without an end-of-stream marker
    //    (the official streams carry one right after the last byte).
    let sized = Options {
        unpacked_size: UnpackedSize::ReadHeaderButUseProvided(Some(target)),
        memlimit: Some(unpacked_size.saturating_add(LZMA_MAX_MATCH_LEN)),
        ..Default::default()
    };
    match lzma_rs::lzma_decompress_with_options(&mut BufReader::new(stream), &mut out, &sized) {
        Ok(()) => return Ok(out),
        Err(err) => errors.push(format!("sized decode: {}", err)),
    }

    // 2) Streams whose end marker comes before varint #1 bytes: size field
    //    patched to "unknown", output limited to varint #1.
    out.clear();
    let marker = Options {
        memlimit: Some(unpacked_size),
        ..Default::default()
    };
    let mut writer = BoundedWriter {
        out: &mut out,
        limit: unpacked_size,
    };
    match lzma_rs::lzma_decompress_with_options(&mut BufReader::new(HeaderPatcher::new(stream)), &mut writer, &marker) {
        Ok(()) => Ok(out),
        Err(err) => {
            errors.push(format!("end-marker decode: {}", err));
            Err(anyhow::anyhow!("Failed to decompress CIP LZMA stream ({})", errors.join("; ")))
        }
    }
}

/// Decompress a CIP `.lzma` asset (sprite sheets, minimap/satellite/subarea
/// tiles). Framing (as parsed by the client): any zero padding, `0x70`, the
/// method byte (`0x0A`/`0x05` = LZMA), varint(unpacked size), varint(LZMA
/// stream length incl. its 13-byte header), then the LZMA-alone stream, whose
/// 8-byte size field is ignored. The output is limited to the unpacked size
/// (at most [`CIP_MAX_UNPACKED_SIZE`]): a stream that runs on past it is cut
/// there like the client does, or rejected when the cut falls inside a match.
///
/// A framed file whose stream fails to decode is an error. Only a buffer that
/// is not CIP framed falls back to decompressing the whole buffer (plain
/// LZMA-alone / XZ).
pub fn decompress_cip(data: &[u8]) -> Result<Vec<u8>> {
    let Some(header) = parse_cip_header(data)? else {
        anyhow::ensure!(data.iter().any(|&b| b != 0), "File contains only zeros");
        let out = decompress(data).context("Not a CIP framed file and not a plain LZMA/XZ stream")?;
        anyhow::ensure!(!out.is_empty(), "Not a CIP framed file and the LZMA/XZ fallback produced no data");
        return Ok(out);
    };

    anyhow::ensure!(header.method == 0x0A || header.method == 0x05, "Unsupported CIP compression method 0x{:02X}", header.method);
    anyhow::ensure!(header.unpacked_size > 0, "CIP header declares an empty output");
    anyhow::ensure!(header.unpacked_size <= CIP_MAX_UNPACKED_SIZE, "CIP header declares {} bytes, more than the {} byte limit", header.unpacked_size, CIP_MAX_UNPACKED_SIZE);
    // The client does not check varint #2 against the buffer; clamp likewise.
    let end = header.stream_offset.saturating_add(header.stream_len).min(data.len());
    let stream = &data[header.stream_offset..end];

    let out = decode_cip_lzma(stream, header.unpacked_size).with_context(|| format!("CIP stream at offset {}", header.stream_offset))?;
    anyhow::ensure!(!out.is_empty(), "CIP stream at offset {} decoded to no data", header.stream_offset);
    if out.len() != header.unpacked_size {
        log::warn!("CIP stream decoded to {} bytes, header declares {}", out.len(), header.unpacked_size);
    }
    Ok(out)
}

/// Compress `data` (a BMP) into the CIP `.lzma` layout of the official assets:
/// zero padding so the LZMA stream starts at offset 32, `70 0A`,
/// varint(`data.len()`), varint(stream length), then an LZMA-alone stream with
/// props `0x5D` (lc3 lp0 pb2), a 32 MiB dictionary in its header and an
/// end-of-stream marker. Like the originals, the 8-byte size field holds the
/// compressed payload length (stream length - 13); the client ignores it.
///
/// The encoder itself uses the smallest power-of-two dictionary that covers the
/// input (compresses the same as a larger one) so a 1 MB tile doesn't allocate
/// a 32 MiB match finder; a decoder may always use a larger dictionary than the
/// encoder did, so the header keeps the official 32 MiB.
pub fn compress_cip(data: &[u8]) -> Result<Vec<u8>> {
    use xz2::stream::{LzmaOptions, Stream};

    anyhow::ensure!(!data.is_empty(), "Nothing to compress");
    let encoder_dict = u32::try_from(data.len()).ok().and_then(u32::checked_next_power_of_two).unwrap_or(CIP_LZMA_DICT_SIZE).clamp(4096, CIP_LZMA_DICT_SIZE);
    let mut options = LzmaOptions::new_preset(9).context("Failed to create LZMA options")?;
    options.dict_size(encoder_dict);
    let stream = Stream::new_lzma_encoder(&options).context("Failed to create LZMA-alone encoder")?;
    let mut encoder = XzEncoder::new_stream(Vec::with_capacity(data.len() / 4), stream);
    encoder.write_all(data).context("Failed to feed data to LZMA encoder")?;
    let mut lzma = encoder.finish().context("Failed to finalize LZMA stream")?;

    anyhow::ensure!(lzma.len() > LZMA_ALONE_HEADER_LEN, "LZMA encoder produced a truncated stream");
    anyhow::ensure!(lzma[0] == 0x5D, "Unexpected LZMA props byte 0x{:02X}", lzma[0]);
    lzma[1..5].copy_from_slice(&CIP_LZMA_DICT_SIZE.to_le_bytes());
    let payload_len = (lzma.len() - LZMA_ALONE_HEADER_LEN) as u64;
    lzma[5..LZMA_ALONE_HEADER_LEN].copy_from_slice(&payload_len.to_le_bytes());

    let mut framing = Vec::with_capacity(CIP_STREAM_OFFSET);
    framing.push(CIP_MAGIC);
    framing.push(CIP_METHOD_LZMA);
    write_varint(&mut framing, data.len() as u64);
    write_varint(&mut framing, lzma.len() as u64);

    let padding = CIP_STREAM_OFFSET.saturating_sub(framing.len());
    let mut out = Vec::with_capacity(padding + framing.len() + lzma.len());
    out.resize(padding, 0);
    out.extend_from_slice(&framing);
    out.extend_from_slice(&lzma);
    Ok(out)
}

/// Compress data to LZMA format
pub fn compress(data: &[u8]) -> Result<Vec<u8>> {
    let mut compressed = Vec::new();

    let mut reader: &[u8] = data;
    lzma_rs::lzma_compress(&mut reader, &mut compressed).context("Failed to compress data to LZMA")?;

    Ok(compressed)
}

/// Compress data to a standard XZ container.
pub fn compress_xz(data: &[u8]) -> Result<Vec<u8>> {
    let mut encoder = XzEncoder::new(Vec::new(), 6);
    encoder.write_all(data).context("Failed to feed data to XZ encoder")?;
    encoder.finish().context("Failed to finalize XZ stream")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compress_decompress() {
        let original = b"Hello, Tibia World!";
        let compressed = compress(original).unwrap();
        let decompressed = decompress(&compressed).unwrap();

        assert_eq!(original.to_vec(), decompressed);
    }

    #[test]
    fn test_compress_xz_roundtrip() {
        let original = b"Canary staticdata round-trip payload \x00\x01\x02";
        let compressed = compress_xz(original).unwrap();
        assert!(is_xz(&compressed), "compress_xz must produce an XZ container");
        let decompressed = decompress(&compressed).unwrap();
        assert_eq!(original.to_vec(), decompressed);
    }
}
