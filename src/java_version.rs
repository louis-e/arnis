//! The oldest Minecraft Java version a world is written for. Chunks are in 1.21.1's format
//! either way; the target decides level.dat, blocks newer than it, how displays name models
//! and, for 1.20.1, how items and banners are saved.

use crate::args::Args;
use crate::world_editor::WorldFormat;
use fastnbt::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, clap::ValueEnum)]
pub enum JavaVersion {
    /// 1.20.1, the version Forge modpacks are on.
    #[value(name = "1.20.1")]
    V1_20_1,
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
            Self::V1_20_1 => "1.20.1",
            Self::V1_21_1 => "1.21.1",
            Self::V1_21_4 => "1.21.4",
        }
    }

    #[cfg_attr(not(any(feature = "gui", test)), allow(dead_code))]
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim() {
            "1.20.1" => Self::V1_20_1,
            "1.21.1" => Self::V1_21_1,
            _ => Self::V1_21_4,
        }
    }

    /// Whether an item takes its model from the `minecraft:item_model` component, which
    /// 1.21.4 resolves through `assets/<ns>/items/`.
    pub fn item_models(self) -> bool {
        self == Self::V1_21_4
    }

    /// Whether items carry components (1.20.5 and later) rather than a `tag` and `Count`.
    pub fn item_components(self) -> bool {
        self != Self::V1_20_1
    }

    /// Whether functions take macro arguments and `/random` and `return run` work, as from
    /// 1.20.2 and 1.20.3: what moving vehicles, walkers and the 1.21.6 games are built on.
    pub fn macros(self) -> bool {
        self != Self::V1_20_1
    }

    pub fn data_version(self) -> i32 {
        match self {
            Self::V1_20_1 => 3465,
            Self::V1_21_1 => 3955,
            Self::V1_21_4 => 4189,
        }
    }

    pub fn data_pack_format(self) -> u32 {
        match self {
            Self::V1_20_1 => 15,
            Self::V1_21_1 => 48,
            Self::V1_21_4 => 61,
        }
    }

    pub fn resource_pack_format(self) -> u32 {
        match self {
            Self::V1_20_1 => 15,
            Self::V1_21_1 => 34,
            Self::V1_21_4 => 46,
        }
    }
}

static TARGET: AtomicU8 = AtomicU8::new(0);

/// Set once per run, before anything is written.
pub fn set_target(version: JavaVersion) {
    TARGET.store(code(version), Ordering::Relaxed);
}

pub fn target() -> JavaVersion {
    from_code(TARGET.load(Ordering::Relaxed))
}

fn code(version: JavaVersion) -> u8 {
    match version {
        JavaVersion::V1_21_4 => 0,
        JavaVersion::V1_21_1 => 1,
        JavaVersion::V1_20_1 => 2,
    }
}

fn from_code(code: u8) -> JavaVersion {
    match code {
        1 => JavaVersion::V1_21_1,
        2 => JavaVersion::V1_20_1,
        _ => JavaVersion::V1_21_4,
    }
}

/// The 1.21.1 block that stands in for one added after it: of the same shape and, of those, the
/// nearest in colour that neither acts, falls nor shines. Both are bare names.
pub fn block_before_1_21_4(name: &str) -> Option<&'static str> {
    Some(match name {
        // The palest wood that is not pink; quartz where it comes far nearer.
        "pale_oak_planks" => "birch_planks",
        "pale_oak_fence" => "birch_fence",
        "pale_oak_fence_gate" => "birch_fence_gate",
        "pale_oak_door" => "birch_door",
        "pale_oak_trapdoor" => "birch_trapdoor",
        "pale_oak_button" => "birch_button",
        "pale_oak_pressure_plate" => "birch_pressure_plate",
        "pale_oak_slab" => "smooth_quartz_slab",
        "pale_oak_stairs" => "smooth_quartz_stairs",
        "stripped_pale_oak_log" | "stripped_pale_oak_wood" => "quartz_pillar",
        "pale_oak_log" => "acacia_log",
        "pale_oak_wood" => "acacia_wood",
        "pale_oak_leaves" => "azalea_leaves",
        // One of a kind that does not grow on its own.
        "pale_oak_sapling" => "dark_oak_sapling",
        "potted_pale_oak_sapling" => "potted_dark_oak_sapling",
        "pale_moss_block" => "tuff",
        "pale_moss_carpet" => "moss_carpet",
        "pale_hanging_moss" => "hanging_roots",
        "closed_eyeblossom" | "open_eyeblossom" => "pink_tulip",
        "potted_closed_eyeblossom" | "potted_open_eyeblossom" => "potted_pink_tulip",
        "resin_block" => "orange_concrete",
        "resin_bricks" => "cut_red_sandstone",
        "chiseled_resin_bricks" => "chiseled_red_sandstone",
        "resin_brick_slab" => "cut_red_sandstone_slab",
        "resin_brick_stairs" => "red_sandstone_stairs",
        "resin_brick_wall" => "red_sandstone_wall",
        // The only thin one on any side that neither grows nor shines.
        "resin_clump" => "sculk_vein",
        _ => return None,
    })
}

