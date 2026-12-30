use super::*;
use crate::common::TestDir;
use crate::world::ContainerKey;
use barricade_core::SquareCoord;

const SQUARE: SquareCoord = SquareCoord {
    x: -300,
    y: 7,
    z: -2,
};

#[test]
fn crc_matches_iso_hdlc_check_value() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(&[]), 0);
}

#[test]
fn overwrite_replaces_existing_snapshot_and_recovers_from_stale_temp() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    let ground = ContainerKey::GroundSquare(SQUARE);
    let chest = ContainerKey::WorldContainer {
        square: SQUARE,
        index: 42,
    };
    let first = world.mint_item("Base.Axe", 100, ground).unwrap();
    store.save(&world, "world").unwrap();
    let tmp = dir.0.join("world.barricadedb.tmp");
    fs::write(&tmp, b"partial write").unwrap();
    assert_eq!(store.load().unwrap().unwrap().world.items().len(), 1);
    let second = world.mint_item("Base.Hammer", 92, chest).unwrap();
    store.save(&world, "world").unwrap();
    assert!(!tmp.exists());
    let world = store.load().unwrap().unwrap().world;
    assert_eq!(world.get_item(first).unwrap().location, ground);
    assert_eq!(world.get_item(second).unwrap().location, chest);
    world.assert_invariants();
}

#[test]
fn second_writer_cannot_remove_an_in_progress_temp_file() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let lock = File::create(dir.0.join("world.barricadedb.lock")).unwrap();
    lock.try_lock().unwrap();
    let tmp = dir.0.join("world.barricadedb.tmp");
    fs::write(&tmp, b"active").unwrap();
    assert!(matches!(
        store.save(&WorldState::default(), "world"),
        Err(StorageError::Io(_))
    ));
    assert_eq!(fs::read(tmp).unwrap(), b"active");
    assert!(!store.snapshot_path().exists());
}

#[cfg(windows)]
#[test]
fn windows_denied_replace_preserves_previous_snapshot_and_allows_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    store.save(&world, "world").unwrap();
    let locked = File::options()
        .read(true)
        .share_mode(1)
        .open(store.snapshot_path())
        .unwrap();
    world.advance_tick();
    assert!(matches!(
        store.save(&world, "world"),
        Err(StorageError::Io(_))
    ));
    drop(locked);
    assert!(!dir.0.join("world.barricadedb.tmp").exists());
    assert_eq!(store.load().unwrap().unwrap().world.tick().0, 0);
    store.save(&world, "world").unwrap();
    assert_eq!(store.load().unwrap().unwrap().world.tick().0, 1);
}

#[test]
fn rejects_bad_header_lengths_checksum_and_trailing_data() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    store.save(&WorldState::default(), "test").unwrap();
    let path = store.snapshot_path();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..16], b"BARRDB01\0\x04\0\x2a\0\x17\0\0");
    let reject = |data: &[u8]| {
        fs::write(&path, data).unwrap();
        store.load().unwrap_err()
    };
    for len in [0, 16, bytes.len() - 1] {
        assert!(matches!(reject(&bytes[..len]), StorageError::InvalidLength));
    }
    let flip = |i| {
        let mut bad = bytes.clone();
        bad[i] ^= 0x80;
        reject(&bad)
    };
    assert!(matches!(flip(0), StorageError::BadMagic));
    assert!(matches!(flip(9), StorageError::UnsupportedVersion(_)));
    assert!(matches!(flip(13), StorageError::UnsupportedBuild(_)));
    assert!(matches!(flip(16), StorageError::InvalidLength));
    assert!(matches!(flip(24), StorageError::ChecksumMismatch));
    assert!(matches!(
        reject(&[bytes, vec![1]].concat()),
        StorageError::InvalidLength
    ));
}

