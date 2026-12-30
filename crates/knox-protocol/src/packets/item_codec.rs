//! Universal Build `42.23.0` (`WorldVersion 253`) `InventoryItem` wire encoder.
//!
//! Pure data module with zero I/O and zero dependency on `knox-formats`. Callers map
//! script definitions into [`ItemWireSpec`] and encode blobs for `0x007D`
//! (`AddInventoryItemToContainer`).

use super::require;
use crate::codec::check_limit;
use crate::{PacketWriter, ProtocolError};

/// Mandatory Build `42.23.0` `bh2` bits observed on 100% of `0x007D` items:
/// `0x0000_2000` (4-byte zero payload) and `0x0200_0000` (zero-byte flag).
pub const MANDATORY_ITEM_BH2: u32 = 0x0200_2000;

/// Conservative cap for one serialized item blob (well within `0x007D`'s 64 KiB frame limit).
pub const MAX_ITEM_BLOB_BYTES: usize = 60_000;

/// Canonical wire item class covering every Build `42.23.0` `ItemType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WireItemClass {
    Normal,
    Weapon,
    WeaponPart,
    Food,
    Clothing,
    Drainable,
    Literature,
    Container,
    Key,
    KeyRing,
    AlarmClock,
    AlarmClockClothing,
    Radio,
    Moveable,
    Map,
    Animal,
}

/// Pure-data specification for serializing any Build `42.23.0` `InventoryItem`.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemWireSpec {
    pub item_id: i32,
    /// Exact `WorldDictionary` short ID sent in `0x002B/0` (`ConnectionDetails`).
    pub registry_id: i16,
    pub class: WireItemClass,
    /// Optional qualified type name (e.g. `"Base.Trousers_Denim"`) for `ItemVisual` / container type.
    pub full_type: Option<String>,
    pub condition: u16,
    pub condition_max: i32,
    pub weight: f32,
    pub max_ammo: i32,
    pub current_ammo: i32,
    /// Drainable per-use delta (default `0.1` -> 10 full uses).
    pub use_delta: f32,
    pub hunger_change: f32,
    pub thirst_change: f32,
    pub calories: f32,
    pub days_fresh: i32,
    pub days_totally_rotten: i32,
    pub min_damage: f32,
    pub max_damage: f32,
    pub max_range: f32,
    pub capacity: i32,
    pub weight_reduction: i32,
    pub num_pages: i32,
    pub body_location: Option<String>,
    pub clothing_item: Option<String>,
    pub map_id: Option<String>,
    pub world_sprite: Option<String>,
    /// Optional pre-encoded item blob for roundtrip preservation.
    pub extra_data: Option<Vec<u8>>,
}

impl Default for ItemWireSpec {
    fn default() -> Self {
        Self {
            item_id: 1,
            registry_id: 0,
            class: WireItemClass::Normal,
            full_type: None,
            condition: 10,
            condition_max: 10,
            weight: 1.0,
            max_ammo: 0,
            current_ammo: 0,
            use_delta: 0.1,
            hunger_change: 0.0,
            thirst_change: 0.0,
            calories: 0.0,
            days_fresh: 0,
            days_totally_rotten: 0,
            min_damage: 0.0,
            max_damage: 0.0,
            max_range: 0.0,
            capacity: 0,
            weight_reduction: 0,
            num_pages: 0,
            body_location: None,
            clothing_item: None,
            map_id: None,
            world_sprite: None,
            extra_data: None,
        }
    }
}