/// The 1.20.1 block that stands in for one added after it, chosen alike.
pub fn block_before_1_20_3(name: &str) -> Option<&'static str> {
    Some(match name {
        // Renamed in 1.20.3.
        "short_grass" => "grass",
        "polished_tuff" => "tuff",
        "tuff_bricks" => "stone_bricks",
        "chiseled_tuff" | "chiseled_tuff_bricks" => "chiseled_stone_bricks",
        // No tuff has these shapes yet; stone brick is the nearest grey that has all three.
        "tuff_slab" | "polished_tuff_slab" | "tuff_brick_slab" => "stone_brick_slab",
        "tuff_stairs" | "polished_tuff_stairs" | "tuff_brick_stairs" => "stone_brick_stairs",
        "tuff_wall" | "polished_tuff_wall" | "tuff_brick_wall" => "stone_brick_wall",
        // There is no grate yet, and a bulb is drawn unlit.
        "chiseled_copper" | "copper_grate" | "copper_bulb" => "cut_copper",
        "exposed_chiseled_copper" | "exposed_copper_grate" | "exposed_copper_bulb" => {
            "exposed_cut_copper"
        }
        "weathered_chiseled_copper" | "weathered_copper_grate" | "weathered_copper_bulb" => {
            "weathered_cut_copper"
        }
        "oxidized_chiseled_copper" | "oxidized_copper_grate" | "oxidized_copper_bulb" => {
            "oxidized_cut_copper"
        }
        "waxed_chiseled_copper" | "waxed_copper_grate" | "waxed_copper_bulb" => "waxed_cut_copper",
        "waxed_exposed_chiseled_copper"
        | "waxed_exposed_copper_grate"
        | "waxed_exposed_copper_bulb" => "waxed_exposed_cut_copper",
        "waxed_weathered_chiseled_copper"
        | "waxed_weathered_copper_grate"
        | "waxed_weathered_copper_bulb" => "waxed_weathered_cut_copper",
        "waxed_oxidized_chiseled_copper"
        | "waxed_oxidized_copper_grate"
        | "waxed_oxidized_copper_bulb" => "waxed_oxidized_cut_copper",
        // Wooden ones, which open by hand as copper does.
        "copper_door"
        | "waxed_copper_door"
        | "exposed_copper_door"
        | "waxed_exposed_copper_door" => "jungle_door",
        "weathered_copper_door"
        | "waxed_weathered_copper_door"
        | "oxidized_copper_door"
        | "waxed_oxidized_copper_door" => "warped_door",
        "copper_trapdoor"
        | "waxed_copper_trapdoor"
        | "exposed_copper_trapdoor"
        | "waxed_exposed_copper_trapdoor" => "jungle_trapdoor",
        "weathered_copper_trapdoor"
        | "waxed_weathered_copper_trapdoor"
        | "oxidized_copper_trapdoor"
        | "waxed_oxidized_copper_trapdoor" => "warped_trapdoor",
        // A post, half a block taller.
        "heavy_core" => "cobbled_deepslate_wall",
        _ => return block_before_1_21_4(name),
    })
}

/// Every state of a stand-in, by the end of its name; those of no such name have none.
const STAND_IN_STATES: [(&str, &[&str]); 17] = [
    ("_stairs", &["facing", "half", "shape", "waterlogged"]),
    ("_slab", &["type", "waterlogged"]),
    (
        "_wall",
        &["east", "north", "south", "up", "waterlogged", "west"],
    ),
    ("_fence", &["east", "north", "south", "waterlogged", "west"]),
    ("_fence_gate", &["facing", "in_wall", "open", "powered"]),
    ("_door", &["facing", "half", "hinge", "open", "powered"]),
    (
        "_trapdoor",
        &["facing", "half", "open", "powered", "waterlogged"],
    ),
    ("_button", &["face", "facing", "powered"]),
    ("_pressure_plate", &["powered"]),
    ("_log", &["axis"]),
    ("_wood", &["axis"]),
    ("_pillar", &["axis"]),
    ("_leaves", &["distance", "persistent", "waterlogged"]),
    ("dark_oak_sapling", &["stage"]),
    ("potted_dark_oak_sapling", &[]),
    ("hanging_roots", &["waterlogged"]),
    (
        "sculk_vein",
        &[
            "down",
            "east",
            "north",
            "south",
            "up",
            "waterlogged",
            "west",
        ],
    ),
];

