//! Adapter mapping `knox_formats::ItemCatalog` definitions to `knox_protocol` wire specs.

use std::collections::BTreeMap;

use knox_formats::{ItemCatalog, ItemClass, ItemDef};
use knox_protocol::ProtocolError;
use knox_protocol::packets::{
    InventoryItem, ItemWireSpec, STARTER_ITEM_BASE, WireItemClass, world_dict_item_registry_ids,
    world_dict_ordered_short_names,
};

use crate::ServerError;
use crate::config::ConfigError;
use crate::world::ItemRecord;

/// Maps all catalog items to deterministic `WorldDictionary` short IDs and Build `42.23.0` wire specs.
#[derive(Debug, Clone)]
pub struct ItemFactory {
    catalog: ItemCatalog,
    registry_ids: BTreeMap<String, i16>,
    id_to_full_type: Vec<String>,
}

impl ItemFactory {
    /// Builds an [`ItemFactory`] from a loaded [`ItemCatalog`], indexing all `Base` module items
    /// with the exact `WorldDictionary` ID ordering advertised in `0x002B/0`.
    pub fn from_catalog(catalog: ItemCatalog) -> Result<Self, ServerError> {
        let base_full_types: Vec<String> = catalog
            .iter()
            .filter(|(_, def)| def.module == "Base")
            .map(|(full_type, _)| full_type.to_owned())
            .collect();
        if base_full_types.is_empty() {
            return Err(
                ConfigError::Invalid("no Base items found under game_dir/media/scripts").into(),
            );
        }
        let registry_ids = world_dict_item_registry_ids(&base_full_types)?;
        let ordered_shorts = world_dict_ordered_short_names(&registry_ids)?;
        let id_to_full_type = ordered_shorts
            .into_iter()
            .map(|short| format!("Base.{short}"))
            .collect();
        Ok(Self {
            catalog,
            registry_ids,
            id_to_full_type,
        })
    }

