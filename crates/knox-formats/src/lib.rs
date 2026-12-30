//! Clean-room Project Zomboid Build 42.23 file format parsers.

pub mod catalog;
pub mod error;
pub mod ini;
pub mod map;
pub mod script;

pub use catalog::{CatalogLoadReport, CatalogLoadWarning, ItemCatalog, ItemDef};
pub use error::FormatError;
pub use ini::{MAX_INI_BYTES, PzServerIni};
pub use map::{
    CHUNK_BIN_HEADER_LEN, ChunkBinHeader, LOTHEADER_MAGIC, LOTPACK_MAGIC, LotHeaderSummary,
    MAX_CHUNK_BIN_BYTES, MAX_CHUNK_WORLD_VERSION, MAX_LOTHEADER_DIMENSION,
    MAX_LOTHEADER_LEVEL_SPAN, MAX_LOTHEADER_ROOMS, MAX_LOTHEADER_TILES, MAX_TILE_NAME_BYTES,
    MIN_CHUNK_WORLD_VERSION, cell_lotheader_path, cell_lotpack_path, parse_chunk_bin_header,
    parse_lotheader_summary, save_chunk_path,
};
pub use script::{
    MAX_BLOCK_DEPTH, MAX_SCRIPT_BYTES, ScriptBlock, ScriptFile, ScriptModule, parse_script,
};