/// A block's bare name and states as `version` saves them; a stand-in keeps those it has too.
pub fn saved_block(
    name: &str,
    states: Option<Value>,
    version: JavaVersion,
) -> (&str, Option<Value>) {
    let saved = block_name_for(name, version);
    if saved == name {
        return (name, states);
    }
    let shape = STAND_IN_STATES
        .iter()
        .filter(|(end, _)| saved.ends_with(end))
        .max_by_key(|(end, _)| end.len());
    let has = shape.map_or(&[][..], |(_, has)| has);
    let kept = states.and_then(|states| match states {
        Value::Compound(mut states) => {
            states.retain(|state, _| has.contains(&state.as_str()));
            (!states.is_empty()).then_some(Value::Compound(states))
        }
        _ => None,
    });
    (saved, kept)
}

/// How many of these kinds of block `version` lacks; a rename is no lack.
pub fn kinds_replaced<'a>(names: impl Iterator<Item = &'a str>, version: JavaVersion) -> usize {
    let lacking = names.filter(|&name| ![name, "grass"].contains(&block_name_for(name, version)));
    lacking.collect::<std::collections::HashSet<_>>().len()
}

/// A block's bare name as `version` saves it.
pub fn block_name_for(name: &str, version: JavaVersion) -> &str {
    match version {
        JavaVersion::V1_21_4 => name,
        JavaVersion::V1_21_1 => block_before_1_21_4(name).unwrap_or(name),
        JavaVersion::V1_20_1 => block_before_1_20_3(name).unwrap_or(name),
    }
}

/// The Java version a world is written for; the other formats have no older one.
pub fn of_world(format: WorldFormat, args: &Args) -> JavaVersion {
    match format {
        WorldFormat::JavaAnvil => args.mc_version,
        _ => JavaVersion::default(),
    }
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

/// The attributes 1.20.1 has, by their ids then.
const ATTRIBUTES_1_20_1: &[&str] = &[
    "generic.armor",
    "generic.armor_toughness",
    "generic.attack_damage",
    "generic.attack_knockback",
    "generic.attack_speed",
    "generic.flying_speed",
    "generic.follow_range",
    "generic.knockback_resistance",
    "generic.luck",
    "generic.max_health",
    "generic.movement_speed",
    "horse.jump_strength",
    "zombie.spawn_reinforcements",
];

/// The short code 1.20.1 saves a banner pattern by, from its id without `minecraft:`.
fn banner_pattern_code(pattern: &str) -> Option<&'static str> {
    Some(match pattern {
        "base" => "b",
        "square_bottom_left" => "bl",
        "square_bottom_right" => "br",
        "square_top_left" => "tl",
        "square_top_right" => "tr",
        "stripe_bottom" => "bs",
        "stripe_top" => "ts",
        "stripe_left" => "ls",
        "stripe_right" => "rs",
        "stripe_center" => "cs",
        "stripe_middle" => "ms",
        "stripe_downright" => "drs",
        "stripe_downleft" => "dls",
        "small_stripes" => "ss",
        "cross" => "cr",
        "straight_cross" => "sc",
        "triangle_bottom" => "bt",
        "triangle_top" => "tt",
        "triangles_bottom" => "bts",
        "triangles_top" => "tts",
        "diagonal_left" => "ld",
        "diagonal_up_right" => "rd",
        "diagonal_up_left" => "lud",
        "diagonal_right" => "rud",
        "circle" => "mc",
        "rhombus" => "mr",
        "half_vertical" => "vh",
        "half_horizontal" => "hh",
        "half_vertical_right" => "vhr",
        "half_horizontal_bottom" => "hhb",
        "border" => "bo",
        "curly_border" => "cbo",
        "gradient" => "gra",
        "gradient_up" => "gru",
        "bricks" => "bri",
        "globe" => "glb",
        "creeper" => "cre",
        "skull" => "sku",
        "flower" => "flo",
        "mojang" => "moj",
        "piglin" => "pig",
        _ => return None,
    })
}

/// A dye colour's number in 1.20.1.
fn dye_number(colour: &str) -> Option<i32> {
    const DYES: [&str; 16] = [
        "white",
        "orange",
        "magenta",
        "light_blue",
        "yellow",
        "lime",
        "pink",
        "gray",
        "light_gray",
        "cyan",
        "purple",
        "blue",
        "brown",
        "green",
        "red",
        "black",
    ];
    DYES.iter().position(|&d| d == colour).map(|i| i as i32)
}