#[test]
fn pre_wire_snapshot_restores_door_without_an_object_index() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    let key = DoorKey {
        square: SQUARE,
        north: true,
    };
    world.register_door(key, true, false);
    store.save(&world, "w").unwrap();
    let mut bytes = fs::read(store.snapshot_path()).unwrap();
    bytes[9] = 1;
    // Strip v3+v4 trailers (world_seed: 8B + seeded_loot_chunks count: 4B + next_dict_info_id: 2B + dict count: 4B = 18B).
    bytes.truncate(bytes.len() - 18);
    // Strip v2 door object_index byte.
    bytes.remove(HEADER_SIZE + 3 + 24 + 4 + 20);
    let len = (bytes.len() - HEADER_SIZE) as u32;
    let crc = crc32(&bytes[HEADER_SIZE..]);
    bytes[16..20].copy_from_slice(&len.to_be_bytes());
    bytes[20..24].copy_from_slice(&crc.to_be_bytes());
    fs::write(store.snapshot_path(), bytes).unwrap();
    let loaded = store.load().unwrap().unwrap().world;
    assert_eq!(loaded.door_for_object(SQUARE, 1), Some(key));
    assert!(loaded.door_state(key).unwrap().is_open);
    assert_eq!(loaded.world_seed, crate::config::DEFAULT_WORLD_SEED);
}

#[test]
fn v2_snapshot_upgrades_cleanly_to_v3_and_v3_persists_seed_and_chunks() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    world.world_seed = 0x1234_5678_9ABC_DEF0;
    let key = DoorKey {
        square: SQUARE,
        north: false,
    };
    world.register_door_object(key, 4, true, false);
    let chest = ContainerKey::WorldContainer {
        square: SQUARE,
        index: 3,
    };
    let item = world.mint_item("Base.Axe", 15, chest).unwrap();
    let seeded_a = barricade_core::ChunkCoord { x: 1336, y: 1172 };
    let seeded_b = barricade_core::ChunkCoord { x: -4, y: 9 };
    assert!(world.mark_loot_chunk_seeded(seeded_a));
    assert!(world.mark_loot_chunk_seeded(seeded_b));
    store.save(&world, "w").unwrap();

    // Verify v3 roundtrip preserves seed and seeded_loot_chunks.
    let v3_loaded = store.load().unwrap().unwrap().world;
    assert_eq!(v3_loaded.world_seed, 0x1234_5678_9ABC_DEF0);
    assert!(v3_loaded.is_loot_chunk_seeded(seeded_a));
    assert!(v3_loaded.is_loot_chunk_seeded(seeded_b));
    assert_eq!(v3_loaded.seeded_loot_chunks().len(), 2);
    assert_eq!(v3_loaded.get_item(item).unwrap().location, chest);

    // Strip the v3+v4 trailers (v3: 8B seed + 4B count + 2 * 8B coords = 28B; v4: 2B next_id + 4B count = 6B) to build a v2 snapshot.
    let mut bytes = fs::read(store.snapshot_path()).unwrap();
    bytes[9] = 2;
    bytes.truncate(bytes.len() - 34);
    let len = (bytes.len() - HEADER_SIZE) as u32;
    let crc = crc32(&bytes[HEADER_SIZE..]);
    bytes[16..20].copy_from_slice(&len.to_be_bytes());
    bytes[20..24].copy_from_slice(&crc.to_be_bytes());
    fs::write(store.snapshot_path(), bytes).unwrap();

    let v2_loaded = store.load().unwrap().unwrap().world;
    assert_eq!(v2_loaded.world_seed, crate::config::DEFAULT_WORLD_SEED);
    assert_eq!(v2_loaded.door_for_object(SQUARE, 4), Some(key));
    assert_eq!(v2_loaded.get_item(item).unwrap().location, chest);
    // Occupied v2 world-container chunk is marked seeded on upgrade to prevent double-seeding.
    assert!(v2_loaded.is_loot_chunk_seeded(SQUARE.chunk_coord()));
}

