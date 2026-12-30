//! Strongly-typed Build 42.23.0 item classification and property extraction.

use std::collections::BTreeMap;
use std::fmt;

use crate::catalog::{ItemDef, get_prop_ci};

/// Canonical item class covering every `ItemType` present in Project Zomboid Build 42.23.0.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ItemClass {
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
    Other(String),
}

impl ItemClass {
    /// Classifies a raw script `ItemType` / `Type` value (supporting Build 42 `base:*` prefixes
    /// and legacy unprefixed names case-insensitively).
    #[must_use]
    pub fn from_item_type(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::Normal;
        }
        let unprefixed = match trimmed.get(..5) {
            Some(prefix) if prefix.eq_ignore_ascii_case("base:") => &trimmed[5..],
            _ => trimmed,
        };
        match unprefixed.to_ascii_lowercase().as_str() {
            "normal" => Self::Normal,
            "weapon" => Self::Weapon,
            "weaponpart" => Self::WeaponPart,
            "food" => Self::Food,
            "clothing" => Self::Clothing,
            "drainable" => Self::Drainable,
            "literature" => Self::Literature,
            "container" => Self::Container,
            "key" => Self::Key,
            "keyring" => Self::KeyRing,
            "alarmclock" => Self::AlarmClock,
            "alarmclockclothing" => Self::AlarmClockClothing,
            "radio" => Self::Radio,
            "moveable" => Self::Moveable,
            "map" => Self::Map,
            "animal" => Self::Animal,
            _ => Self::Other(trimmed.to_owned()),
        }
    }

    /// Returns the canonical class label without the `Other(...)` wrapper.
    #[must_use]
    pub fn canonical_name(&self) -> &str {
        match self {
            Self::Normal => "Normal",
            Self::Weapon => "Weapon",
            Self::WeaponPart => "WeaponPart",
            Self::Food => "Food",
            Self::Clothing => "Clothing",
            Self::Drainable => "Drainable",
            Self::Literature => "Literature",
            Self::Container => "Container",
            Self::Key => "Key",
            Self::KeyRing => "KeyRing",
            Self::AlarmClock => "AlarmClock",
            Self::AlarmClockClothing => "AlarmClockClothing",
            Self::Radio => "Radio",
            Self::Moveable => "Moveable",
            Self::Map => "Map",
            Self::Animal => "Animal",
            Self::Other(other) => other.as_str(),
        }
    }

    /// Returns the key used in `ItemCatalog::class_histogram`, wrapping unknown types as
    /// `Other(<raw>)`.
    #[must_use]
    pub fn histogram_key(&self) -> String {
        match self {
            Self::Other(other) => format!("Other({other})"),
            _ => self.canonical_name().to_owned(),
        }
    }
}

impl fmt::Display for ItemClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.histogram_key())
    }
}

/// Typed, safely parsed stats extracted from an `ItemDef`'s property map.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemTypedStats {
    pub class: ItemClass,
    pub weight: f32,
    pub condition_max: i32,
    pub max_ammo: i32,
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
    pub display_category: Option<String>,
}

impl ItemTypedStats {
    /// Extracts strongly-typed stats from `def`, falling back safely to defaults on missing,
    /// non-finite, or malformed property values.
    #[must_use]
    pub fn from_item_def(def: &ItemDef) -> Self {
        let props = &def.properties;
        let class = def
            .item_type
            .as_deref()
            .map_or(ItemClass::Normal, ItemClass::from_item_type);
        let weight = def
            .weight
            .filter(|w| w.is_finite())
            .unwrap_or_else(|| parse_f32_prop(props, "Weight", 1.0));
        let num_pages = if get_prop_ci(props, "NumberOfPages").is_some() {
            parse_i32_prop(props, "NumberOfPages", 0)
        } else {
            parse_i32_prop(props, "NumPages", 0)
        };

        Self {
            class,
            weight,
            condition_max: parse_i32_prop(props, "ConditionMax", 10),
            max_ammo: parse_i32_prop(props, "MaxAmmo", 0),
            use_delta: parse_f32_prop(props, "UseDelta", 0.0),
            hunger_change: parse_f32_prop(props, "HungerChange", 0.0),
            thirst_change: parse_f32_prop(props, "ThirstChange", 0.0),
            calories: parse_f32_prop(props, "Calories", 0.0),
            days_fresh: parse_i32_prop(props, "DaysFresh", 0),
            days_totally_rotten: parse_i32_prop(props, "DaysTotallyRotten", 0),
            min_damage: parse_f32_prop(props, "MinDamage", 0.0),
            max_damage: parse_f32_prop(props, "MaxDamage", 0.0),
            max_range: parse_f32_prop(props, "MaxRange", 0.0),
            capacity: parse_i32_prop(props, "Capacity", 0),
            weight_reduction: parse_i32_prop(props, "WeightReduction", 0),
            num_pages,
            body_location: get_non_empty_prop_ci(props, "BodyLocation"),
            clothing_item: get_non_empty_prop_ci(props, "ClothingItem"),
            display_category: get_non_empty_prop_ci(props, "DisplayCategory"),
        }
    }
}