/// An item stack: an id with a count or components, and no position of its own.
fn is_item_stack(map: &HashMap<String, Value>) -> bool {
    matches!(map.get("id"), Some(Value::String(_)))
        && (map.contains_key("count") || map.contains_key("components"))
        && !map.contains_key("Pos")
        && !map.contains_key("x")
}

/// An item stack as 1.20.1 saves it: `Count` and a `tag` for the components it knew.
fn item_before_1_20_5(item: &mut HashMap<String, Value>) {
    if let Some(count) = item.remove("count") {
        let n = match count {
            Value::Int(n) => n,
            Value::Byte(n) => n as i32,
            _ => 1,
        };
        item.insert("Count".to_string(), Value::Byte(n.clamp(1, 127) as i8));
    }
    let mut tag = match item.remove("tag") {
        Some(Value::Compound(t)) => t,
        _ => HashMap::new(),
    };
    if let Some(Value::Compound(components)) = item.remove("components") {
        for (name, value) in components {
            match name.as_str() {
                "minecraft:map_id" => {
                    tag.insert("map".to_string(), value);
                }
                "minecraft:damage" => {
                    tag.insert("Damage".to_string(), value);
                }
                "minecraft:custom_model_data" => {
                    tag.insert("CustomModelData".to_string(), value);
                }
                "minecraft:custom_data" => {
                    if let Value::Compound(data) = value {
                        tag.extend(data);
                    }
                }
                "minecraft:dyed_color" => {
                    let rgb = match value {
                        Value::Compound(mut c) => c.remove("rgb"),
                        v => Some(v),
                    };
                    if let Some(rgb) = rgb {
                        let display = tag
                            .entry("display".to_string())
                            .or_insert_with(|| Value::Compound(HashMap::new()));
                        if let Value::Compound(d) = display {
                            d.insert("color".to_string(), rgb);
                        }
                    }
                }
                // Nothing else is written, and 1.20.1 would not read it.
                _ => {}
            }
        }
    }
    if !tag.is_empty() {
        item.insert("tag".to_string(), Value::Compound(tag));
    }
}

/// Banner patterns as 1.20.1 saves them: short codes and colour numbers.
fn banner_before_1_20_5(banner: &mut HashMap<String, Value>) {
    banner.remove("components");
    let Some(Value::List(patterns)) = banner.remove("patterns") else {
        return;
    };
    let old: Vec<Value> = patterns
        .iter()
        .filter_map(|p| {
            let Value::Compound(p) = p else { return None };
            let (Some(Value::String(pattern)), Some(Value::String(colour))) =
                (p.get("pattern"), p.get("color"))
            else {
                return None;
            };
            let code = banner_pattern_code(pattern.strip_prefix("minecraft:").unwrap_or(pattern))?;
            Some(Value::Compound(HashMap::from([
                ("Pattern".to_string(), Value::String(code.to_string())),
                ("Color".to_string(), Value::Int(dye_number(colour)?)),
            ])))
        })
        .collect();
    banner.insert("Patterns".to_string(), Value::List(old));
}

/// An entity or block entity as 1.20.1 saves it, with its passengers and the items it holds:
/// items with a `tag`, banners with coded patterns, and frames with the block they hang in.
pub fn before_1_20_5(value: &mut Value) {
    match value {
        Value::Compound(map) => {
            if is_item_stack(map) {
                item_before_1_20_5(map);
                return;
            }
            let id = match map.get("id") {
                Some(Value::String(id)) => id.clone(),
                _ => String::new(),
            };
            match id.as_str() {
                "minecraft:banner" => banner_before_1_20_5(map),
                "minecraft:item_frame" | "minecraft:glow_item_frame" | "minecraft:painting" => {
                    if let Some(Value::List(pos)) = map.get("Pos") {
                        let at: Vec<i32> = pos
                            .iter()
                            .filter_map(|v| match v {
                                Value::Double(d) => Some(d.floor() as i32),
                                _ => None,
                            })
                            .collect();
                        if let [x, y, z] = at[..] {
                            map.insert("TileX".to_string(), Value::Int(x));
                            map.insert("TileY".to_string(), Value::Int(y));
                            map.insert("TileZ".to_string(), Value::Int(z));
                        }
                    }
                }
                _ => {}
            }
            for v in map.values_mut() {
                before_1_20_5(v);
            }
        }
        Value::List(list) => {
            for v in list {
                before_1_20_5(v);
            }
        }
        _ => {}
    }
}

