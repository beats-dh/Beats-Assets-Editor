use crate::core::protobuf::minimap::{MinimapMarker, MinimapMarkerFileContent};
use anyhow::{bail, Context, Result};
use prost::Message;
use std::fs;
use std::path::Path;

/// One marker plus the raw wire bytes of any fields `minimap.proto` doesn't
/// know (re-appended on save so an unedited load → save is byte-identical).
#[derive(Debug, Clone, Default)]
pub struct RawMarker {
    pub marker: MinimapMarker,
    pub extra: Vec<u8>,
}

/// A `minimapmarkers.bin` with unknown top-level fields kept as raw bytes.
#[derive(Debug, Clone, Default)]
pub struct MarkerFile {
    pub markers: Vec<RawMarker>,
    pub extra: Vec<u8>,
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64> {
    let mut value: u64 = 0;
    for shift in (0..64).step_by(7) {
        let Some(&byte) = data.get(*pos) else {
            bail!("Truncated protobuf varint");
        };
        *pos += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    bail!("Protobuf varint is too long")
}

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

/// Walk the top-level fields of a protobuf message, calling `f(field_number,
/// wire_type, whole_field_bytes, payload_bytes)` for each.
fn for_each_field(data: &[u8], mut f: impl FnMut(u64, u8, &[u8], &[u8]) -> Result<()>) -> Result<()> {
    let mut pos = 0usize;
    while pos < data.len() {
        let start = pos;
        let key = read_varint(data, &mut pos)?;
        let (number, wire) = (key >> 3, (key & 7) as u8);
        let payload_start = match wire {
            0 => {
                let at = pos;
                read_varint(data, &mut pos)?;
                at
            }
            1 | 5 => {
                let at = pos;
                pos += if wire == 1 {
                    8
                } else {
                    4
                };
                at
            }
            2 => {
                let len = usize::try_from(read_varint(data, &mut pos)?).context("Protobuf length overflow")?;
                let at = pos;
                pos = pos.checked_add(len).context("Protobuf length overflow")?;
                at
            }
            other => bail!("Unsupported protobuf wire type {} (field {})", other, number),
        };
        if pos > data.len() {
            bail!("Truncated protobuf field {}", number);
        }
        f(number, wire, &data[start..pos], &data[payload_start..pos])?;
    }
    Ok(())
}

/// Parse a raw (uncompressed) marker file, keeping unknown fields.
pub fn parse_marker_file(data: &[u8]) -> Result<MarkerFile> {
    let mut file = MarkerFile::default();
    for_each_field(data, |number, wire, whole, payload| {
        if number != 1 || wire != 2 {
            file.extra.extend_from_slice(whole);
            return Ok(());
        }
        let marker = MinimapMarker::decode(payload).context("Failed to decode minimap marker")?;
        let mut extra = Vec::new();
        for_each_field(payload, |n, _, field, _| {
            if !(1..=4).contains(&n) {
                extra.extend_from_slice(field);
            }
            Ok(())
        })?;
        file.markers.push(RawMarker {
            marker,
            extra,
        });
        Ok(())
    })?;
    Ok(file)
}

/// Encode a marker file: each marker's known fields (prost, ascending field
/// order like the client) followed by its unknown bytes, then the file's
/// unknown top-level fields.
pub fn encode_marker_file(file: &MarkerFile) -> Vec<u8> {
    let mut out = Vec::new();
    for raw in &file.markers {
        let mut body = raw.marker.encode_to_vec();
        body.extend_from_slice(&raw.extra);
        out.push(0x0A); // field 1, length-delimited
        write_varint(&mut out, body.len() as u64);
        out.extend_from_slice(&body);
    }
    out.extend_from_slice(&file.extra);
    out
}

/// Load a `minimapmarkers.bin`, keeping unknown fields.
///
/// Tries raw protobuf first (the client's on-disk form) and falls back to an
/// LZMA/XZ decompress, mirroring how the other client data files can be stored.
pub fn load_marker_file<P: AsRef<Path>>(path: P) -> Result<MarkerFile> {
    let data = fs::read(path.as_ref()).context("Failed to read minimap markers file")?;

    // An empty file is a valid (marker-less) document.
    if data.is_empty() {
        return Ok(MarkerFile::default());
    }

    if let Ok(file) = parse_marker_file(&data) {
        // Accept the raw parse only when it actually produced markers (a
        // compressed blob can decode spuriously as an empty message).
        if !file.markers.is_empty() {
            return Ok(file);
        }
    }

    let decompressed = crate::core::lzma::decompress(&data).context("Failed to decompress minimap markers")?;
    parse_marker_file(&decompressed).context("Failed to decode minimap markers protobuf")
}

/// Load minimap markers from a `minimapmarkers.bin` (known fields only).
pub fn load_markers<P: AsRef<Path>>(path: P) -> Result<MinimapMarkerFileContent> {
    let file = load_marker_file(path)?;
    Ok(MinimapMarkerFileContent {
        markers: file.markers.into_iter().map(|m| m.marker).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::protobuf::minimap::MinimapMarker;
    use crate::core::protobuf::shared::Coordinate;

    #[test]
    fn marker_file_roundtrips() {
        let content = MinimapMarkerFileContent {
            markers: vec![
                MinimapMarker {
                    position: Some(Coordinate {
                        x: Some(32100),
                        y: Some(31900),
                        z: Some(7),
                    }),
                    r#type: Some(3),
                    description: Some("Temple".into()),
                    unknown_4: None,
                },
                MinimapMarker {
                    position: Some(Coordinate {
                        x: Some(32050),
                        y: Some(31850),
                        z: Some(7),
                    }),
                    r#type: Some(11),
                    description: Some("Depot".into()),
                    unknown_4: None,
                },
            ],
        };

        let mut buf = Vec::new();
        content.encode(&mut buf).unwrap();
        let decoded = MinimapMarkerFileContent::decode(&buf[..]).unwrap();
        assert_eq!(decoded.markers.len(), 2);
        assert_eq!(decoded.markers[0].description.as_deref(), Some("Temple"));
        assert_eq!(decoded.markers[1].position.as_ref().unwrap().x, Some(32050));

        // Same bytes must load through the file path too.
        let tmp = std::env::temp_dir().join("canary_minimapmarkers_test.bin");
        std::fs::write(&tmp, &buf).unwrap();
        let loaded = load_markers(&tmp).unwrap();
        assert_eq!(loaded.markers.len(), 2);
        let _ = std::fs::remove_file(&tmp);
    }
}