#[test]
fn v3_upgrades_to_v4_and_persisted_world_dictionary_never_shifts_or_drops_tombstones() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    world.world_seed = 0x55AA_1234_5678_9ABC;
    assert!(
        world
            .reconcile_world_dictionary(["Base.Axe", "Base.Bandage", "Base.OldItem"])
            .unwrap()
    );
    assert_eq!(world.next_dict_info_id(), 3);
    let axe_id_initial = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.Axe")
        .unwrap()
        .id;
    assert_eq!(axe_id_initial, 0);

    // Save v4 snapshot and also verify legacy v3 snapshot (v4 trailer stripped) loads cleanly.
    store.save(&world, "w").unwrap();
    let v4_bytes = fs::read(store.snapshot_path()).unwrap();

    let loaded = store.load().unwrap().unwrap().world;
    assert_eq!(loaded.next_dict_info_id(), 3);
    assert_eq!(loaded.world_dict(), world.world_dict());

    // Simulate mod update: add alphabetically-earlier "Base.AAA_ModItem", remove "Base.OldItem".
    let mut upgraded = loaded;
    assert!(
        upgraded
            .reconcile_world_dictionary(["Base.AAA_ModItem", "Base.Axe", "Base.Bandage"])
            .unwrap()
    );
    assert_eq!(upgraded.next_dict_info_id(), 4);
    let axe = upgraded
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.Axe")
        .unwrap();
    assert_eq!(axe.id, axe_id_initial, "Base.Axe ID must NEVER shift");
    assert_eq!(axe.flags, crate::world::WORLD_DICT_FLAG_VANILLA);

    let old = upgraded
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.OldItem")
        .unwrap();
    assert_eq!(old.id, 2, "removed item must retain its persisted ID");
    assert_ne!(
        old.flags & crate::world::WORLD_DICT_FLAG_REMOVED,
        0,
        "removed item must be tombstoned with 0x08"
    );

    let added = upgraded
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.AAA_ModItem")
        .unwrap();
    assert_eq!(added.id, 3, "new item must append at next_dict_info_id++");

    // Save & reload again to confirm persisted tombstones & new ID survive restart.
    store.save(&upgraded, "w").unwrap();
    let reloaded = store.load().unwrap().unwrap().world;
    assert_eq!(reloaded.world_dict(), upgraded.world_dict());
    assert_eq!(reloaded.next_dict_info_id(), 4);

    // Strip v4 trailer from v4_bytes to construct a real v3 snapshot and verify backward-compat load.
    let v4_trailer_len = 2
        + 4
        + (2 + 1 + 2 + "Base.Axe".len())
        + (2 + 1 + 2 + "Base.Bandage".len())
        + (2 + 1 + 2 + "Base.OldItem".len());
    let mut v3_bytes = v4_bytes;
    v3_bytes[9] = 3;
    v3_bytes.truncate(v3_bytes.len() - v4_trailer_len);
    let len = (v3_bytes.len() - HEADER_SIZE) as u32;
    let crc = crc32(&v3_bytes[HEADER_SIZE..]);
    v3_bytes[16..20].copy_from_slice(&len.to_be_bytes());
    v3_bytes[20..24].copy_from_slice(&crc.to_be_bytes());
    fs::write(store.snapshot_path(), v3_bytes).unwrap();
    let v3_loaded = store.load().unwrap().unwrap().world;
    assert_eq!(v3_loaded.world_seed, 0x55AA_1234_5678_9ABC);
    assert!(v3_loaded.world_dict().is_empty());
    assert_eq!(v3_loaded.next_dict_info_id(), 0);
}

#[test]
fn valid_crc_cannot_hide_duplicate_ids_stale_counter_or_invalid_location() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    for _ in 0..2 {
        world
            .mint_item("X", 100, ContainerKey::GroundSquare(SQUARE))
            .unwrap();
    }
    store.save(&world, "w").unwrap();
    let bytes = fs::read(store.snapshot_path()).unwrap();
    // Header, length-prefixed "w", clock, revision, counter, three counts.
    let next = 24 + 3 + 16;
    let first = next + 8 + 12;
    let second = first + 8 + 3 + 2 + 1 + 9;
    for (offset, value) in [
        (next + 7, 2),
        (second + 7, 1),
        (first + 7, 0),
        (first + 13, 99),
        (second - 1, 32),
    ] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        let crc = crc32(&bad[24..]);
        bad[20..24].copy_from_slice(&crc.to_be_bytes());
        fs::write(store.snapshot_path(), bad).unwrap();
        assert!(
            matches!(
                store.load(),
                Err(StorageError::InvalidData(_) | StorageError::World(_))
            ),
            "offset {offset}"
        );
    }
}