/// `before_1_20_5` where the target is older than 1.20.5, else nothing.
pub fn items_for_target(value: &mut Value) {
    if !target().item_components() {
        before_1_20_5(value);
    }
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
    if !version.item_components() {
        player_before_1_20_5(player);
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

/// The player of a level.dat as 1.20.1 saves it: attributes by their old ids and keys, the
/// ones it has only, and items with a `tag`.
fn player_before_1_20_5(player: &mut HashMap<String, Value>) {
    if let Some(Value::List(attributes)) = player.remove("attributes") {
        let old: Vec<Value> = attributes
            .into_iter()
            .filter_map(|a| {
                let Value::Compound(mut a) = a else {
                    return None;
                };
                let Some(Value::String(id)) = a.remove("id") else {
                    return None;
                };
                let bare = id.strip_prefix("minecraft:").unwrap_or(&id);
                let name = attribute_before_1_21_2(bare).unwrap_or(bare);
                if !ATTRIBUTES_1_20_1.contains(&name) {
                    return None;
                }
                let mut out = HashMap::from([(
                    "Name".to_string(),
                    Value::String(format!("minecraft:{name}")),
                )]);
                if let Some(base) = a.remove("base") {
                    out.insert("Base".to_string(), base);
                }
                Some(Value::Compound(out))
            })
            .collect();
        player.insert("Attributes".to_string(), Value::List(old));
    }
    for key in ["Inventory", "EnderItems"] {
        if let Some(items) = player.get_mut(key) {
            before_1_20_5(items);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_parsing_agree() {
        for v in [
            JavaVersion::V1_20_1,
            JavaVersion::V1_21_1,
            JavaVersion::V1_21_4,
        ] {
            assert_eq!(from_code(code(v)), v);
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
        for id in 0..crate::block_definitions::FIRST_DRAWN_ID {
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
        assert_eq!(stand_ins, 3);
    }

    // Every name a drawing may use, with every state any block has.
    #[test]
    fn whatever_a_drawing_names_an_older_game_gets_a_block_and_states_it_has() {
        use crate::structures::schematic::{drawing_block_listed, falls};
        let (old, new) = (fixture_1_20_1(), fixture());
        let states = |game: &serde_json::Value, name: &str| {
            let states = game["blocks"].get(name)?.as_object().unwrap();
            let values = |v: &serde_json::Value| -> Vec<String> {
                let all = v.as_array().unwrap().iter();
                all.map(|v| v.as_str().unwrap().to_string()).collect()
            };
            Some(states.iter().map(|(k, v)| (k.clone(), values(v))).collect())
        };
        let states =
            |game, name: &str| -> Option<HashMap<String, Vec<String>>> { states(game, name) };
        let all_states = new["blocks"].as_object().unwrap().values();
        let all_states = all_states.flat_map(|b| b.as_object().unwrap().keys().cloned());
        let every = Value::Compound(all_states.map(|k| (k, Value::Byte(0))).collect());
        let names = include_str!("../assets/minecraft/blocks_1_21_4.txt").lines();
        let mut stand_ins = [0; 2];
        for name in names.filter(|name| drawing_block_listed(name).is_ok()) {
            // A block 1.21.1 lacks has the states of the older one of its shape.
            let like = name
                .replace("pale_oak", "oak")
                .replace("resin_brick", "brick");
            let own = states(&new, name).or_else(|| states(&new, &like));
            for (i, (version, game)) in [(JavaVersion::V1_20_1, &old), (JavaVersion::V1_21_1, &new)]
                .into_iter()
                .enumerate()
            {
                let (saved, kept) = saved_block(name, Some(every.clone()), version);
                let has = states(game, saved);
                let has =
                    has.unwrap_or_else(|| panic!("{name}: {} has no {saved}", version.name()));
                if let Some(own) = &own {
                    for (state, values) in own.iter().filter(|(state, _)| *state != "powered") {
                        let valid = has
                            .get(state)
                            .map(|has| values.iter().all(|v| has.contains(v)));
                        assert!(valid.unwrap_or(saved != name), "{name} {state} as {saved}");
                    }
                }
                if saved == name {
                    continue;
                }
                stand_ins[i] += 1;
                let kept = match kept {
                    Some(Value::Compound(kept)) => kept.into_keys().collect(),
                    _ => std::collections::HashSet::new(),
                };
                assert_eq!(kept, has.into_keys().collect(), "{name} as {saved}");
                // Renamed, or inert without a catalyst.
                let known = ["grass", "sculk_vein"].contains(&saved);
                assert!(known || drawing_block_listed(saved).is_ok(), "{saved} acts");
                assert!(!falls(saved), "{saved}");
                assert!(!saved.starts_with("iron_"), "{name} opens by hand");
                for shape in [
                    "_stairs",
                    "_slab",
                    "_wall",
                    "_fence",
                    "_fence_gate",
                    "_door",
                    "_trapdoor",
                    "_button",
                    "_pressure_plate",
                    "_leaves",
                    "_sapling",
                    "_carpet",
                ] {
                    let same = name.ends_with(shape) == saved.ends_with(shape);
                    assert!(same || name == "heavy_core", "{name} as {saved}");
                }
            }
        }
        assert_eq!(stand_ins, [85, 30]);
    }

    #[test]
    fn a_renamed_block_does_not_count_as_replaced() {
        let count = |names: &[&str], version| kinds_replaced(names.iter().copied(), version);
        let names = [
            "short_grass",
            "stone",
            "tuff_wall",
            "tuff_wall",
            "resin_clump",
        ];
        assert_eq!(count(&names[..2], JavaVersion::V1_20_1), 0);
        assert_eq!(count(&names, JavaVersion::V1_20_1), 2);
        assert_eq!(count(&names, JavaVersion::V1_21_1), 1);
        assert_eq!(count(&names, JavaVersion::V1_21_4), 0);
    }

    #[test]
    fn no_other_world_gets_a_stand_in() {
        use clap::Parser;
        let mut args = Args::parse_from(["arnis", "--bbox=1,2,3,4"]);
        assert_eq!(
            of_world(WorldFormat::JavaAnvil, &args),
            JavaVersion::V1_21_4
        );
        args.mc_version = JavaVersion::V1_20_1;
        assert_eq!(
            of_world(WorldFormat::JavaAnvil, &args),
            JavaVersion::V1_20_1
        );
        for format in [
            WorldFormat::BedrockMcWorld,
            WorldFormat::LuantiWorld,
            WorldFormat::HytaleWorld,
        ] {
            assert_eq!(of_world(format, &args), JavaVersion::V1_21_4);
        }
        let states = || Some(compound(&[("waterlogged", Value::String("true".into()))]));
        for name in include_str!("../assets/minecraft/blocks_1_21_4.txt").lines() {
            let saved = saved_block(name, states(), JavaVersion::V1_21_4);
            assert_eq!(saved, (name, states()));
        }
    }

    /// Check a local delivery before publishing it: what an older game gets of every drawing.
    #[test]
    #[ignore = "set ARNIS_TEST_DELIVERY to a folder with building_entries.json and files/"]
    fn check_older_java_delivery() {
        let root = std::path::PathBuf::from(std::env::var_os("ARNIS_TEST_DELIVERY").unwrap());
        let raw = std::fs::read(root.join("building_entries.json")).unwrap();
        let list: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let games = [
            (JavaVersion::V1_20_1, fixture_1_20_1()),
            (JavaVersion::V1_21_1, fixture()),
        ];
        let (mut read, mut replaced) = (0, [0; 2]);
        let mut wrong = std::collections::BTreeSet::new();
        for entry in list["entries"].as_array().unwrap() {
            let d = &entry["drawing"];
            let Some(hash) = d["sha256"].as_str() else {
                continue;
            };
            let bytes = std::fs::read(root.join("files").join(format!("{hash}.schem"))).unwrap();
            let ground = d["origin"][1].as_i64().unwrap() as i32;
            let (drawing, _, _) =
                crate::structures::schematic::load_drawing(&bytes, 32 << 20, true, ground)
                    .unwrap_or_else(|e| panic!("{hash}: {e}"));
            read += 1;
            for (i, (version, game)) in games.iter().enumerate() {
                let names = drawing.palette.iter().map(|item| item.block.name());
                replaced[i] += usize::from(kinds_replaced(names, *version) > 0);
                for item in &drawing.palette {
                    let name = item.block.name();
                    let states = item.properties.as_deref().cloned();
                    let (saved, states) = saved_block(name, states, *version);
                    let has = &game["blocks"][saved];
                    if !has.is_object() {
                        wrong.insert(format!("{}: {saved}", version.name()));
                    }
                    // A table block goes into every world as the drawing has it.
                    let Some(Value::Compound(states)) =
                        states.filter(|_| saved != name || item.block.beyond_table())
                    else {
                        continue;
                    };
                    for (k, v) in states {
                        let Value::String(v) = v else {
                            panic!("{k} is no text")
                        };
                        let has = has[&k].as_array();
                        if !has.is_some_and(|all| all.contains(&v.as_str().into())) {
                            wrong.insert(format!("{}: {saved}[{k}={v}]", version.name()));
                        }
                    }
                }
            }
        }
        let [oldest, older] = replaced;
        println!("{read} drawings; with stand-ins for 1.20.1 {oldest}, for 1.21.1 {older}");
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    fn fixture_1_20_1() -> serde_json::Value {
        serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/java_1_20_1.json"
        )))
        .unwrap()
    }

    #[test]
    fn every_block_arnis_writes_for_1_20_1_is_one_it_has() {
        use crate::block_definitions::Block;
        let old = fixture_1_20_1();
        let old = old["blocks"].as_object().unwrap();
        let new = fixture();
        let new = new["blocks"].as_object().unwrap();
        let keys = |set: &serde_json::Map<String, serde_json::Value>, b: &str| {
            let mut k: Vec<String> = set[b].as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        let mut stand_ins = Vec::new();
        for id in 0..crate::block_definitions::FIRST_DRAWN_ID {
            let block = Block::from_raw_id(id);
            let Some(name) = block.try_name() else {
                continue;
            };
            let saved = block_name_for(name, JavaVersion::V1_20_1);
            assert!(old.contains_key(saved), "{name} is not in 1.20.1");
            if saved != name {
                stand_ins.push(name.to_string());
                // Every property the stand-in has, the block it stands for has too, so none
                // is left at its default by what Arnis writes.
                let own = if new.contains_key(name) {
                    keys(new, name)
                } else {
                    keys(new, &name.replace("pale_oak", "oak"))
                };
                for k in keys(old, saved) {
                    assert!(own.contains(&k), "{name} has no {k} for {saved}");
                }
            }
        }
        stand_ins.sort();
        assert_eq!(
            stand_ins,
            [
                "pale_oak_fence",
                "pale_oak_planks",
                "pale_oak_trapdoor",
                "polished_tuff_slab",
                "short_grass",
                "waxed_exposed_chiseled_copper",
                "waxed_exposed_copper_door",
                "waxed_exposed_copper_grate"
            ]
        );
    }

    #[test]
    fn the_1_20_1_attributes_and_banner_patterns_are_the_ones_it_has() {
        let old = fixture_1_20_1();
        let attributes: Vec<&str> = old["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        assert_eq!(attributes, ATTRIBUTES_1_20_1);
        let mut codes = std::collections::HashSet::new();
        for p in old["banner_patterns"].as_array().unwrap() {
            let code = banner_pattern_code(p.as_str().unwrap());
            assert!(code.is_some_and(|c| codes.insert(c)), "{p}");
        }
        assert_eq!(banner_pattern_code("flow"), None);
        assert_eq!(dye_number("white"), Some(0));
        assert_eq!(dye_number("black"), Some(15));
    }

    fn compound(pairs: &[(&str, Value)]) -> Value {
        Value::Compound(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    }

    #[test]
    fn items_banners_and_frames_are_saved_as_1_20_1_saves_them() {
        let map = compound(&[
            ("id", Value::String("minecraft:filled_map".into())),
            ("count", Value::Int(1)),
            (
                "components",
                compound(&[("minecraft:map_id", Value::Int(7))]),
            ),
        ]);
        let mut chest = compound(&[
            ("id", Value::String("minecraft:chest".into())),
            ("x", Value::Int(1)),
            ("y", Value::Int(2)),
            ("z", Value::Int(3)),
            (
                "Items",
                Value::List(vec![compound(&[
                    ("Slot", Value::Byte(4)),
                    ("id", Value::String("minecraft:iron_sword".into())),
                    ("count", Value::Int(3)),
                    ("tag", compound(&[("Damage", Value::Int(5))])),
                    (
                        "components",
                        compound(&[("minecraft:damage", Value::Int(5))]),
                    ),
                ])]),
            ),
        ]);
        before_1_20_5(&mut chest);
        let text = format!("{chest:?}");
        assert!(text.contains("\"Count\": Byte(3)"), "{text}");
        assert!(text.contains("\"Damage\": Int(5)"), "{text}");
        assert!(
            !text.contains("components") && !text.contains("\"count\""),
            "{text}"
        );

        let mut frame = compound(&[
            ("id", Value::String("minecraft:glow_item_frame".into())),
            (
                "Pos",
                Value::List(vec![
                    Value::Double(10.5),
                    Value::Double(-3.5),
                    Value::Double(7.97),
                ]),
            ),
            ("Item", map),
        ]);
        before_1_20_5(&mut frame);
        let Value::Compound(f) = &frame else { panic!() };
        assert_eq!(f["TileX"], Value::Int(10));
        assert_eq!(f["TileY"], Value::Int(-4));
        assert_eq!(f["TileZ"], Value::Int(7));
        assert_eq!(
            f["Item"],
            compound(&[
                ("id", Value::String("minecraft:filled_map".into())),
                ("Count", Value::Byte(1)),
                ("tag", compound(&[("map", Value::Int(7))])),
            ])
        );

        // A display's model, numbered first, then as its tag.
        let mut display = compound(&[
            ("id", Value::String("minecraft:item_display".into())),
            ("Pos", Value::List(vec![Value::Double(0.0); 3])),
            (
                "item",
                compound(&[
                    ("id", Value::String("minecraft:stone".into())),
                    ("count", Value::Int(1)),
                    (
                        "components",
                        compound(&[
                            (
                                "minecraft:custom_model_data",
                                Value::Int(FIRST_MODEL_NUMBER),
                            ),
                            ("minecraft:custom_data", compound(&[("x", Value::Int(0))])),
                        ]),
                    ),
                ]),
            ),
        ]);
        before_1_20_5(&mut display);
        let text = format!("{display:?}");
        assert!(
            text.contains(&format!("\"CustomModelData\": Int({FIRST_MODEL_NUMBER})")),
            "{text}"
        );
        assert!(text.contains("\"x\": Int(0)"), "{text}");

        let mut banner = compound(&[
            ("id", Value::String("minecraft:banner".into())),
            ("x", Value::Int(0)),
            ("y", Value::Int(0)),
            ("z", Value::Int(0)),
            ("components", compound(&[])),
            (
                "patterns",
                Value::List(vec![
                    compound(&[
                        ("color", Value::String("red".into())),
                        ("pattern", Value::String("minecraft:triangle_top".into())),
                    ]),
                    compound(&[
                        ("color", Value::String("white".into())),
                        ("pattern", Value::String("minecraft:border".into())),
                    ]),
                ]),
            ),
        ]);
        before_1_20_5(&mut banner);
        let Value::Compound(b) = &banner else {
            panic!()
        };
        assert!(!b.contains_key("patterns") && !b.contains_key("components"));
        assert_eq!(
            b["Patterns"],
            Value::List(vec![
                compound(&[
                    ("Pattern", Value::String("tt".into())),
                    ("Color", Value::Int(14)),
                ]),
                compound(&[
                    ("Pattern", Value::String("bo".into())),
                    ("Color", Value::Int(0)),
                ]),
            ])
        );
    }

    #[test]
    fn a_1_20_1_level_dat_names_attributes_and_items_the_old_way() {
        let attribute = |id: &str| {
            compound(&[
                ("id", Value::String(id.into())),
                ("base", Value::Double(0.1)),
            ])
        };
        let player = HashMap::from([
            (
                "attributes".to_string(),
                Value::List(vec![
                    attribute("minecraft:movement_speed"),
                    attribute("minecraft:entity_interaction_range"),
                    attribute("minecraft:gravity"),
                ]),
            ),
            (
                "Inventory".to_string(),
                Value::List(vec![compound(&[
                    ("Slot", Value::Byte(0)),
                    ("id", Value::String("minecraft:filled_map".into())),
                    ("count", Value::Int(1)),
                    (
                        "components",
                        compound(&[("minecraft:map_id", Value::Int(3))]),
                    ),
                ])]),
            ),
        ]);
        let mut root = HashMap::from([(
            "Data".to_string(),
            compound(&[("Player", Value::Compound(player))]),
        )]);
        stamp_level_dat(&mut root, JavaVersion::V1_20_1);
        // Stamping again changes nothing.
        let once = root.clone();
        stamp_level_dat(&mut root, JavaVersion::V1_20_1);
        assert_eq!(root, once);
        let text = format!("{root:?}");
        assert!(text.contains("\"1.20.1\""), "{text}");
        assert_eq!(text.matches("Int(3465)").count(), 3, "{text}");
        let Value::Compound(data) = &root["Data"] else {
            panic!()
        };
        let Value::Compound(player) = &data["Player"] else {
            panic!()
        };
        assert!(!player.contains_key("attributes"));
        assert_eq!(
            player["Attributes"],
            Value::List(vec![compound(&[
                (
                    "Name",
                    Value::String("minecraft:generic.movement_speed".into())
                ),
                ("Base", Value::Double(0.1)),
            ])])
        );
        assert!(format!("{:?}", player["Inventory"]).contains("\"map\": Int(3)"));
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
