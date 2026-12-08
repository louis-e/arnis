//! The oldest Minecraft Java version a world is written for. Chunks are in 1.21.1's format
//! either way; the target decides level.dat, blocks newer than it and how displays name models.

use fastnbt::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, clap::ValueEnum)]
pub enum JavaVersion {
    /// 1.21.1, the version most mod loaders and modpacks are on.
    #[value(name = "1.21.1")]
    V1_21_1,
    /// 1.21.4 and every later version.
    #[default]
    #[value(name = "1.21.4")]
    V1_21_4,
}

impl JavaVersion {
    pub fn name(self) -> &'static str {
        match self {
            Self::V1_21_1 => "1.21.1",
            Self::V1_21_4 => "1.21.4",
        }
    }

    #[cfg_attr(not(any(feature = "gui", test)), allow(dead_code))]
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim() {
            "1.21.1" => Self::V1_21_1,
            _ => Self::V1_21_4,
        }
    }

    /// Whether an item takes its model from the `minecraft:item_model` component, which
    /// 1.21.4 resolves through `assets/<ns>/items/`.
    pub fn item_models(self) -> bool {
        self != Self::V1_21_1
    }

    pub fn data_version(self) -> i32 {
        match self {
            Self::V1_21_1 => 3955,
            Self::V1_21_4 => 4189,
        }
    }

    pub fn data_pack_format(self) -> u32 {
        match self {
            Self::V1_21_1 => 48,
            Self::V1_21_4 => 61,
        }
    }

    pub fn resource_pack_format(self) -> u32 {
        match self {
            Self::V1_21_1 => 34,
            Self::V1_21_4 => 46,
        }
    }
}

static TARGET: AtomicU8 = AtomicU8::new(0);

/// Set once per run, before anything is written.
pub fn set_target(version: JavaVersion) {
    let v = match version {
        JavaVersion::V1_21_4 => 0,
        JavaVersion::V1_21_1 => 1,
    };
    TARGET.store(v, Ordering::Relaxed);
}

pub fn target() -> JavaVersion {
    match TARGET.load(Ordering::Relaxed) {
        1 => JavaVersion::V1_21_1,
        _ => JavaVersion::V1_21_4,
    }
}

/// The 1.21.1 block that stands in for one added after it, both bare names with the same
/// properties.
pub fn block_before_1_21_4(name: &str) -> Option<&'static str> {
    match name {
        // The palest planks 1.21.1 has.
        "pale_oak_trapdoor" => Some("birch_trapdoor"),
        "pale_oak_fence" => Some("birch_fence"),
        _ => None,
    }
}

/// A block's bare name as the target saves it.
#[inline]
pub fn block_name(name: &str) -> &str {
    if target().item_models() {
        return name;
    }
    block_before_1_21_4(name).unwrap_or(name)
}

/// The 1.21.1 id of an attribute 1.21.2 renamed, both without `minecraft:`.
pub fn attribute_before_1_21_2(name: &str) -> Option<&'static str> {
    Some(match name {
        "armor" => "generic.armor",
        "armor_toughness" => "generic.armor_toughness",
        "attack_damage" => "generic.attack_damage",
        "attack_knockback" => "generic.attack_knockback",
        "attack_speed" => "generic.attack_speed",
        "burning_time" => "generic.burning_time",
        "explosion_knockback_resistance" => "generic.explosion_knockback_resistance",
        "fall_damage_multiplier" => "generic.fall_damage_multiplier",
        "flying_speed" => "generic.flying_speed",
        "follow_range" => "generic.follow_range",
        "gravity" => "generic.gravity",
        "jump_strength" => "generic.jump_strength",
        "knockback_resistance" => "generic.knockback_resistance",
        "luck" => "generic.luck",
        "max_absorption" => "generic.max_absorption",
        "max_health" => "generic.max_health",
        "movement_efficiency" => "generic.movement_efficiency",
        "movement_speed" => "generic.movement_speed",
        "oxygen_bonus" => "generic.oxygen_bonus",
        "safe_fall_distance" => "generic.safe_fall_distance",
        "scale" => "generic.scale",
        "step_height" => "generic.step_height",
        "water_movement_efficiency" => "generic.water_movement_efficiency",
        "block_break_speed" => "player.block_break_speed",
        "block_interaction_range" => "player.block_interaction_range",
        "entity_interaction_range" => "player.entity_interaction_range",
        "mining_efficiency" => "player.mining_efficiency",
        "sneaking_speed" => "player.sneaking_speed",
        "submerged_mining_speed" => "player.submerged_mining_speed",
        "sweeping_damage_ratio" => "player.sweeping_damage_ratio",
        "spawn_reinforcements" => "zombie.spawn_reinforcements",
        _ => return None,
    })
}

/// Well clear of the small numbers packs tend to use, and exact as the float 1.21.4 makes
/// of it when it upgrades the world.
pub const FIRST_MODEL_NUMBER: i32 = 7_340_001;