fn parse_f32_prop(props: &BTreeMap<String, String>, key: &str, default: f32) -> f32 {
    get_prop_ci(props, key)
        .and_then(|raw| raw.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn parse_i32_prop(props: &BTreeMap<String, String>, key: &str, default: i32) -> i32 {
    let Some(raw) = get_prop_ci(props, key).map(str::trim) else {
        return default;
    };
    if let Ok(int_val) = raw.parse::<i32>() {
        return int_val;
    }
    raw.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(v))
        .map_or(default, |v| v.trunc() as i32)
}

fn get_non_empty_prop_ci(props: &BTreeMap<String, String>, key: &str) -> Option<String> {
    get_prop_ci(props, key)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::ItemCatalog;

    #[test]
    fn maps_every_vanilla_item_class_and_custom_fallback() {
        let cases = [
            ("base:normal", ItemClass::Normal, "Normal"),
            ("Normal", ItemClass::Normal, "Normal"),
            ("", ItemClass::Normal, "Normal"),
            ("base:weapon", ItemClass::Weapon, "Weapon"),
            ("BASE:WeaponPart", ItemClass::WeaponPart, "WeaponPart"),
            ("food", ItemClass::Food, "Food"),
            ("base:clothing", ItemClass::Clothing, "Clothing"),
            ("base:drainable", ItemClass::Drainable, "Drainable"),
            ("base:literature", ItemClass::Literature, "Literature"),
            ("base:container", ItemClass::Container, "Container"),
            ("base:key", ItemClass::Key, "Key"),
            ("base:keyring", ItemClass::KeyRing, "KeyRing"),
            ("base:alarmclock", ItemClass::AlarmClock, "AlarmClock"),
            (
                "base:alarmclockclothing",
                ItemClass::AlarmClockClothing,
                "AlarmClockClothing",
            ),
            ("base:radio", ItemClass::Radio, "Radio"),
            ("base:moveable", ItemClass::Moveable, "Moveable"),
            ("base:map", ItemClass::Map, "Map"),
            ("base:animal", ItemClass::Animal, "Animal"),
        ];

        for (raw, expected, label) in cases {
            let parsed = ItemClass::from_item_type(raw);
            assert_eq!(parsed, expected, "raw={raw:?}");
            assert_eq!(parsed.canonical_name(), label);
            assert_eq!(parsed.histogram_key(), label);
            assert_eq!(parsed.to_string(), label);
        }

        let custom = ItemClass::from_item_type(" CustomModType ");
        assert_eq!(custom, ItemClass::Other("CustomModType".to_owned()));
        assert_eq!(custom.canonical_name(), "CustomModType");
        assert_eq!(custom.histogram_key(), "Other(CustomModType)");
        assert_eq!(custom.to_string(), "Other(CustomModType)");
    }

    #[test]
    fn extracts_typed_stats_for_multiple_item_classes() {
        let script = r#"
module Base {
    item Crowbar {
        ItemType = base:weapon,
        Weight = 2.0,
        ConditionMax = 15,
        MinDamage = 0.6,
        MaxDamage = 1.15,
        MaxRange = 1.25,
        MaxAmmo = 0,
        DisplayCategory = ToolWeapon,
    }
    item Chocolate {
        ItemType = base:food,
        Weight = 0.2,
        HungerChange = -20.0,
        ThirstChange = 5.0,
        Calories = 850.0,
        DaysFresh = 30,
        DaysTotallyRotten = 60,
    }
    item Bleacher {
        ItemType = base:drainable,
        Weight = 1.0,
        UseDelta = 0.125,
    }
    item Backpack {
        ItemType = base:container,
        Weight = 1.5,
        Capacity = 18,
        WeightReduction = 65,
    }
    item SkillBook {
        ItemType = base:literature,
        Weight = 1.0,
        NumberOfPages = 220,
    }
    item LegacyPamphlet {
        ItemType = Literature,
        NumPages = 16,
    }
    item Jacket {
        ItemType = base:clothing,
        BodyLocation = base:jacket,
        ClothingItem = Jacket_Black,
        DisplayCategory = Clothing,
    }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();

        let crowbar = catalog.get("Base.Crowbar").unwrap().typed_stats();
        assert_eq!(crowbar.class, ItemClass::Weapon);
        assert_eq!(crowbar.weight, 2.0);
        assert_eq!(crowbar.condition_max, 15);
        assert_eq!(crowbar.min_damage, 0.6);
        assert_eq!(crowbar.max_damage, 1.15);
        assert_eq!(crowbar.max_range, 1.25);
        assert_eq!(crowbar.display_category.as_deref(), Some("ToolWeapon"));

        let choc = catalog.get("Base.Chocolate").unwrap().typed_stats();
        assert_eq!(choc.class, ItemClass::Food);
        assert_eq!(choc.hunger_change, -20.0);
        assert_eq!(choc.thirst_change, 5.0);
        assert_eq!(choc.calories, 850.0);
        assert_eq!(choc.days_fresh, 30);
        assert_eq!(choc.days_totally_rotten, 60);

        let drain = catalog.get("Base.Bleacher").unwrap().typed_stats();
        assert_eq!(drain.class, ItemClass::Drainable);
        assert_eq!(drain.use_delta, 0.125);

        let bag = catalog.get("Base.Backpack").unwrap().typed_stats();
        assert_eq!(bag.class, ItemClass::Container);
        assert_eq!(bag.capacity, 18);
        assert_eq!(bag.weight_reduction, 65);

        let book = catalog.get("Base.SkillBook").unwrap().typed_stats();
        assert_eq!(book.class, ItemClass::Literature);
        assert_eq!(book.num_pages, 220);

        let pamphlet = catalog.get("Base.LegacyPamphlet").unwrap().typed_stats();
        assert_eq!(pamphlet.num_pages, 16);

        let jacket = catalog.get("Base.Jacket").unwrap().typed_stats();
        assert_eq!(jacket.class, ItemClass::Clothing);
        assert_eq!(jacket.body_location.as_deref(), Some("base:jacket"));
        assert_eq!(jacket.clothing_item.as_deref(), Some("Jacket_Black"));
        assert_eq!(jacket.display_category.as_deref(), Some("Clothing"));
    }

    #[test]
    fn handles_malformed_and_non_finite_properties_with_safe_defaults() {
        let mut props = BTreeMap::new();
        props.insert("Weight".to_owned(), "NaN".to_owned());
        props.insert("ConditionMax".to_owned(), "99999999999999999".to_owned());
        props.insert("MaxAmmo".to_owned(), "not_a_number".to_owned());
        props.insert("UseDelta".to_owned(), "inf".to_owned());
        props.insert("DaysFresh".to_owned(), "3.7".to_owned());
        props.insert("Capacity".to_owned(), "-inf".to_owned());
        props.insert("BodyLocation".to_owned(), "   ".to_owned());
        props.insert("ClothingItem".to_owned(), String::new());

        let def = ItemDef {
            full_type: "Mod.Weird".to_owned(),
            module: "Mod".to_owned(),
            short_name: "Weird".to_owned(),
            display_name: None,
            item_type: None,
            weight: Some(f32::INFINITY),
            properties: props,
        };

        let stats = def.typed_stats();
        assert_eq!(stats.class, ItemClass::Normal);
        assert_eq!(stats.weight, 1.0);
        assert_eq!(stats.condition_max, 10);
        assert_eq!(stats.max_ammo, 0);
        assert_eq!(stats.use_delta, 0.0);
        assert_eq!(stats.days_fresh, 3);
        assert_eq!(stats.capacity, 0);
        assert_eq!(stats.body_location, None);
        assert_eq!(stats.clothing_item, None);
    }

    #[test]
    fn catalog_histogram_and_sorted_full_types_are_deterministic() {
        let script = r#"
module Base {
    item Zebra { ItemType = base:normal }
    item Apple { ItemType = base:food }
    item Banana { ItemType = base:food }
    item Mystery { ItemType = mod:gadget }
}
module Alpha {
    item Axe { ItemType = base:weapon }
}
"#;
        let mut catalog = ItemCatalog::new();
        catalog.ingest_script_str(script).unwrap();

        let hist = catalog.class_histogram();
        assert_eq!(hist.get("Normal"), Some(&1));
        assert_eq!(hist.get("Food"), Some(&2));
        assert_eq!(hist.get("Weapon"), Some(&1));
        assert_eq!(hist.get("Other(mod:gadget)"), Some(&1));
        assert_eq!(hist.len(), 4);

        let sorted = catalog.sorted_full_types();
        assert_eq!(
            sorted,
            vec![
                "Alpha.Axe",
                "Base.Apple",
                "Base.Banana",
                "Base.Mystery",
                "Base.Zebra"
            ]
        );
    }
}
