#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

use knox_core::ChunkCoord;
use knox_formats::{
    NativeMapLoader, WORLD_VERSION_42_23, encode_zlib_stored, load_spawnpoints_file,
    parse_chunk_bin_header, parse_lotheader_full, parse_lotpack_chunk,
};

fn maps_root() -> PathBuf {
    std::env::var_os("PZ_MAPS_DIR").map_or_else(
        || PathBuf::from(r"G:\SteamLibrary\steamapps\common\ProjectZomboid\media\maps"),
        PathBuf::from,
    )
}

#[test]
#[ignore = "read-only smoke test against local Project Zomboid 42.23.0 installation"]
fn smoke_muldraugh_169_chunks_spawnpoints_and_external_zlib_verify() {
    let maps = maps_root();
    let muldraugh = maps.join("Muldraugh, KY");
    assert!(
        muldraugh.is_dir(),
        "Muldraugh map directory not found: {}",
        muldraugh.display()
    );

    // 1. Synthesize full 13x13 (169 chunks) grid centered on Muldraugh spawn (10695, 9383) => chunk (1336, 1172).
    let mut loader = NativeMapLoader::new(muldraugh.clone());
    let start = Instant::now();

    let mut non_empty_chunks = 0usize;
    let mut total_tiles = 0usize;
    let mut total_doors = 0usize;
    let mut total_containers = 0usize;
    let mut min_wire = usize::MAX;
    let mut max_wire = 0usize;
    let mut min_raw = usize::MAX;
    let mut max_raw = 0usize;

    // Also count raw tiles via parse_lotpack_chunk for exact tile totals on cell (41, 36).
    let cell_lh_bytes = std::fs::read(muldraugh.join("41_36.lotheader")).unwrap();
    let cell_lp_bytes = std::fs::read(muldraugh.join("world_41_36.lotpack")).unwrap();
    let cell_header = parse_lotheader_full(&cell_lh_bytes).unwrap();

    let mut sample_wire: Vec<u8> = Vec::new();
    let mut sample_raw: Vec<u8> = Vec::new();

    for cx in (1336 - 6)..=(1336 + 6) {
        for cy in (1172 - 6)..=(1172 + 6) {
            let coord = ChunkCoord { x: cx, y: cy };
            let chunk = loader
                .load_chunk(coord)
                .unwrap()
                .expect("Muldraugh spawn grid chunk must exist");
            let hdr = parse_chunk_bin_header(&chunk.raw_iso_chunk).unwrap();
            assert_eq!(hdr.world_version, WORLD_VERSION_42_23);

            let local_cx = cx.rem_euclid(32) as u8;
            let local_cy = cy.rem_euclid(32) as u8;
            let decoded_tiles =
                parse_lotpack_chunk(&cell_lp_bytes, &cell_header, local_cx, local_cy).unwrap();
            let chunk_tile_count: usize = decoded_tiles
                .squares
                .iter()
                .map(|sq| sq.tile_indices.len())
                .sum();
            if chunk_tile_count > 0 {
                non_empty_chunks += 1;
            }
            total_tiles += chunk_tile_count;
            total_doors += chunk.doors.len();
            total_containers += chunk.containers.len();
            min_wire = min_wire.min(chunk.wire_compressed.len());
            max_wire = max_wire.max(chunk.wire_compressed.len());
            min_raw = min_raw.min(chunk.raw_iso_chunk.len());
            max_raw = max_raw.max(chunk.raw_iso_chunk.len());

            if coord == (ChunkCoord { x: 1336, y: 1172 }) {
                sample_wire = chunk.wire_compressed;
                sample_raw = chunk.raw_iso_chunk;
            }
        }
    }
    let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;

    println!(
        "MULDRAUGH_169: elapsed_ms={elapsed_ms:.2} cached_cells={} non_empty={non_empty_chunks}/169 total_tiles={total_tiles} doors={total_doors} containers={total_containers} wire_min={min_wire} wire_max={max_wire} raw_min={min_raw} raw_max={max_raw}",
        loader.cached_cells()
    );
    assert_eq!(non_empty_chunks, 169);
    assert!(total_tiles > 0);
    assert!(total_doors > 0);
    assert!(total_containers > 0);
    assert_eq!(loader.cached_cells(), 1);

    // 2. Parse vanilla spawnpoints.lua across Muldraugh, West Point, Rosewood, Riverside.
    for town in [
        "Muldraugh, KY",
        "West Point, KY",
        "Rosewood, KY",
        "Riverside, KY",
    ] {
        let sp_path = maps.join(town).join("spawnpoints.lua");
        if sp_path.is_file() {
            let table = load_spawnpoints_file(&sp_path).unwrap();
            let total_points: usize = table.values().map(Vec::len).sum();
            println!(
                "SPAWNPOINTS: town=\"{town}\" professions={} total_points={} unemployed_points={}",
                table.len(),
                total_points,
                table.get("unemployed").map_or(0, Vec::len)
            );
            assert!(!table.is_empty());
            assert!(total_points > 0);
        }
    }

    // 3. Cross-check single-block (real spawn chunk) and multi-block (>65_535B) zlib output against Python zlib.decompress!
    let multi_raw: Vec<u8> = (0..150_000usize)
        .map(|i| ((i.wrapping_mul(73) + 19) & 0xFF) as u8)
        .collect();
    let multi_wire = encode_zlib_stored(&multi_raw);

    let tmp = std::env::temp_dir();
    let p_single_raw = tmp.join("knox_smoke_single.raw");
    let p_single_z = tmp.join("knox_smoke_single.z");
    let p_multi_raw = tmp.join("knox_smoke_multi.raw");
    let p_multi_z = tmp.join("knox_smoke_multi.z");
    std::fs::write(&p_single_raw, &sample_raw).unwrap();
    std::fs::write(&p_single_z, &sample_wire).unwrap();
    std::fs::write(&p_multi_raw, &multi_raw).unwrap();
    std::fs::write(&p_multi_z, &multi_wire).unwrap();

    let py_status = Command::new("python")
        .args([
            "-c",
            "import sys, zlib; \
             assert zlib.decompress(open(sys.argv[2],'rb').read()) == open(sys.argv[1],'rb').read(); \
             assert zlib.decompress(open(sys.argv[4],'rb').read()) == open(sys.argv[3],'rb').read(); \
             print('PYTHON_ZLIB_OK')",
            p_single_raw.to_str().unwrap(),
            p_single_z.to_str().unwrap(),
            p_multi_raw.to_str().unwrap(),
            p_multi_z.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    let _ = std::fs::remove_file(&p_single_raw);
    let _ = std::fs::remove_file(&p_single_z);
    let _ = std::fs::remove_file(&p_multi_raw);
    let _ = std::fs::remove_file(&p_multi_z);

    assert!(
        py_status.status.success(),
        "python zlib check failed: {}",
        String::from_utf8_lossy(&py_status.stderr)
    );
    println!(
        "EXTERNAL_ZLIB: {}",
        String::from_utf8_lossy(&py_status.stdout).trim()
    );
}