    /// Minimal built-in catalog used by headless tests when `game_dir == None`.
    pub fn fallback_minimal() -> Result<Self, ServerError> {
        const FALLBACK_SCRIPT: &str = r#"
module Base {
    item Apple {
        ItemType = base:food,
        Weight = 0.2,
        ConditionMax = 100,
        HungerChange = -16,
        ThirstChange = -7,
        Calories = 95,
        DaysFresh = 5,
        DaysTotallyRotten = 8,
    }
    item Axe {
        ItemType = base:weapon,
        Weight = 3.0,
        ConditionMax = 100,
    }
    item Bag_DuffelBag {
        ItemType = base:container,
        Weight = 1.0,
        ConditionMax = 100,
        Capacity = 18,
        WeightReduction = 65,
        BodyLocation = base:back,
        ClothingItem = Bag_DuffelBag,
    }
    item Bandage {
        ItemType = base:normal,
        Weight = 0.1,
        ConditionMax = 100,
    }
    item BaseballBat {
        ItemType = base:weapon,
        Weight = 2.0,
        ConditionMax = 100,
    }
    item Belt2 {
        ItemType = base:clothing,
        Weight = 0.2,
        ConditionMax = 100,
        BodyLocation = base:belt,
        ClothingItem = Belt,
    }
    item BerryGeneric1 {
        ItemType = base:food,
        Weight = 0.1,
        ConditionMax = 100,
        HungerChange = -10,
        Calories = 40,
        DaysFresh = 3,
        DaysTotallyRotten = 6,
    }
    item Book {
        ItemType = base:literature,
        Weight = 0.5,
        ConditionMax = 100,
        NumberOfPages = 220,
    }
    item Hammer {
        ItemType = base:weapon,
        Weight = 1.0,
        ConditionMax = 100,
    }
    item Hat_GolfHat {
        ItemType = base:clothing,
        Weight = 0.2,
        ConditionMax = 100,
        BodyLocation = base:hat,
    }
    item MushroomGeneric5 {
        ItemType = base:food,
        Weight = 0.1,
        ConditionMax = 100,
        HungerChange = -10,
        Calories = 35,
        DaysFresh = 3,
        DaysTotallyRotten = 6,
    }
    item Shirt_CropTopTINT {
        ItemType = base:clothing,
        Weight = 0.3,
        ConditionMax = 100,
        BodyLocation = base:tanktop,
    }
    item Shirt_HawaiianTINT {
        ItemType = base:clothing,
        Weight = 0.4,
        ConditionMax = 100,
        BodyLocation = base:shortsleeveshirt,
    }
    item Shoes_Strapped {
        ItemType = base:clothing,
        Weight = 0.8,
        ConditionMax = 100,
        BodyLocation = base:shoes,
    }
    item Socks_Long {
        ItemType = base:clothing,
        Weight = 0.1,
        ConditionMax = 100,
        BodyLocation = base:socks,
    }
    item Trousers_Denim {
        ItemType = base:clothing,
        Weight = 1.0,
        ConditionMax = 100,
        BodyLocation = base:pants,
    }
    item WaterBottle {
        ItemType = base:drainable,
        Weight = 0.8,
        ConditionMax = 100,
        UseDelta = 0.1,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(FALLBACK_SCRIPT)?;
        Self::from_catalog(catalog)
    }

    #[must_use]
    pub fn catalog(&self) -> &ItemCatalog {
        &self.catalog
    }

    #[must_use]
    pub fn registry_ids(&self) -> &BTreeMap<String, i16> {
        &self.registry_ids
    }

    /// Returns the ordered short names for `connection_details` (`0x002B/0`).
    pub fn ordered_short_names(&self) -> Result<Vec<&str>, ProtocolError> {
        world_dict_ordered_short_names(&self.registry_ids)
    }

    /// Resolves `"Base.<short>"` or `"<short>"` to its `WorldDictionary` short ID.
    #[must_use]
    pub fn registry_id(&self, full_type: &str) -> Option<i16> {
        if let Some(&id) = self.registry_ids.get(full_type) {
            return Some(id);
        }
        if !full_type.contains('.') {
            return self.registry_ids.get(&format!("Base.{full_type}")).copied();
        }
        None
    }

    /// Returns `(body_location, clothing_item)` for a `WorldDictionary` short ID.
    #[must_use]
    pub fn worn_metadata(&self, registry_id: i16) -> Option<(Option<String>, Option<String>)> {
        let idx = usize::try_from(registry_id).ok()?;
        let full_type = self.id_to_full_type.get(idx)?;
        let def = self.catalog.get(full_type)?;
        Some((
            get_non_empty_prop_ci(def, "BodyLocation"),
            get_non_empty_prop_ci(def, "ClothingItem"),
        ))
    }

    /// Returns the safely clamped full condition for freshly minted items of `full_type`.
    #[must_use]
    pub fn default_condition(&self, full_type: &str) -> u16 {
        let Some(def) = self.lookup_def(full_type) else {
            return ItemRecord::DEFAULT_CONDITION;
        };
        let max_cond = def.typed_stats().condition_max.clamp(1, i32::from(u8::MAX));
        max_cond as u16
    }

    /// Builds a complete [`ItemWireSpec`] for any item in the loaded catalog.
    #[must_use]
    pub fn build_wire_spec(
        &self,
        full_type: &str,
        item_id: i32,
        condition: u16,
    ) -> Option<ItemWireSpec> {
        let def = self.lookup_def(full_type)?;
        let registry_id = *self.registry_ids.get(&def.full_type)?;
        let stats = def.typed_stats();
        let class = map_item_class(&stats.class);
        let condition_max = stats.condition_max.clamp(1, i32::from(u8::MAX));
        let clamped_condition = condition.min(condition_max as u16);

        Some(ItemWireSpec {
            item_id,
            registry_id,
            class,
            full_type: Some(def.full_type.clone()),
            condition: clamped_condition,
            condition_max,
            weight: stats.weight,
            max_ammo: stats.max_ammo,
            current_ammo: 0,
            use_delta: stats.use_delta,
            hunger_change: stats.hunger_change,
            thirst_change: stats.thirst_change,
            calories: stats.calories,
            days_fresh: stats.days_fresh,
            days_totally_rotten: stats.days_totally_rotten,
            min_damage: stats.min_damage,
            max_damage: stats.max_damage,
            max_range: stats.max_range,
            capacity: stats.capacity,
            weight_reduction: stats.weight_reduction,
            num_pages: stats.num_pages,
            body_location: stats.body_location,
            clothing_item: stats.clothing_item,
            map_id: get_non_empty_prop_ci(def, "Map"),
            world_sprite: get_non_empty_prop_ci(def, "WorldObjectSprite"),
            extra_data: None,
        })
    }

    /// Encodes a world [`ItemRecord`] into a wire [`InventoryItem`] ready for `0x007D`.
    pub fn encode_wire_item(
        &self,
        record: &ItemRecord,
    ) -> Result<Option<InventoryItem>, ProtocolError> {
        let Ok(id) = i32::try_from(record.id.0) else {
            return Ok(None);
        };
        if id <= 0 || id >= STARTER_ITEM_BASE {
            return Ok(None);
        }
        let Some(spec) = self.build_wire_spec(&record.full_type, id, record.condition) else {
            return Ok(None);
        };
        Ok(Some(InventoryItem::from_wire_spec(&spec)?))
    }

    fn lookup_def(&self, full_type: &str) -> Option<&ItemDef> {
        if let Some(def) = self.catalog.get(full_type) {
            return Some(def);
        }
        if !full_type.contains('.') {
            return self.catalog.get(&format!("Base.{full_type}"));
        }
        None
    }
}

fn map_item_class(class: &ItemClass) -> WireItemClass {
    match class {
        ItemClass::Normal | ItemClass::Other(_) => WireItemClass::Normal,
        ItemClass::Weapon => WireItemClass::Weapon,
        ItemClass::WeaponPart => WireItemClass::WeaponPart,
        ItemClass::Food => WireItemClass::Food,
        ItemClass::Clothing => WireItemClass::Clothing,
        ItemClass::Drainable => WireItemClass::Drainable,
        ItemClass::Literature => WireItemClass::Literature,
        ItemClass::Container => WireItemClass::Container,
        ItemClass::Key => WireItemClass::Key,
        ItemClass::KeyRing => WireItemClass::KeyRing,
        ItemClass::AlarmClock => WireItemClass::AlarmClock,
        ItemClass::AlarmClockClothing => WireItemClass::AlarmClockClothing,
        ItemClass::Radio => WireItemClass::Radio,
        ItemClass::Moveable => WireItemClass::Moveable,
        ItemClass::Map => WireItemClass::Map,
        ItemClass::Animal => WireItemClass::Animal,
    }
}

fn get_non_empty_prop_ci(def: &ItemDef, key: &str) -> Option<String> {
    if let Some(val) = def.properties.get(key) {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    def.properties
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use knox_core::OnlineId;
    use knox_protocol::packets::{AddInventoryItemToContainerPacket, ContainerId};

    use super::*;
    use crate::world::{ContainerKey, ItemId};

    #[test]
    fn encodes_synthetic_items_covering_every_vanilla_item_class() {
        let script = r#"
module Base {
    item TestNormal { ItemType = base:normal, Weight = 0.5, ConditionMax = 10, }
    item TestWeapon { ItemType = base:weapon, Weight = 2.0, ConditionMax = 15, MinDamage = 0.6, MaxDamage = 1.2, MaxRange = 1.3, }
    item TestWeaponPart { ItemType = base:weaponpart, Weight = 0.3, ConditionMax = 10, }
    item TestFood { ItemType = base:food, Weight = 0.2, HungerChange = -20, ThirstChange = -5, Calories = 180, DaysFresh = 4, DaysTotallyRotten = 9, }
    item TestClothing { ItemType = base:clothing, Weight = 0.6, BodyLocation = base:jacket, ClothingItem = Jacket_Black, }
    item TestDrainable { ItemType = base:drainable, Weight = 0.8, UseDelta = 0.125, }
    item TestLiterature { ItemType = base:literature, Weight = 0.5, NumberOfPages = 220, }
    item TestContainer { ItemType = base:container, Weight = 1.2, Capacity = 18, WeightReduction = 65, BodyLocation = base:back, ClothingItem = Bag_Hiking, }
    item TestKey { ItemType = base:key, Weight = 0.05, }
    item TestKeyRing { ItemType = base:keyring, Weight = 0.1, Capacity = 1, WeightReduction = 85, }
    item TestAlarmClock { ItemType = base:alarmclock, Weight = 0.5, }
    item TestAlarmClockClothing { ItemType = base:alarmclockclothing, Weight = 0.1, BodyLocation = base:leftwrist, ClothingItem = Watch_Black, }
    item TestRadio { ItemType = base:radio, Weight = 1.5, WorldObjectSprite = appliances_radio_01_8, UseDelta = 0.00015, }
    item TestMoveable { ItemType = base:moveable, Weight = 5.0, WorldObjectSprite = appliances_television_01_4, }
    item TestMap { ItemType = base:map, Weight = 0.1, Map = MuldraughMap, }
    item TestAnimal { ItemType = base:animal, Weight = 2.5, }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();
        let factory = ItemFactory::from_catalog(catalog).unwrap();
        assert_eq!(factory.registry_ids().len(), 16);

        for (next_id, (full_type, _)) in (1u64..).zip(factory.catalog().iter()) {
            let cond = factory.default_condition(full_type);
            let record = ItemRecord {
                id: ItemId(next_id),
                full_type: full_type.to_owned(),
                condition: cond,
                location: ContainerKey::PlayerInventory(OnlineId(0)),
            };
            let wire = factory.encode_wire_item(&record).unwrap().unwrap();
            let packet = AddInventoryItemToContainerPacket {
                container: Some(ContainerId::PlayerInventory(0)),
                items: vec![wire],
            };
            let frame = packet.encode().unwrap();
            let decoded = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
            assert_eq!(decoded, packet, "failed 0x007D roundtrip for {full_type}");
        }
    }
}