/// The `custom_model_data` each item model id gets where the target has no `item_model`
/// component. The resource pack draws each number as that model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelNumbers {
    by_id: HashMap<String, i32>,
    next: i32,
}

impl ModelNumbers {
    /// Numbered in sorted order, so the same ids always get the same numbers.
    pub fn new(ids: impl IntoIterator<Item = String>) -> Self {
        let mut ids: Vec<String> = ids.into_iter().collect();
        ids.sort();
        ids.dedup();
        let mut out = Self {
            by_id: HashMap::new(),
            next: FIRST_MODEL_NUMBER,
        };
        for id in ids {
            out.number(&id);
        }
        out
    }

    pub fn get(&self, id: &str) -> Option<i32> {
        self.by_id.get(id).copied()
    }

    /// The id's number, given the next free one if it has none yet.
    pub fn number(&mut self, id: &str) -> i32 {
        if let Some(n) = self.get(id) {
            return n;
        }
        let n = self.next.max(FIRST_MODEL_NUMBER);
        self.next = n + 1;
        self.by_id.insert(id.to_string(), n);
        n
    }
}

static MODEL_NUMBERS: Mutex<Option<ModelNumbers>> = Mutex::new(None);

/// Set at the start of each run: `None` where the target has item models.
pub fn set_model_numbers(numbers: Option<ModelNumbers>) {
    *MODEL_NUMBERS.lock().unwrap_or_else(|e| e.into_inner()) = numbers;
}