/// Encodes one Build `42.23.0` (`WorldVersion 253`) `InventoryItem` wire blob.
///
/// Produces the exact empirical header and class-specific trailers verified against stock
/// Build `42.23.0` `0x007D` packets, `WorldVersion 253` chunk containers, and `vehicles.db`.
pub fn encode_inventory_item(spec: &ItemWireSpec) -> Result<Vec<u8>, ProtocolError> {
    require(spec.item_id > 0, "item ID")?;
    require(spec.registry_id >= 0, "item registry ID")?;
    require(spec.weight.is_finite(), "item weight")?;

    if let Some(raw) = &spec.extra_data {
        require(raw.len() >= 16, "extra_data item length")?;
        check_limit("item blob", raw.len(), MAX_ITEM_BLOB_BYTES)?;
        let mut out = raw.clone();
        out[0..2].copy_from_slice(&spec.registry_id.to_be_bytes());
        out[2] = 0xff;
        out[3..7].copy_from_slice(&spec.item_id.to_be_bytes());
        return Ok(out);
    }

    let uses = drainable_uses(spec)?;
    let cond_max = spec.condition_max.clamp(1, i32::from(u8::MAX)) as u8;
    let clamped_cond = spec.condition.min(u16::from(cond_max)) as u8;
    let condition_byte = (clamped_cond != cond_max).then_some(clamped_cond);
    let needs_visual = matches!(
        spec.class,
        WireItemClass::Clothing | WireItemClass::AlarmClockClothing
    ) || (matches!(
        spec.class,
        WireItemClass::Container | WireItemClass::KeyRing
    ) && (spec.body_location.is_some() || spec.clothing_item.is_some()));

    let mut bh1: u8 = 0x40;
    if uses.is_some() {
        bh1 |= 0x01;
    }
    if condition_byte.is_some() {
        bh1 |= 0x04;
    }
    if needs_visual {
        bh1 |= 0x08;
    }

    let mut w = PacketWriter::with_capacity(64);
    w.write_i16_be(spec.registry_id);
    w.write_u8(0xff);
    w.write_i32_be(spec.item_id);
    w.write_u8(bh1);
    if let Some(remaining_uses) = uses {
        w.write_i32_be(remaining_uses);
    }
    if let Some(cond) = condition_byte {
        w.write_u8(cond);
    }
    if needs_visual {
        write_minimal_item_visual(&mut w, spec)?;
    }

    w.write_u32_be(MANDATORY_ITEM_BH2);
    w.write_u32_be(0);

    match spec.class {
        WireItemClass::Normal
        | WireItemClass::Drainable
        | WireItemClass::WeaponPart
        | WireItemClass::Animal => {}
        WireItemClass::Weapon => write_weapon_trailer(&mut w, spec)?,
        WireItemClass::Food => write_food_trailer(&mut w, spec)?,
        WireItemClass::Clothing => write_clothing_trailer(&mut w),
        WireItemClass::Literature => write_literature_trailer(&mut w, spec),
        WireItemClass::Container | WireItemClass::KeyRing => write_container_trailer(&mut w, spec)?,
        WireItemClass::Key => write_key_trailer(&mut w),
        WireItemClass::AlarmClock => write_alarm_clock_trailer(&mut w),
        WireItemClass::AlarmClockClothing => {
            write_clothing_trailer(&mut w);
            write_alarm_clock_trailer(&mut w);
        }
        WireItemClass::Moveable => write_moveable_trailer(&mut w, spec)?,
        WireItemClass::Radio => write_radio_trailer(&mut w, spec)?,
        WireItemClass::Map => write_map_trailer(&mut w, spec)?,
    }

    check_limit("item blob", w.len(), MAX_ITEM_BLOB_BYTES)?;
    Ok(w.finish().to_vec())
}

fn drainable_uses(spec: &ItemWireSpec) -> Result<Option<i32>, ProtocolError> {
    if spec.class != WireItemClass::Drainable {
        return Ok(None);
    }
    require(spec.use_delta.is_finite(), "drainable use_delta")?;
    if spec.use_delta > 0.0 {
        let count = (1.0_f64 / f64::from(spec.use_delta))
            .round()
            .clamp(1.0, 10_000.0) as i32;
        Ok(Some(count))
    } else {
        Ok(None)
    }
}

fn short_name_from_spec(spec: &ItemWireSpec) -> &str {
    spec.full_type
        .as_deref()
        .map(|ft| ft.split_once('.').map_or(ft, |(_, s)| s))
        .unwrap_or("")
}

fn write_minimal_item_visual(
    w: &mut PacketWriter,
    spec: &ItemWireSpec,
) -> Result<(), ProtocolError> {
    let full_type = spec.full_type.as_deref().unwrap_or("");
    let clothing_item = spec
        .clothing_item
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| short_name_from_spec(spec));
    w.write_u8(0x00); // default tint, texture, and hue from client item script
    w.write_pz_string_i16(full_type)?;
    w.write_pz_string_i16("")?; // alternate_model
    w.write_pz_string_i16(clothing_item)?;
    w.write_bytes(&[0u8; 6]); // six empty overlay arrays
    Ok(())
}

