#![cfg(test)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use knox_core::{ChunkCoord, OnlineId};
use knox_formats::ItemCatalog;
use knox_protocol::PacketReader;
use knox_protocol::packets::{
    AddInventoryItemToContainerPacket, ContainerId, InventoryItem, connection_details,
    encode_inventory_item,
};
use knox_server::chunks::{ChunkProvider, NativeMapChunkProvider};
use knox_server::item_factory::ItemFactory;
use knox_server::storage::WorldStore;
use knox_server::world::{
    ContainerKey, DEFAULT_MAX_LOOT_PER_CONTAINER, ItemId, ItemRecord, LootSeedContext, WorldState,
};

fn game_root() -> PathBuf {
    std::env::var_os("PZ_GAME_DIR").map_or_else(
        || PathBuf::from(r"G:\SteamLibrary\steamapps\common\ProjectZomboid"),
        PathBuf::from,
    )
}

#[test]
#[ignore = "requires local Project Zomboid Build 42.23.0 installation"]
fn all_5093_items_wire_encode_and_muldraugh_169_chunk_loot_seeding() {
    let game_dir = game_root();
    assert!(
        game_dir.is_dir(),
        "Project Zomboid game directory not found: {}",
        game_dir.display()
    );

    // 1. Load all 5,093+ vanilla items via ItemCatalog + ItemFactory.
    let report = ItemCatalog::load_dir(&game_dir.join("media/scripts")).unwrap();
    let total_catalog = report.catalog.len();
    assert!(
        total_catalog >= 5_093,
        "expected >= 5,093 items, got {total_catalog}"
    );
    let factory = ItemFactory::from_catalog(report.catalog).unwrap();
    assert_eq!(
        factory.registry_ids().len(),
        total_catalog,
        "every vanilla item must receive a WorldDictionary ID"
    );

    // 2. Verify 1:1 WorldDictionary short-ID parity between 0x002B/0 and ItemFactory.
    let ordered = factory.ordered_short_names().unwrap();
    let details = connection_details(32, ordered).unwrap();
    let wd_start = details
        .windows(12)
        .position(|w| w == b"\0\npz-vanilla")
        .unwrap()
        - 19;
    let mut r = PacketReader::new(&details[wd_start..]);
    let dict_len = r.read_u32_be().unwrap() as usize;
    assert_eq!(dict_len, r.remaining());
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_i16_be().unwrap() as usize, total_catalog);
    assert_eq!(r.read_u8().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "pz-vanilla");
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Base");
    let wire_count = r.read_i32_be().unwrap() as usize;
    assert_eq!(wire_count, total_catalog);
    let mut wire_ids = BTreeMap::new();
    for _ in 0..wire_count {
        let id = r.read_i16_be().unwrap();
        assert_eq!(r.read_u8().unwrap(), 0);
        let short = r.read_pz_string_i16().unwrap();
        assert_eq!(r.read_u8().unwrap(), 2);
        wire_ids.insert(format!("Base.{short}"), id);
    }
    assert_eq!(&wire_ids, factory.registry_ids());

    // 3. Encode EVERY SINGLE ONE of all 5,093+ items through item_factory -> encode_inventory_item -> 0x007D!
    let mut encoded_ok = 0usize;
    let mut catalog_class_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut min_blob = usize::MAX;
    let mut max_blob = 0usize;
    for (idx, (full_type, def)) in factory.catalog().iter().enumerate() {
        let item_id = (idx as i32) + 1;
        let cond = factory.default_condition(full_type);
        let spec = factory
            .build_wire_spec(full_type, item_id, cond)
            .expect("every vanilla item must map to ItemWireSpec");
        let blob = encode_inventory_item(&spec).expect("encode_inventory_item must succeed");
        assert!(blob.len() >= 16);
        min_blob = min_blob.min(blob.len());
        max_blob = max_blob.max(blob.len());

        let wire_item = InventoryItem::from_wire_spec(&spec).unwrap();
        let packet = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(0)),
            items: vec![wire_item],
        };
        let frame = packet.encode().unwrap();
        let decoded = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
        assert_eq!(decoded, packet, "0x007D roundtrip failed for {full_type}");

        *catalog_class_counts
            .entry(def.typed_stats().class.canonical_name().to_owned())
            .or_insert(0) += 1;
        encoded_ok += 1;
    }
    assert_eq!(encoded_ok, total_catalog);
    println!(
        "ALL_ITEMS_ENCODED: {encoded_ok}/{total_catalog} errors=0 world_dict_parity={}/{total_catalog} blob_min={min_blob}B blob_max={max_blob}B",
        wire_ids.len()
    );
    println!("CATALOG_CLASS_BREAKDOWN: {catalog_class_counts:?}");

    // 4. Load Muldraugh 169-chunk spawn grid, seed real loot across all 243 containers.
    let provider = NativeMapChunkProvider::from_game_dir(&game_dir, "Muldraugh, KY").unwrap();
    let spawn = provider.spawn(&game_dir).unwrap();
    let loot_tables = provider
        .loot_tables()
        .expect("vanilla LootTables must load from game_dir");

    let center = ChunkCoord { x: 1336, y: 1172 };
    let loot_ctx = LootSeedContext {
        tables: loot_tables,
        factory: &factory,
        max_items_per_container: DEFAULT_MAX_LOOT_PER_CONTAINER,
    };
    let mut world = WorldState::default();
    let mut total_containers = 0usize;
    let mut total_chunks_with_rooms = 0usize;
    let mut total_minted = 0usize;
    let mut spawn_chunk_containers = Vec::new();
    let mut container_meta: BTreeMap<ContainerKey, (String, String)> = BTreeMap::new();

    for cx in center.x - 6..=center.x + 6 {
        for cy in center.y - 6..=center.y + 6 {
            let coord = ChunkCoord { x: cx, y: cy };
            let loaded = provider.load_chunk(coord).unwrap();
            if !loaded.rooms.is_empty() {
                total_chunks_with_rooms += 1;
            }
            total_containers += loaded.containers.len();
            for c in &loaded.containers {
                let key = ContainerKey::WorldContainer {
                    square: c.square,
                    index: u16::from_le_bytes([c.obj_index as u8, c.index as u8]),
                };
                let room =
                    knox_server::chunks::match_container_room(c, &loaded.rooms, Some(loot_tables));
                container_meta.insert(key, (room.to_owned(), c.container_type.clone()));
                if coord == center {
                    spawn_chunk_containers.push((key, room.to_owned(), c.container_type.clone()));
                }
            }
            total_minted += world
                .register_chunk_with_loot(
                    coord,
                    loaded.doors,
                    loaded.containers,
                    &loaded.rooms,
                    spawn,
                    Some(&loot_ctx),
                )
                .unwrap();
        }
    }
    assert_eq!(total_containers, 243);
    assert!(
        total_minted > 200,
        "expected substantial real Muldraugh loot, got {total_minted}"
    );

    // Verify EVERY minted item encodes cleanly into 0x007D and gather class & unique stats.
    let mut stocked_containers = 0usize;
    let mut unique_types: BTreeSet<String> = BTreeSet::new();
    let mut spawned_class_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_verified_items = 0usize;

    for &key in container_meta.keys() {
        let items = world.items_in_container(key);
        if items.is_empty() {
            continue;
        }
        stocked_containers += 1;
        let mut wire_items = Vec::with_capacity(items.len());
        for rec in items {
            let wire = factory.encode_wire_item(rec).unwrap().unwrap();
            wire_items.push(wire);
            unique_types.insert(rec.full_type.clone());
            let cls = factory
                .catalog()
                .get(&rec.full_type)
                .unwrap()
                .typed_stats()
                .class
                .canonical_name()
                .to_owned();
            *spawned_class_counts.entry(cls).or_insert(0) += 1;
            total_verified_items += 1;
        }
        let ContainerKey::WorldContainer { square, index } = key else {
            unreachable!()
        };
        let [obj, slot] = index.to_le_bytes();
        let packet = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::ObjectContainer {
                square,
                object_index: i16::from(obj),
                container_index: i16::from(slot),
            }),
            items: wire_items,
        };
        let frame = packet.encode().unwrap();
        assert_eq!(
            AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap(),
            packet
        );
    }
    assert_eq!(total_verified_items, total_minted);

    println!(
        "MULDRAUGH_LOOT_169: chunks_with_rooms={total_chunks_with_rooms}/169 seeded_chunks={} containers_stocked={stocked_containers}/{total_containers} total_items_minted={total_minted} unique_item_types={}",
        world.seeded_loot_chunks().len(),
        unique_types.len()
    );
    println!("SPAWNED_CLASS_BREAKDOWN: {spawned_class_counts:?}");

    // Print sample items in spawn house chunk containers!
    for (key, room, ctype) in &spawn_chunk_containers {
        let names: Vec<&str> = world
            .items_in_container(*key)
            .into_iter()
            .map(|r| r.full_type.as_str())
            .collect();
        println!("SPAWN_HOUSE_CONTAINER: {key:?} room={room} type={ctype} items={names:?}");
    }

    // 5. Verify world.knoxdb v3 persistence prevents re-seeding across all 169 chunks after restart!
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    store.save(&world, "Muldraugh").unwrap();
    let mut reloaded = store.load().unwrap().unwrap().world;
    assert_eq!(
        reloaded.seeded_loot_chunks().len(),
        world.seeded_loot_chunks().len()
    );
    let mut reseeded = 0usize;
    for cx in center.x - 6..=center.x + 6 {
        for cy in center.y - 6..=center.y + 6 {
            let coord = ChunkCoord { x: cx, y: cy };
            let loaded = provider.load_chunk(coord).unwrap();
            reseeded += reloaded
                .register_chunk_with_loot(
                    coord,
                    loaded.doors,
                    loaded.containers,
                    &loaded.rooms,
                    spawn,
                    Some(&loot_ctx),
                )
                .unwrap();
        }
    }
    assert_eq!(reseeded, 0, "reloaded world must NEVER re-seed any chunk");

    // Confirm ItemFactory encodes a synthetic record with high condition cleanly.
    let rec = ItemRecord {
        id: ItemId(1),
        full_type: "Base.Axe".into(),
        condition: 999,
        location: ContainerKey::PlayerInventory(OnlineId(0)),
    };
    assert!(factory.encode_wire_item(&rec).unwrap().is_some());
}
