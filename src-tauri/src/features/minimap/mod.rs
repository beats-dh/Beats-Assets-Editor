// Minimap / Cyclopedia map feature: the marker file (`minimap.proto`), the
// Cyclopedia `map.dat` and its CIP `.bmp.lzma` tiles, and the OTClient `.otmm`.
pub mod client_guard;
pub mod commands;
pub mod map_writer;
pub mod parsers;

pub use crate::core::protobuf::minimap::{MinimapMarker, MinimapMarkerFileContent};