fn write_weapon_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    for stat in [spec.max_range, spec.min_damage, spec.max_damage] {
        require(stat.is_finite(), "weapon stat")?;
    }
    let mut weapon_bh = 0u32;
    if spec.max_range > 0.0 {
        weapon_bh |= 0x0000_0001;
    }
    if spec.min_damage > 0.0 {
        weapon_bh |= 0x0000_0008;
    }
    if spec.max_damage > 0.0 {
        weapon_bh |= 0x0000_0010;
    }
    w.write_u32_be(weapon_bh);
    if spec.max_range > 0.0 {
        w.write_f32_be(spec.max_range);
    }
    if spec.min_damage > 0.0 {
        w.write_f32_be(spec.min_damage);
    }
    if spec.max_damage > 0.0 {
        w.write_f32_be(spec.max_damage);
    }
    Ok(())
}

fn write_food_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    for stat in [spec.calories, spec.hunger_change, spec.thirst_change] {
        require(stat.is_finite(), "food stat")?;
    }
    w.write_f32_be(0.0); // age
    w.write_f32_be(0.0); // last_aged

    let mut food_bh1: u8 = 0x40;
    if spec.calories > 0.0 {
        food_bh1 |= 0x01;
    }
    if spec.hunger_change != 0.0 {
        food_bh1 |= 0x02 | 0x04;
    }
    if spec.thirst_change != 0.0 {
        food_bh1 |= 0x20;
    }
    w.write_u8(food_bh1);

    if spec.calories > 0.0 {
        w.write_f32_be(spec.calories);
        w.write_f32_be(0.0); // proteins
        w.write_f32_be(0.0); // lipids
        w.write_f32_be(0.0); // carbohydrates
    }
    if spec.hunger_change != 0.0 {
        let hunger = spec.hunger_change / 100.0;
        w.write_f32_be(hunger); // hung_change
        w.write_f32_be(hunger); // base_hunger
    }
    if spec.thirst_change != 0.0 {
        w.write_f32_be(spec.thirst_change / 100.0);
    }

    let mut food_bh2: u32 = 0x0010_0000; // last_frozen_update
    if spec.days_fresh > 0 {
        food_bh2 |= 0x0000_0800;
    }
    if spec.days_totally_rotten > 0 {
        food_bh2 |= 0x0000_1000;
    }
    w.write_u32_be(food_bh2);
    if spec.days_fresh > 0 {
        w.write_i32_be(spec.days_fresh);
    }
    if spec.days_totally_rotten > 0 {
        w.write_i32_be(spec.days_totally_rotten);
    }
    w.write_f32_be(0.0); // last_frozen_update
    Ok(())
}

fn write_clothing_trailer(w: &mut PacketWriter) {
    w.write_u8(0x10); // clothing_bh: last_update_hours present
    w.write_f32_be(0.0);
}

fn write_literature_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) {
    if spec.num_pages > 0 {
        w.write_u16_be(0x0003);
        w.write_u16_be(spec.num_pages.clamp(1, i32::from(u16::MAX)) as u16);
    } else {
        w.write_u16_be(0x0000);
    }
}

fn write_container_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    let container_type = if spec.class == WireItemClass::KeyRing {
        "KeyRing"
    } else {
        let short = short_name_from_spec(spec);
        if short.is_empty() { "container" } else { short }
    };
    let capacity = if spec.capacity > 0 { spec.capacity } else { 1 };
    let weight_reduction = spec.weight_reduction.clamp(0, 100);

    w.write_i32_be(-1); // container_id
    w.write_i32_be(weight_reduction);
    w.write_pz_string_i16(container_type)?;
    w.write_u8(0); // is_explored
    w.write_u16_be(0); // group_count (empty nested container)
    w.write_u8(0); // has_been_looted
    w.write_i32_be(capacity);
    Ok(())
}