/// The numbers so far, including any the world's entities took on the way.
pub fn model_numbers() -> ModelNumbers {
    MODEL_NUMBERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

fn model_number(id: &str) -> i32 {
    MODEL_NUMBERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(ModelNumbers::default)
        .number(id)
}

/// Swaps every `minecraft:item_model` in an entity or block entity, its passengers and the
/// items it holds, for the `custom_model_data` the target draws it by.
pub fn number_item_models(value: &mut Value, number: &mut impl FnMut(&str) -> i32) {
    match value {
        Value::Compound(map) => {
            if let Some(Value::Compound(components)) = map.get_mut("components") {
                if let Some(Value::String(id)) = components.remove("minecraft:item_model") {
                    components.insert(
                        "minecraft:custom_model_data".to_string(),
                        Value::Int(number(&id)),
                    );
                }
            }
            for v in map.values_mut() {
                number_item_models(v, number);
            }
        }
        Value::List(list) => {
            for v in list {
                number_item_models(v, number);
            }
        }
        _ => {}
    }
}

/// `number_item_models` for the target and the run's numbers; a no-op where the target has
/// item models.
pub fn number_item_models_for_target(value: &mut Value) {
    if target().item_models() {
        return;
    }
    number_item_models(value, &mut model_number);
}

/// Stamps a level.dat (its root compound) as last played in `version`, which keeps the game
/// from asking about a downgrade and from upgrading what it reads. Attribute ids 1.21.1
/// does not know go too.
pub fn stamp_level_dat(root: &mut HashMap<String, Value>, version: JavaVersion) {
    let Some(Value::Compound(data)) = root.get_mut("Data") else {
        return;
    };
    let dv = Value::Int(version.data_version());
    data.insert("DataVersion".to_string(), dv.clone());
    data.insert(
        "Version".to_string(),
        Value::Compound(HashMap::from([
            ("Id".to_string(), dv.clone()),
            (
                "Name".to_string(),
                Value::String(version.name().to_string()),
            ),
            ("Series".to_string(), Value::String("main".to_string())),
            ("Snapshot".to_string(), Value::Byte(0)),
        ])),
    );
    let Some(Value::Compound(player)) = data.get_mut("Player") else {
        return;
    };
    player.insert("DataVersion".to_string(), dv);
    if version.item_models() {
        return;
    }
    if let Some(Value::List(attributes)) = player.get_mut("attributes") {
        attributes.retain_mut(|a| {
            let Value::Compound(a) = a else { return false };
            let Some(Value::String(id)) = a.get("id") else {
                return false;
            };
            let bare = id.strip_prefix("minecraft:").unwrap_or(id);
            let Some(old) = attribute_before_1_21_2(bare) else {
                return false;
            };
            a.insert("id".to_string(), Value::String(format!("minecraft:{old}")));
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_parsing_agree() {
        for v in [JavaVersion::V1_21_1, JavaVersion::V1_21_4] {
            assert_eq!(JavaVersion::from_str_lossy(v.name()), v);
            use clap::ValueEnum;
            assert_eq!(v.to_possible_value().unwrap().get_name(), v.name());
        }
        assert_eq!(JavaVersion::from_str_lossy(""), JavaVersion::V1_21_4);
        assert_eq!(JavaVersion::default(), JavaVersion::V1_21_4);
    }

    fn fixture() -> serde_json::Value {
        serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/java_1_21_1.json"
        )))
        .unwrap()
    }

    #[test]
    fn every_block_arnis_writes_for_1_21_1_is_one_it_has() {
        use crate::block_definitions::Block;
        let fixture = fixture();
        let blocks = fixture["blocks"].as_object().unwrap();
        let mut stand_ins = 0;
        for id in 0..=u16::MAX {
            let block = Block::from_raw_id(id);
            let Some(name) = block.try_name() else {
                continue;
            };
            let saved = block_before_1_21_4(name).unwrap_or(name);
            assert!(blocks.contains_key(saved), "{name} is not in 1.21.1");
            if saved != name {
                stand_ins += 1;
                // The same properties as the oak block of that shape, which pale oak shares.
                let keys = |b: &str| {
                    let mut k: Vec<String> =
                        blocks[b].as_object().unwrap().keys().cloned().collect();
                    k.sort();
                    k
                };
                assert_eq!(
                    keys(saved),
                    keys(&name.replace("pale_oak", "oak")),
                    "{name}"
                );
            }
        }
        assert_eq!(stand_ins, 2);
    }

    #[test]
    fn every_renamed_attribute_maps_back_to_its_1_21_1_id() {
        let fixture = fixture();
        for old in fixture["attributes"].as_array().unwrap() {
            let old = old.as_str().unwrap();
            let new = old.split_once('.').map_or(old, |(_, n)| n);
            assert_eq!(attribute_before_1_21_2(new), Some(old), "{old}");
        }
        assert_eq!(attribute_before_1_21_2("tempt_range"), None);
    }

    #[test]
    fn numbers_are_stable_and_new_ids_come_after() {
        let a = ModelNumbers::new(["b".to_string(), "a".to_string(), "a".to_string()]);
        assert_eq!(a.get("a"), Some(FIRST_MODEL_NUMBER));
        assert_eq!(a.get("b"), Some(FIRST_MODEL_NUMBER + 1));
        let mut b = a.clone();
        assert_eq!(b.number("c"), FIRST_MODEL_NUMBER + 2);
        assert_eq!(b.number("a"), FIRST_MODEL_NUMBER);
        let mut empty = ModelNumbers::default();
        assert_eq!(empty.number("x"), FIRST_MODEL_NUMBER);
        // Exact as a float.
        assert_eq!(
            (FIRST_MODEL_NUMBER + 100_000) as f32 as i32,
            FIRST_MODEL_NUMBER + 100_000
        );
    }

    #[test]
    fn item_models_turn_into_numbers_in_passengers_too() {
        let item = |m: &str| {
            Value::Compound(HashMap::from([
                ("id".to_string(), Value::String("minecraft:stone".into())),
                (
                    "components".to_string(),
                    Value::Compound(HashMap::from([(
                        "minecraft:item_model".to_string(),
                        Value::String(m.into()),
                    )])),
                ),
            ]))
        };
        let mut entity = Value::Compound(HashMap::from([
            ("item".to_string(), item("arnis:vehicle/a")),
            (
                "Passengers".to_string(),
                Value::List(vec![Value::Compound(HashMap::from([(
                    "item".to_string(),
                    item("arnis:vehicle/b"),
                )]))]),
            ),
        ]));
        let mut numbers = ModelNumbers::new(["arnis:vehicle/a".to_string()]);
        number_item_models(&mut entity, &mut |id| numbers.number(id));
        let text = format!("{entity:?}");
        assert!(!text.contains("item_model"), "{text}");
        assert!(
            text.contains(&format!("Int({FIRST_MODEL_NUMBER})")),
            "{text}"
        );
        assert!(
            text.contains(&format!("Int({})", FIRST_MODEL_NUMBER + 1)),
            "{text}"
        );
    }

    #[test]
    fn a_stamp_names_the_version_and_keeps_only_attributes_it_knows() {
        let attribute = |id: &str| {
            Value::Compound(HashMap::from([
                ("id".to_string(), Value::String(id.into())),
                ("base".to_string(), Value::Double(1.0)),
            ]))
        };
        let player = HashMap::from([(
            "attributes".to_string(),
            Value::List(vec![
                attribute("minecraft:movement_speed"),
                attribute("minecraft:entity_interaction_range"),
                attribute("minecraft:tempt_range"),
            ]),
        )]);
        let mut root = HashMap::from([(
            "Data".to_string(),
            Value::Compound(HashMap::from([(
                "Player".to_string(),
                Value::Compound(player),
            )])),
        )]);
        stamp_level_dat(&mut root, JavaVersion::V1_21_1);
        let text = format!("{root:?}");
        assert!(text.contains("\"1.21.1\""), "{text}");
        assert!(text.contains("minecraft:generic.movement_speed"), "{text}");
        assert!(
            text.contains("minecraft:player.entity_interaction_range"),
            "{text}"
        );
        assert!(!text.contains("tempt_range"), "{text}");
        assert_eq!(text.matches("Int(3955)").count(), 3, "{text}");
    }
}