fn write_key_trailer(w: &mut PacketWriter) {
    w.write_i32_be(-1); // key_id
    w.write_u8(0); // flags_or_count
}

fn write_alarm_clock_trailer(w: &mut PacketWriter) {
    w.write_i32_be(-1); // alarm_hour
    w.write_i32_be(-1); // alarm_min
    w.write_u8(0); // alarm_set
    w.write_f32_be(-1.0); // ring_since
    w.write_i32_be(-1); // force_dont_ring
}

fn write_moveable_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    w.write_pz_string_i16(spec.world_sprite.as_deref().unwrap_or(""))?;
    w.write_u8(0); // is_light
    Ok(())
}

fn write_radio_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    require(spec.use_delta.is_finite(), "radio use_delta")?;
    write_moveable_trailer(w, spec)?;
    w.write_u8(1); // has_device_data
    let device_name = {
        let short = short_name_from_spec(spec);
        if short.is_empty() { "Radio" } else { short }
    };
    w.write_pz_string_i16(device_name)?;
    w.write_u8(0); // two_way
    w.write_i32_be(0); // transmit_range
    w.write_i32_be(0); // mic_range
    w.write_u8(0); // mic_muted
    w.write_f32_be(15.0); // base_volume_range
    w.write_f32_be(1.0); // device_volume
    w.write_bytes(&[1, 0, 0, 0]); // is_portable, is_tv, is_high_tier, is_turned_on
    w.write_i32_be(88_000); // channel
    w.write_i32_be(88_000); // min_freq
    w.write_i32_be(108_000); // max_freq
    w.write_u8(1); // is_battery_powered
    w.write_u8(1); // has_battery
    w.write_f32_be(1.0); // power_delta
    let use_delta = if spec.use_delta > 0.0 {
        spec.use_delta
    } else {
        0.00015
    };
    w.write_f32_be(use_delta);
    w.write_i32_be(-1); // headphone_type
    w.write_u8(1); // has_presets
    w.write_i32_be(10); // max_presets
    w.write_i32_be(0); // preset_count
    w.write_i16_be(-1); // media_index
    w.write_u8(0); // is_playing_media
    w.write_bytes(&[0, 0]); // media_type, flags
    Ok(())
}

fn write_map_trailer(w: &mut PacketWriter, spec: &ItemWireSpec) -> Result<(), ProtocolError> {
    w.write_pz_string_i16(spec.map_id.as_deref().unwrap_or(""))?;
    w.write_u16_be(2); // symbols_version
    w.write_i32_be(0); // symbol_count
    w.write_u8(0); // trailing flags
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PacketReader;
    use crate::packets::{AddInventoryItemToContainerPacket, ContainerId, InventoryItem};

    fn all_classes() -> [WireItemClass; 16] {
        [
            WireItemClass::Normal,
            WireItemClass::Weapon,
            WireItemClass::WeaponPart,
            WireItemClass::Food,
            WireItemClass::Clothing,
            WireItemClass::Drainable,
            WireItemClass::Literature,
            WireItemClass::Container,
            WireItemClass::Key,
            WireItemClass::KeyRing,
            WireItemClass::AlarmClock,
            WireItemClass::AlarmClockClothing,
            WireItemClass::Radio,
            WireItemClass::Moveable,
            WireItemClass::Map,
            WireItemClass::Animal,
        ]
    }

    fn sample_spec(class: WireItemClass, idx: usize) -> ItemWireSpec {
        let mut spec = ItemWireSpec {
            item_id: (idx as i32) + 100,
            registry_id: idx as i16,
            class,
            full_type: Some(format!("Base.Sample{idx}")),
            condition: 10,
            condition_max: 10,
            ..ItemWireSpec::default()
        };
        match class {
            WireItemClass::Weapon => {
                spec.min_damage = 0.6;
                spec.max_damage = 1.2;
                spec.max_range = 1.25;
            }
            WireItemClass::Food => {
                spec.hunger_change = -16.0;
                spec.thirst_change = -7.0;
                spec.calories = 95.0;
                spec.days_fresh = 5;
                spec.days_totally_rotten = 8;
            }
            WireItemClass::Clothing | WireItemClass::AlarmClockClothing => {
                spec.body_location = Some("base:pants".into());
                spec.clothing_item = Some("Trousers_Denim".into());
            }
            WireItemClass::Drainable => {
                spec.use_delta = 0.1;
            }
            WireItemClass::Literature => {
                spec.num_pages = 220;
            }
            WireItemClass::Container => {
                spec.capacity = 18;
                spec.weight_reduction = 65;
                spec.body_location = Some("base:back".into());
                spec.clothing_item = Some("Bag_DuffelBag".into());
            }
            WireItemClass::KeyRing => {
                spec.capacity = 1;
                spec.weight_reduction = 85;
            }
            WireItemClass::Moveable => {
                spec.world_sprite = Some("appliances_television_01_4".into());
            }
            WireItemClass::Radio => {
                spec.world_sprite = Some("appliances_radio_01_8".into());
                spec.use_delta = 0.00015;
            }
            WireItemClass::Map => {
                spec.map_id = Some("MuldraughMap".into());
            }
            WireItemClass::Normal
            | WireItemClass::WeaponPart
            | WireItemClass::Key
            | WireItemClass::AlarmClock
            | WireItemClass::Animal => {}
        }
        spec
    }

    #[test]
    fn encodes_all_sixteen_wire_classes_into_valid_007d_frames() {
        for (idx, class) in all_classes().into_iter().enumerate() {
            let spec = sample_spec(class, idx);
            let blob = encode_inventory_item(&spec).unwrap();
            assert!(blob.len() >= 16, "{class:?} blob too short: {}", blob.len());
            assert_eq!(&blob[0..2], &spec.registry_id.to_be_bytes());
            assert_eq!(blob[2], 0xff);
            assert_eq!(&blob[3..7], &spec.item_id.to_be_bytes());
            assert_ne!(blob[7] & 0x40, 0, "{class:?} must set bh1 0x40");
            assert!(
                blob.windows(4)
                    .any(|w| w == MANDATORY_ITEM_BH2.to_be_bytes()),
                "{class:?} missing mandatory bh2 0x0200_2000"
            );

            let item = InventoryItem::from_wire_spec(&spec).unwrap();
            let packet = AddInventoryItemToContainerPacket {
                container: Some(ContainerId::PlayerInventory(0)),
                items: vec![item],
            };
            let frame = packet.encode().unwrap();
            assert_eq!(frame.id.0, 125);
            // Payload: container(3B) + entry_count(2B) + stack_count(4B) + blob_len(4B) + blob.
            let blob_len = u32::from_be_bytes(frame.payload[9..13].try_into().unwrap()) as usize;
            assert_eq!(blob_len, blob.len(), "{class:?} 0x007D length mismatch");
            assert_eq!(
                &frame.payload[13..13 + blob_len],
                blob.as_slice(),
                "{class:?} 0x007D bytes mismatch"
            );
            let decoded = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
            assert_eq!(
                decoded, packet,
                "{class:?} 0x007D decode roundtrip mismatch"
            );
        }
    }

    #[test]
    fn matches_section_10_captured_class_structures_byte_for_byte() {
        // Normal: exact 16B header + 0B trailer.
        let normal = encode_inventory_item(&ItemWireSpec {
            item_id: 42,
            registry_id: 7,
            class: WireItemClass::Normal,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(
            normal,
            [
                0, 7, 0xff, 0, 0, 0, 42, 0x40, 0x02, 0x00, 0x20, 0x00, 0, 0, 0, 0
            ]
        );

        // Drainable: 20B with bh1=0x41 + uses=10.
        let drain = encode_inventory_item(&ItemWireSpec {
            item_id: 43,
            registry_id: 8,
            class: WireItemClass::Drainable,
            use_delta: 0.1,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(drain.len(), 20);
        assert_eq!(drain[7], 0x41);
        assert_eq!(&drain[8..12], &10i32.to_be_bytes());
        assert_eq!(&drain[12..16], &MANDATORY_ITEM_BH2.to_be_bytes());

        // Literature with 220 pages: 16B + 4B (0x0003 + 0x00dc).
        let book = encode_inventory_item(&ItemWireSpec {
            item_id: 44,
            registry_id: 9,
            class: WireItemClass::Literature,
            num_pages: 220,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(book.len(), 20);
        assert_eq!(&book[16..20], &[0x00, 0x03, 0x00, 0xdc]);

        // Literature with 0 pages: 16B + 2B (0x0000).
        let sheet = encode_inventory_item(&ItemWireSpec {
            item_id: 45,
            registry_id: 9,
            class: WireItemClass::Literature,
            num_pages: 0,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(sheet.len(), 18);
        assert_eq!(&sheet[16..18], &[0x00, 0x00]);

        // Food minimal (no stats): 16B + 17B trailer = 33B.
        let food_min = encode_inventory_item(&ItemWireSpec {
            item_id: 46,
            registry_id: 10,
            class: WireItemClass::Food,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(food_min.len(), 33);
        assert_eq!(food_min[24], 0x40);
        assert_eq!(&food_min[25..29], &0x0010_0000u32.to_be_bytes());

        // Key: 16B + 5B trailer = 21B.
        let key = encode_inventory_item(&ItemWireSpec {
            item_id: 47,
            registry_id: 11,
            class: WireItemClass::Key,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(key.len(), 21);
        assert_eq!(&key[16..21], &[0xff, 0xff, 0xff, 0xff, 0x00]);

        // AlarmClock: 16B + 17B trailer = 33B.
        let clock = encode_inventory_item(&ItemWireSpec {
            item_id: 48,
            registry_id: 12,
            class: WireItemClass::AlarmClock,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(clock.len(), 33);
        assert_eq!(&clock[25..29], &(-1.0f32).to_be_bytes());
        assert_eq!(&clock[29..33], &(-1i32).to_be_bytes());

        // Map (WestpointMap empty symbols): 16B + 2 + 12 + 2 + 4 + 1 = 37B exact.
        let map = encode_inventory_item(&ItemWireSpec {
            item_id: 49,
            registry_id: 13,
            class: WireItemClass::Map,
            map_id: Some("WestpointMap".into()),
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(map.len(), 37);
        let mut r = PacketReader::new(&map[16..]);
        assert_eq!(r.read_pz_string_i16().unwrap(), "WestpointMap");
        assert_eq!(r.read_u16_be().unwrap(), 2);
        assert_eq!(r.read_i32_be().unwrap(), 0);
        assert_eq!(r.read_u8().unwrap(), 0);
        r.ensure_eof().unwrap();

        // Moveable: 16B + StringUTF + 1B is_light.
        let mov = encode_inventory_item(&ItemWireSpec {
            item_id: 50,
            registry_id: 14,
            class: WireItemClass::Moveable,
            world_sprite: Some("appliances_television_01_4".into()),
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(mov.len(), 16 + 2 + 26 + 1);
        assert_eq!(*mov.last().unwrap(), 0);
    }

    #[test]
    fn clamps_condition_and_rejects_invalid_inputs() {
        let clamped = encode_inventory_item(&ItemWireSpec {
            item_id: 1,
            registry_id: 0,
            class: WireItemClass::Normal,
            condition: 999,
            condition_max: 15,
            ..ItemWireSpec::default()
        })
        .unwrap();
        // Clamped to condition_max (15) -> matches max, so 0x04 condition byte is omitted.
        assert_eq!(clamped[7], 0x40);

        let damaged = encode_inventory_item(&ItemWireSpec {
            item_id: 1,
            registry_id: 0,
            class: WireItemClass::Normal,
            condition: 7,
            condition_max: 15,
            ..ItemWireSpec::default()
        })
        .unwrap();
        assert_eq!(damaged[7], 0x44);
        assert_eq!(damaged[8], 7);

        assert!(
            encode_inventory_item(&ItemWireSpec {
                item_id: 0,
                ..ItemWireSpec::default()
            })
            .is_err()
        );
        assert!(
            encode_inventory_item(&ItemWireSpec {
                registry_id: -1,
                ..ItemWireSpec::default()
            })
            .is_err()
        );
        assert!(
            encode_inventory_item(&ItemWireSpec {
                weight: f32::NAN,
                ..ItemWireSpec::default()
            })
            .is_err()
        );
    }
}
