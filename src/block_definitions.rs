#![allow(unused)]

use fastnbt::Value;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

// Enums for stair properties
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum StairFacing {
    North,
    East,
    South,
    West,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum StairShape {
    Straight,
    InnerLeft,
    InnerRight,
    OuterLeft,
    OuterRight,
}

impl StairFacing {
    #[inline(always)]
    pub fn as_str(&self) -> &'static str {
        match self {
            StairFacing::North => "north",
            StairFacing::East => "east",
            StairFacing::South => "south",
            StairFacing::West => "west",
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            StairFacing::North => StairFacing::South,
            StairFacing::East => StairFacing::West,
            StairFacing::South => StairFacing::North,
            StairFacing::West => StairFacing::East,
        }
    }
}

impl StairShape {
    #[inline(always)]
    pub fn as_str(&self) -> &'static str {
        match self {
            StairShape::Straight => "straight",
            StairShape::InnerLeft => "inner_left",
            StairShape::InnerRight => "inner_right",
            StairShape::OuterLeft => "outer_left",
            StairShape::OuterRight => "outer_right",
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Ord, PartialOrd, Hash, Debug)]
pub struct Block {
    id: u16,
}

/// Block with NBT properties shared via Arc so identical compounds reuse one allocation.
#[derive(Clone, Debug)]
pub struct BlockWithProperties {
    pub block: Block,
    pub properties: Option<Arc<Value>>,
}

impl BlockWithProperties {
    pub fn new(block: Block, properties: Option<Value>) -> Self {
        Self {
            block,
            properties: properties.map(intern_props),
        }
    }

    pub fn from_arc(block: Block, properties: Option<Arc<Value>>) -> Self {
        Self { block, properties }
    }

    pub fn simple(block: Block) -> Self {
        Self {
            block,
            properties: None,
        }
    }
}

/// The first id of the blocks a drawing names beyond the table; every table id lies below.
pub const FIRST_DRAWN_ID: u16 = 0x8000;
/// Most blocks beyond the table one process names.
const MAX_DRAWN: usize = 4096;
static DRAWN: std::sync::RwLock<Vec<&'static str>> = std::sync::RwLock::new(Vec::new());

fn drawn_name(id: u16) -> Option<&'static str> {
    let at = usize::from(id.checked_sub(FIRST_DRAWN_ID)?);
    let drawn = DRAWN.read().unwrap_or_else(|e| e.into_inner());
    drawn.get(at).copied()
}

impl Block {
    /// A block the table lacks by its name in the game: only a Java world writes it.
    pub(crate) fn drawn(name: &str) -> Option<Block> {
        let mut drawn = DRAWN.write().unwrap_or_else(|e| e.into_inner());
        let at = match drawn.iter().position(|n| *n == name) {
            Some(at) => at,
            None if drawn.len() < MAX_DRAWN => {
                drawn.push(Box::leak(name.to_string().into_boxed_str()));
                drawn.len() - 1
            }
            None => return None,
        };
        Some(Block::new(FIRST_DRAWN_ID + at as u16))
    }

    #[cfg(test)]
    pub(crate) fn is_drawn(name: &str) -> bool {
        let drawn = DRAWN.read().unwrap_or_else(|e| e.into_inner());
        drawn.contains(&name)
    }

    /// Whether the block is one a drawing named beyond the table.
    pub(crate) fn beyond_table(&self) -> bool {
        self.id >= FIRST_DRAWN_ID
    }

    /// Ids are internal only. A section whose blocks all have ids below 256
    /// stores one byte per block; a single higher id moves the whole section
    /// to the larger, slower paletted form. So the blocks placed most often,
    /// in most sections, hold the low ids.
    #[inline(always)]
    const fn new(id: u16) -> Self {
        Self { id }
    }

    #[inline(always)]
    pub const fn id(&self) -> u16 {
        self.id
    }

    /// Rebuild a block from a raw id, for the packed section storage.
    #[inline(always)]
    pub(crate) const fn from_raw_id(id: u16) -> Self {
        Self::new(id)
    }

    #[inline(always)]
    pub fn namespace(&self) -> &str {
        "minecraft"
    }

    pub fn name(&self) -> &str {
        self.try_name().expect("Invalid id")
    }

    /// Non-panicking variant of `name` (None for unassigned ids).
    pub fn try_name(&self) -> Option<&str> {
        Some(match self.id {
            0 => "mangrove_log",
            1 => "air",
            2 => "andesite",
            3 => "birch_leaves",
            4 => "birch_log",
            5 => "black_concrete",
            6 => "blackstone",
            7 => "blue_orchid",
            8 => "blue_terracotta",
            9 => "bricks",
            10 => "cauldron",
            11 => "chiseled_stone_bricks",
            12 => "cobblestone_wall",
            13 => "cobblestone",
            14 => "polished_blackstone_bricks",
            15 => "cracked_stone_bricks",
            16 => "cyan_concrete",
            17 => "cobblestone_stairs",
            18 => "gray_wool",
            19 => "dark_oak_planks",
            20 => "deepslate_bricks",
            21 => "diorite",
            22 => "dirt",
            23 => "end_stone_bricks",
            24 => "farmland",
            25 => "glass",
            26 => "glowstone",
            27 => "granite",
            28 => "grass_block",
            29 => "short_grass",
            30 => "gravel",
            31 => "gray_concrete",
            32 => "gray_terracotta",
            33 => "green_terracotta",
            34 => "green_wool",
            35 => "hay_block",
            36 => "iron_bars",
            37 => "iron_block",
            38 => "calcite",
            39 => "yellow_concrete",
            40 => "snow",
            41 => "light_blue_terracotta",
            42 => "light_gray_concrete",
            43 => "moss_block",
            44 => "mossy_cobblestone",
            45 => "mud_bricks",
            46 => "nether_bricks",
            47 => "light",
            48 => "oak_fence",
            49 => "oak_leaves",
            50 => "oak_log",
            51 => "oak_planks",
            52 => "oak_slab",
            53 => "orange_terracotta",
            54 => "podzol",
            55 => "polished_andesite",
            56 => "mossy_stone_brick_stairs",
            57 => "quartz_block",
            58 => "polished_blackstone",
            59 => "polished_deepslate",
            60 => "polished_diorite",
            61 => "polished_granite",
            62 => "mossy_cobblestone_stairs",
            63 => "deepslate_brick_stairs",
            64 => "polished_deepslate_stairs",
            65 => "quartz_bricks",
            66 => "kelp",
            67 => "poppy",
            68 => "red_nether_bricks",
            69 => "red_terracotta",
            70 => "tall_seagrass",
            71 => "sand",
            72 => "sandstone",
            73 => "scaffolding",
            74 => "smooth_quartz",
            75 => "spruce_stairs",
            76 => "smooth_sandstone",
            77 => "smooth_stone",
            78 => "birch_planks",
            79 => "spruce_log",
            80 => "spruce_planks",
            81 => "stone_slab",
            82 => "stone_brick_slab",
            83 => "stone_bricks",
            84 => "stone",
            85 => "terracotta",
            86 => "dark_oak_stairs",
            87 => "water",
            88 => "white_concrete",
            89 => "azure_bluet",
            90 => "white_stained_glass",
            91 => "white_terracotta",
            92 => "white_wool",
            93 => "tall_seagrass",
            94 => "dandelion",
            95 => "sea_pickle",
            96 => "soul_sand",
            97 => "cobbled_deepslate_stairs",
            98 => "sandstone_wall",
            99 => "cut_sandstone_slab",
            100 => "red_concrete",
            101 => "iron_trapdoor",
            102 => "waxed_oxidized_cut_copper_stairs",
            103 => "waxed_oxidized_copper",
            104 => "yellow_terracotta",
            105 => "carrots",
            106..=107 => "dark_oak_door",
            108 => "potatoes",
            109 => "wheat",
            110 => "bedrock",
            111 => "snow_block",
            112 => "cherry_planks",
            113 => "jungle_trapdoor",
            114 => "andesite_wall",
            115 => "stone_brick_wall",
            116..=125 => "rail",
            126 => "coarse_dirt",
            127 => "iron_ore",
            128 => "coal_ore",
            129 => "gold_ore",
            130 => "copper_ore",
            131 => "clay",
            132 => "dirt_path",
            133 => "waxed_exposed_cut_copper_stairs",
            134 => "packed_ice",
            135 => "mud",
            136 => "dead_bush",
            137..=138 => "tall_grass",
            139 => "crafting_table",
            140 => "furnace",
            141 => "white_carpet",
            142 => "bookshelf",
            143 => "smooth_quartz_slab",
            144 => "oak_stairs",
            145 => "orange_concrete",
            146 => "purple_concrete",
            147 => "birch_fence_gate",
            148 => "dark_oak_fence_gate",
            149 => "light_blue_concrete",
            150 => "mossy_stone_bricks",
            151 => "deepslate",
            152 => "tuff",
            153 => "cobbled_deepslate",
            154 => "lantern",
            155 => "chest",
            156 => "stone_button",
            157 => "anvil",
            158 => "light_gray_wool",
            159 => "polished_deepslate_wall",
            160 => "brewing_stand",
            161 => "red_bed", // North head
            162 => "red_bed", // North foot
            163 => "black_stained_glass",
            164 => "polished_andesite_slab",
            165 => "red_bed", // South head
            166 => "red_bed", // South foot
            167 => "red_bed", // West head
            168 => "red_bed", // West foot
            169 => "gray_stained_glass",
            170 => "light_gray_stained_glass",
            171 => "brown_stained_glass",
            172 => "light_gray_concrete_powder",
            173 => "magenta_concrete",
            174 => "brown_concrete",
            175 => "black_terracotta",
            176 => "brown_terracotta",
            177 => "stone_brick_stairs",
            178 => "mud_brick_stairs",
            179 => "polished_blackstone_brick_stairs",
            180 => "brick_stairs",
            181 => "polished_granite_stairs",
            182 => "mushroom_stem",
            183 => "polished_diorite_stairs",
            184 => "smooth_sandstone_stairs",
            185 => "quartz_stairs",
            186 => "polished_andesite_stairs",
            187 => "nether_brick_stairs",
            188 => "barrel",
            189 => "fern",
            190 => "lime_concrete",
            191 => "blue_concrete",
            192 => "gray_stained_glass_pane",
            193 => "polished_granite_slab",
            194 => "spruce_fence_gate",
            195 => "waxed_copper_block",
            196 => "glass_pane",
            197..=198 => "large_fern",
            199 => "waxed_exposed_copper",
            200 => "stone_stairs",
            201 => "lightning_rod",
            202 => "flower_pot",
            203 => "sea_lantern",
            204 => "polished_diorite_slab",
            205 => "beetroots",
            206 => "wheat",
            207 => "green_concrete",
            208 => "brick_wall",
            209 => "carrots",
            210 => "chain",
            211 => "warped_trapdoor",
            212 => "potatoes",
            213 => "beetroots",
            214 => "smooth_stone_slab",
            215 => "cobbled_deepslate_slab",
            216 => "light_gray_terracotta",
            217 => "oak_slab",
            218 => "redstone_lamp",
            219 => "dark_oak_log",
            220 => "dark_oak_leaves",
            221 => "jungle_log",
            222 => "jungle_leaves",
            223 => "acacia_log",
            224 => "acacia_leaves",
            225 => "spruce_leaves",
            226 => "cyan_stained_glass",
            227 => "blue_stained_glass",
            228 => "light_blue_stained_glass",
            229 => "daylight_detector",
            230 => "cherry_log",
            231 => "cherry_leaves",
            232 => "granite_stairs",
            233 => "mangrove_leaves",
            234 => "azalea_leaves",
            235 => "potted_poppy",
            236 => "oak_trapdoor",
            237 => "sugar_cane",
            238 => "seagrass",
            239 => "kelp_plant",
            240 => "quartz_slab",
            241 => "dark_oak_trapdoor",
            242 => "spruce_trapdoor",
            243 => "birch_trapdoor",
            244 => "mud_brick_slab",
            245 => "brick_slab",
            246 => "potted_red_tulip",
            247 => "potted_dandelion",
            248 => "potted_blue_orchid",
            249 => "diamond_ore",
            250 => "redstone_ore",
            251 => "lapis_ore",
            252 => "gray_concrete_powder",
            253 => "cyan_terracotta",
            254 => "black_wool",
            255 => "light_gray_wall_banner",
            256 => "lever",
            257 => "grindstone",
            258 => "rail",
            259 => "red_wool",
            260 => "ladder",
            261 => "yellow_wool",
            265 => "cobblestone_slab",
            266 => "nether_brick_fence",
            267 => "birch_fence",
            268 => "oak_pressure_plate",
            269 => "smooth_quartz_stairs",
            270 => "blackstone_stairs",
            271 => "blackstone_wall",
            272 => "diorite_wall",
            273 => "polished_deepslate_slab",
            274 => "oak_sign",
            275 => "blue_wall_banner",
            276 => "jungle_fence",
            277 => "black_wall_banner",
            278 => "red_wall_banner",
            279 => "birch_door",
            280 => "birch_pressure_plate",
            281 => "stone_pressure_plate",
            282 => "blast_furnace",
            283 => "dispenser",
            284 => "hopper",
            285 => "green_wall_banner",
            286 => "water_cauldron",
            287 => "lodestone",
            288 => "redstone_torch",
            289 => "red_carpet",
            290 => "chiseled_polished_blackstone",
            291 => "mossy_stone_brick_wall",
            292 => "bamboo_stairs",
            293 => "oak_door",
            294 => "red_bed", // East head
            295 => "red_bed", // East foot
            296 => "end_stone_brick_wall",
            297 => "bamboo_slab",
            298 => "chiseled_deepslate",
            299 => "oak_trapdoor",
            300 => "birch_button",
            301 => "cobweb",
            302 => "dark_oak_slab",
            303 => "jungle_slab",
            304 => "jungle_stairs",
            305 => "chiseled_bookshelf",
            306 => "oak_button",
            307 => "powered_rail",
            308 => "spruce_fence",
            309 => "spruce_slab",
            310 => "andesite_slab",
            311 => "waxed_exposed_cut_copper",
            312 => "red_nether_brick_stairs",
            313 => "dark_oak_fence",
            314 => "dark_oak_pressure_plate",
            316 => "chiseled_bookshelf",
            317 => "gray_wall_banner",
            318 => "magma_block",
            319 => "nether_wart_block",
            320 => "chiseled_bookshelf",
            321 => "polished_basalt",
            322 => "polished_blackstone_button",
            323 => "polished_blackstone_pressure_plate",
            324 => "red_nether_brick_slab",
            325 => "spruce_button",
            326 => "chiseled_bookshelf",
            327 => "acacia_trapdoor",
            328 => "composter",
            329 => "cyan_carpet",
            330 => "dark_oak_button",
            331 => "end_stone_brick_slab",
            332 => "damaged_anvil",
            333 => "green_carpet",
            334 => "light_blue_carpet",
            335 => "nether_brick_wall",
            336 => "smoker",
            337 => "smooth_red_sandstone",
            338 => "smooth_red_sandstone_slab",
            339 => "blue_stained_glass_pane",
            340 => "cyan_wool",
            341 => "light_gray_carpet",
            342 => "mossy_cobblestone_slab",
            343 => "mossy_stone_brick_slab",
            344 => "prismarine",
            345 => "end_rod",
            346 => "tripwire_hook",
            347 => "spruce_wall_sign",
            348 => "brown_concrete_powder",
            349 => "diorite_stairs",
            350 => "deepslate_tiles",
            351 => "deepslate_tile_slab",
            352 => "deepslate_tile_wall",
            353 => "polished_blackstone_slab",
            354 => "waxed_exposed_chiseled_copper",
            355 => "soul_lantern",
            356 => "chiseled_quartz_block",
            357 => "quartz_pillar",
            358 => "redstone_wall_torch",
            359 => "gold_block",
            360 => "orange_wool",
            361 => "blue_wool",
            362 => "chain",
            363 => "white_wall_banner",
            364..=365 => "spruce_door",
            366 => "oak_door",
            // Aeroplane livery + jetbridge blocks (bundled .schem props only).
            368 => "purpur_block",
            369 => "purpur_slab",
            370 => "purpur_stairs",
            371 => "crimson_planks",
            372 => "crimson_slab",
            373 => "crimson_stairs",
            374 => "andesite_stairs",
            375 => "cherry_slab",
            376 => "cherry_stairs",
            377 => "dark_prismarine",
            378 => "dark_prismarine_slab",
            379 => "dark_prismarine_stairs",
            380 => "waxed_exposed_cut_copper_slab",
            381 => "pale_oak_trapdoor",
            382 => "coal_block",
            383 => "blackstone_slab",
            384 => "iron_door",
            385 => "lava",
            386 => "obsidian",
            387 => "ice",
            388 => "blue_ice",
            389 => "powder_snow",
            390 => "waxed_cut_copper_stairs",
            391 => "amethyst_block",
            392 => "budding_amethyst",
            393 => "amethyst_cluster",
            394 => "small_amethyst_bud",
            395 => "medium_amethyst_bud",
            396 => "large_amethyst_bud",
            397 => "basalt",
            398 => "smooth_basalt",
            399 => "dripstone_block",
            400 => "pointed_dripstone",
            401 => "sculk",
            402 => "sculk_vein",
            403 => "sculk_catalyst",
            404 => "sculk_sensor",
            405 => "sculk_shrieker",
            406 => "glow_lichen",
            407 => "moss_carpet",
            408 => "cave_vines",
            409 => "cave_vines_plant",
            410 => "spore_blossom",
            411 => "azalea",
            412 => "flowering_azalea",
            413 => "big_dripleaf",
            414 => "big_dripleaf_stem",
            415 => "small_dripleaf",
            416 => "small_dripleaf",
            417 => "mycelium",
            418 => "red_mushroom",
            419 => "brown_mushroom",
            420 => "red_mushroom_block",
            421 => "brown_mushroom_block",
            422 => "end_stone_brick_stairs",
            423 => "shroomlight",
            424 => "tube_coral_block",
            425 => "brain_coral_block",
            426 => "bubble_coral_block",
            427 => "fire_coral_block",
            428 => "horn_coral_block",
            429 => "dead_tube_coral_block",
            430 => "dead_brain_coral_block",
            431 => "dead_bubble_coral_block",
            432 => "dead_fire_coral_block",
            433 => "dead_horn_coral_block",
            434 => "tube_coral",
            435 => "brain_coral",
            436 => "bubble_coral",
            437 => "fire_coral",
            438 => "horn_coral",
            439 => "tube_coral_fan",
            440 => "brain_coral_fan",
            441 => "bubble_coral_fan",
            442 => "fire_coral_fan",
            443 => "horn_coral_fan",
            444 => "deepslate_coal_ore",
            445 => "deepslate_iron_ore",
            446 => "deepslate_copper_ore",
            447 => "deepslate_gold_ore",
            448 => "deepslate_redstone_ore",
            449 => "deepslate_lapis_ore",
            450 => "deepslate_diamond_ore",
            451 => "cornflower",
            452 => "oxeye_daisy",
            453 => "allium",
            454 => "lily_of_the_valley",
            455 => "red_tulip",
            456 => "orange_tulip",
            457 => "white_tulip",
            458 => "pink_tulip",
            459..=460 => "sunflower",
            461..=462 => "lilac",
            463..=464 => "rose_bush",
            465..=466 => "peony",
            467 => "sweet_berry_bush",
            468 => "pumpkin",
            469 => "lily_pad",
            470 => "cactus",
            471 => "grass_block",
            472 => "podzol",
            474..=479 => "snow",
            473 => "tinted_glass",
            480 => "flowering_azalea_leaves",
            481 => "white_bed",
            482 => "lectern",
            483 => "cake",
            484 => "melon",
            485 => "loom",
            486 => "smithing_table",
            487 => "netherite_block",
            488 => "mangrove_planks",
            489 => "mangrove_stairs",
            490 => "mangrove_slab",
            491 => "deepslate_tile_stairs",
            492 => "nether_brick_slab",
            493 => "waxed_oxidized_cut_copper_slab",
            494 => "oak_fence_gate",
            495 => "sponge",
            496 => "note_block",
            497 => "pink_terracotta",
            498 => "lime_terracotta",
            499..=502 => "vine",
            503 => "netherrack",
            504 => "fire",
            505 => "cracked_deepslate_bricks",
            506 => "cracked_deepslate_tiles",
            507 => "cracked_polished_blackstone_bricks",
            508 => "cracked_nether_bricks",
            509 => "mossy_cobblestone_wall",
            510 => "chain",
            511 => "pink_concrete",
            512 => "orange_stained_glass",
            513 => "yellow_stained_glass",
            514 => "red_stained_glass",
            515 => "lime_stained_glass",
            516 => "chiseled_sandstone",
            517 => "cut_sandstone",
            518 => "raw_gold_block",
            519 => "lapis_block",
            520 => "red_sand",
            521 => "red_sandstone",
            // Moved up so the field crops could take their sub-256 ids.
            522 => "warped_slab",
            523 => "warped_stairs",
            524 => "redstone_block",
            525 => "stripped_warped_stem",
            526 => "stripped_warped_hyphae",
            527 => "barrier",
            528 => "lime_wool",
            529 => "lime_concrete_powder",
            // New York landmark models.
            530 => "pale_oak_fence",
            531 => "smooth_sandstone_slab",
            532 => "waxed_exposed_copper_door",
            533 => "waxed_exposed_copper_grate",
            534 => "waxed_weathered_cut_copper_slab",
            535 => "crimson_door",
            536 => "orange_stained_glass_pane",
            537 => "yellow_stained_glass_pane",
            538 => "red_stained_glass_pane",
            539 => "black_stained_glass_pane",
            540 => "green_stained_glass_pane",
            541 => "candle",
            542 => "red_candle",
            543 => "campfire",
            544 => "pale_oak_planks",
            // Building entry blocks, so every output format takes their drawings.
            545 => "bone_block",
            546 => "stripped_birch_wood",
            547 => "mangrove_wood",
            548 => "mud_brick_wall",
            549 => "brown_glazed_terracotta",
            550 => "potted_allium",
            551 => "light_gray_stained_glass_pane",
            552 => "brown_stained_glass_pane",
            _ => return drawn_name(self.id),
        })
        // Block ids are u16 handles; keep the name and property tables in sync
        // when assigning a new one.
    }

    pub fn properties(&self) -> Option<Value> {
        match self.id {
            3 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("persistent".to_string(), Value::String("true".to_string()));
                map
            })),
            49 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("persistent".to_string(), Value::String("true".to_string()));
                map
            })),
            // Tall seagrass lower/upper halves.
            70 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            93 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),
            // Waterlogged sea pickle cluster.
            95 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("pickles".to_string(), Value::String("2".to_string()));
                map.insert("waterlogged".to_string(), Value::String("true".to_string()));
                map
            })),
            105 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("age".to_string(), Value::String("7".to_string()));
                map
            })),
            106 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            107 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),
            108 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("age".to_string(), Value::String("7".to_string()));
                map
            })),
            109 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("age".to_string(), Value::String("7".to_string()));
                map
            })),
            // Field crops: ripe beetroots, then the young stage of each crop.
            205 | 206 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("age".to_string(), Value::String("3".to_string()));
                map
            })),
            209 | 212 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("age".to_string(), Value::String("2".to_string()));
                map
            })),
            213 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("age".to_string(), Value::String("1".to_string()));
                map
            })),
            116 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert(
                    "shape".to_string(),
                    Value::String("north_south".to_string()),
                );
                map
            })),
            117 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("shape".to_string(), Value::String("east_west".to_string()));
                map
            })),
            118 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert(
                    "shape".to_string(),
                    Value::String("ascending_east".to_string()),
                );
                map
            })),
            119 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert(
                    "shape".to_string(),
                    Value::String("ascending_west".to_string()),
                );
                map
            })),
            120 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert(
                    "shape".to_string(),
                    Value::String("ascending_north".to_string()),
                );
                map
            })),
            121 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert(
                    "shape".to_string(),
                    Value::String("ascending_south".to_string()),
                );
                map
            })),
            122 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("shape".to_string(), Value::String("north_east".to_string()));
                map
            })),
            123 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("shape".to_string(), Value::String("north_west".to_string()));
                map
            })),
            124 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("shape".to_string(), Value::String("south_east".to_string()));
                map
            })),
            125 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("shape".to_string(), Value::String("south_west".to_string()));
                map
            })),
            137 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            138 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),

            // Red bed variations by direction and part
            161 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("north".to_string()));
                map.insert("part".to_string(), Value::String("head".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            162 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("north".to_string()));
                map.insert("part".to_string(), Value::String("foot".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            165 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("south".to_string()));
                map.insert("part".to_string(), Value::String("head".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            166 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("south".to_string()));
                map.insert("part".to_string(), Value::String("foot".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            167 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("west".to_string()));
                map.insert("part".to_string(), Value::String("head".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            168 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("west".to_string()));
                map.insert("part".to_string(), Value::String("foot".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            // Stem texture on every face, spelled out: readers that take a
            // missing face as false show the brown pores instead of cream.
            182 => Some(Value::Compound(
                ["north", "south", "east", "west", "up", "down"]
                    .iter()
                    .map(|f| (f.to_string(), Value::String("true".to_string())))
                    .collect(),
            )),
            197 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            198 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),
            210 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("axis".to_string(), Value::String("x".to_string()));
                map
            })),
            510 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("axis".to_string(), Value::String("y".to_string()));
                map
            })),
            // Smooth stone slab (bottom by default)
            214 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("type".to_string(), Value::String("bottom".to_string()));
                map
            })),
            // Oak slab top
            217 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("type".to_string(), Value::String("top".to_string()));
                map
            })),
            // Dark oak leaves
            220 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("persistent".to_string(), Value::String("true".to_string()));
                map
            })),
            // Jungle leaves
            222 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("persistent".to_string(), Value::String("true".to_string()));
                map
            })),
            // Acacia leaves
            224 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("persistent".to_string(), Value::String("true".to_string()));
                map
            })),
            // Spruce leaves
            225 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("persistent".to_string(), Value::String("true".to_string()));
                map
            })),
            // Cherry, mangrove, azalea and flowering azalea leaves; persistent so a
            // trunkless bush does not decay.
            231 | 233 | 234 | 480 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("persistent".to_string(), Value::String("true".to_string()));
                map
            })),
            // Open oak trapdoor facing north (hangs flat against wall, looks like shutter)
            236 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("facing".to_string(), Value::String("north".to_string()));
                map.insert("open".to_string(), Value::String("true".to_string()));
                map.insert("half".to_string(), Value::String("top".to_string()));
                map
            })),
            // Quartz slab (top half) used as window sill
            240 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("type".to_string(), Value::String("top".to_string()));
                map
            })),
            274 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("rotation".to_string(), Value::String("6".to_string()));
                map.insert(
                    "waterlogged".to_string(),
                    Value::String("false".to_string()),
                );
                map
            })),

            // Oak door lower
            293 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            294 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("east".to_string()));
                map.insert("part".to_string(), Value::String("head".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            295 => Some(Value::Compound({
                let mut map: HashMap<String, Value> = HashMap::new();
                map.insert("facing".to_string(), Value::String("east".to_string()));
                map.insert("part".to_string(), Value::String("foot".to_string()));
                map.insert("occupied".to_string(), Value::String("false".to_string()));
                map
            })),
            299 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("top".to_string()));
                map
            })),
            305 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("facing".to_string(), Value::String("north".to_string()));
                map
            })),
            316 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("facing".to_string(), Value::String("east".to_string()));
                map
            })),
            320 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("facing".to_string(), Value::String("south".to_string()));
                map
            })),
            326 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("facing".to_string(), Value::String("west".to_string()));
                map
            })),
            362 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("axis".to_string(), Value::String("z".to_string()));
                map
            })),
            // Spruce door lower
            364 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            // Spruce door upper
            365 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),
            // Oak door upper
            366 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),
            // Small dripleaf lower/upper halves.
            415 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            416 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),
            // Tall flowers: odd ids are the lower half, even ids the upper.
            459 | 461 | 463 | 465 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("lower".to_string()));
                map
            })),
            460 | 462 | 464 | 466 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("half".to_string(), Value::String("upper".to_string()));
                map
            })),
            // Grass and podzol under a snow layer, whose sides the game only turns
            // snowy on a block update.
            471 | 472 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("snowy".to_string(), Value::String("true".to_string()));
                map
            })),
            // Snow layers two to seven eighths deep.
            474..=479 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert(
                    "layers".to_string(),
                    Value::String((self.id - 472).to_string()),
                );
                map
            })),
            // Ripe, so the bush shows its berries.
            467 => Some(Value::Compound({
                let mut map = HashMap::new();
                map.insert("age".to_string(), Value::String("3".to_string()));
                map
            })),
            // A vine on one wall, in the order of `VINES`.
            499..=502 => Some(Value::Compound({
                let face = ["north", "east", "south", "west"][usize::from(self.id - 499)];
                let mut map = HashMap::new();
                map.insert(face.to_string(), Value::String("true".to_string()));
                map
            })),

            _ => None,
        }
    }
}

// Cache of stair NBT compounds shared across placements via Arc.
use std::sync::Mutex;

#[allow(clippy::type_complexity)]
static STAIR_CACHE: Lazy<Mutex<HashMap<(u16, StairFacing, StairShape), Arc<Value>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

// General function to create any stair block with facing and shape properties
pub fn create_stair_with_properties(
    base_stair_block: Block,
    facing: StairFacing,
    shape: StairShape,
) -> BlockWithProperties {
    // Each thread keeps the shared compounds it has used: roofs ask for a
    // stair per cell, and every thread queued on the one lock.
    type Local = fnv::FnvHashMap<(u16, StairFacing, StairShape), Arc<Value>>;
    thread_local! {
        static LOCAL: std::cell::RefCell<Local> = std::cell::RefCell::default();
    }
    let cache_key = (base_stair_block.id(), facing, shape);
    if let Some(props) = LOCAL.with(|local| local.borrow().get(&cache_key).cloned()) {
        return BlockWithProperties::from_arc(base_stair_block, Some(props));
    }

    let properties = STAIR_CACHE
        .lock()
        .unwrap()
        .entry(cache_key)
        .or_insert_with(|| {
            let mut map = HashMap::new();
            map.insert(
                "facing".to_string(),
                Value::String(facing.as_str().to_string()),
            );
            if !matches!(shape, StairShape::Straight) {
                map.insert(
                    "shape".to_string(),
                    Value::String(shape.as_str().to_string()),
                );
            }
            Arc::new(Value::Compound(map))
        })
        .clone();
    LOCAL.with(|local| local.borrow_mut().insert(cache_key, properties.clone()));

    BlockWithProperties::from_arc(base_stair_block, Some(properties))
}
#[allow(clippy::type_complexity)]
static TOP_STAIR_CACHE: Lazy<Mutex<HashMap<(u16, StairFacing, StairShape), Arc<Value>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// The facing and shape of a plain stair state (no other properties), as
/// `create_stair_with_properties` builds it.
fn plain_stair_state(map: &HashMap<String, Value>) -> Option<(StairFacing, StairShape)> {
    let text = |key: &str| match map.get(key) {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    };
    let shape_given = map.contains_key("shape");
    if map.len() != 1 + usize::from(shape_given) {
        return None;
    }
    let facing = [
        StairFacing::North,
        StairFacing::East,
        StairFacing::South,
        StairFacing::West,
    ]
    .into_iter()
    .find(|f| Some(f.as_str()) == text("facing"))?;
    let shape = match text("shape") {
        None if !shape_given => StairShape::Straight,
        given => [
            StairShape::Straight,
            StairShape::InnerLeft,
            StairShape::InnerRight,
            StairShape::OuterLeft,
            StairShape::OuterRight,
        ]
        .into_iter()
        .find(|s| Some(s.as_str()) == given)?,
    };
    Some((facing, shape))
}

// Add half=top to make it upside-down.
pub fn top_stair(mut stair: BlockWithProperties) -> BlockWithProperties {
    if let Some(Value::Compound(map)) = stair.properties.as_deref() {
        // Plain stairs, by far the most common, share one top-half state each
        // instead of cloning and interning a compound on every placement.
        if let Some((facing, shape)) = plain_stair_state(map) {
            let key = (stair.block.id(), facing, shape);
            let mut cache = TOP_STAIR_CACHE.lock().unwrap();
            let props = cache.entry(key).or_insert_with(|| {
                let mut new_map = map.clone();
                new_map.insert("half".to_string(), Value::String("top".to_string()));
                intern_props(Value::Compound(new_map))
            });
            stair.properties = Some(props.clone());
            return stair;
        }
        let mut new_map = map.clone();
        new_map.insert("half".to_string(), Value::String("top".to_string()));
        stair.properties = Some(intern_props(Value::Compound(new_map)));
    }
    stair
}

/// One shared allocation per distinct block state.
///
/// A placed block keeps its state compound for as long as its section is resident, and
/// the same few hundred states (a flipped stair, a slab half, a log axis) were built
/// afresh for every block that used them: 345k compounds on a 13 km² city, around a
/// hundred megabytes at the memory peak. Compounds of plain strings are shared through
/// here; anything else is wrapped as it is.
///
/// The table only holds weak references, so a state lives exactly as long as some block
/// holds it, and a finished world does not keep its states behind in a long GUI session.
pub fn intern_props(value: Value) -> Arc<Value> {
    const SHARDS: usize = 16;
    static STATES: Lazy<[Mutex<StateShard>; SHARDS]> =
        Lazy::new(|| std::array::from_fn(|_| Mutex::default()));

    let Value::Compound(map) = &value else {
        return Arc::new(value);
    };
    if !map.values().all(|v| matches!(v, Value::String(_))) {
        return Arc::new(value);
    }
    let mut state: Vec<(&str, &str)> = Vec::with_capacity(map.len());
    state.extend(map.iter().filter_map(|(k, v)| match v {
        Value::String(s) => Some((k.as_str(), s.as_str())),
        _ => None,
    }));
    state.sort_unstable();
    // Built in a buffer kept per thread; only a state seen for the first time keeps a copy.
    thread_local! {
        static KEY: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }
    let shard = KEY.with_borrow_mut(|key| {
        key.clear();
        for (k, v) in &state {
            key.push_str(k);
            key.push('=');
            key.push_str(v);
            key.push(';');
        }
        key.bytes()
            .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize))
    });
    KEY.with_borrow(|key| {
        let mut shard = STATES[shard % SHARDS]
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(live) = shard.states.get(key.as_str()).and_then(Weak::upgrade) {
            return live;
        }
        shard.sweep_if_due();
        let state = Arc::new(value);
        shard.states.insert(key.clone(), Arc::downgrade(&state));
        state
    })
}

/// One slice of the `intern_props` table.
#[derive(Default)]
struct StateShard {
    states: fnv::FnvHashMap<String, Weak<Value>>,
    /// Size at which entries whose state is gone are next dropped. Doubles with the live
    /// count, so the sweep costs O(1) per insert over time.
    sweep_at: usize,
}

impl StateShard {
    fn sweep_if_due(&mut self) {
        if self.states.len() >= self.sweep_at {
            self.states.retain(|_, state| state.strong_count() > 0);
            self.sweep_at = (self.states.len() * 2).max(64);
        }
    }
}

// Lazy static blocks
//
// Section storage is palette-based, so the numeric id no longer changes a
// section's RAM cost. When adding a block, assign any free u16 id and keep
// the name/properties tables in sync.
pub const AIR: Block = Block::new(1);
pub const ANDESITE: Block = Block::new(2);
pub const BIRCH_LEAVES: Block = Block::new(3);
pub const BIRCH_LOG: Block = Block::new(4);
pub const BLACK_CONCRETE: Block = Block::new(5);
pub const BLACKSTONE: Block = Block::new(6);
pub const BLUE_FLOWER: Block = Block::new(7);
pub const BLUE_TERRACOTTA: Block = Block::new(8);
pub const BRICK: Block = Block::new(9);
pub const CAULDRON: Block = Block::new(10);
pub const CHISELED_STONE_BRICKS: Block = Block::new(11);
pub const COBBLESTONE_WALL: Block = Block::new(12);
pub const COBBLESTONE: Block = Block::new(13);
pub const POLISHED_BLACKSTONE_BRICKS: Block = Block::new(14);
pub const CRACKED_STONE_BRICKS: Block = Block::new(15);
pub const LEVER: Block = Block::new(256);

pub const CYAN_CONCRETE: Block = Block::new(16);
pub const DARK_OAK_PLANKS: Block = Block::new(19);
pub const DEEPSLATE_BRICKS: Block = Block::new(20);
pub const DIORITE: Block = Block::new(21);
pub const DIRT: Block = Block::new(22);
pub const END_STONE_BRICKS: Block = Block::new(23);
pub const FARMLAND: Block = Block::new(24);
pub const GLASS: Block = Block::new(25);
pub const GLOWSTONE: Block = Block::new(26);
pub const GRANITE: Block = Block::new(27);
pub const GRASS_BLOCK: Block = Block::new(28);
pub const GRASS: Block = Block::new(29);
pub const GRAVEL: Block = Block::new(30);
pub const GRAY_CONCRETE: Block = Block::new(31);
pub const GRAY_TERRACOTTA: Block = Block::new(32);
pub const GREEN_STAINED_HARDENED_CLAY: Block = Block::new(33);
pub const GREEN_WOOL: Block = Block::new(34);
pub const HAY_BALE: Block = Block::new(35);
pub const IRON_BARS: Block = Block::new(36);
pub const IRON_BLOCK: Block = Block::new(37);

pub const LADDER: Block = Block::new(260);
pub const LIGHT_BLUE_CONCRETE: Block = Block::new(149);
pub const LIGHT_BLUE_TERRACOTTA: Block = Block::new(41);
pub const LIGHT_GRAY_CONCRETE: Block = Block::new(42);
pub const MOSS_BLOCK: Block = Block::new(43);
pub const MOSSY_COBBLESTONE: Block = Block::new(44);
pub const MUD_BRICKS: Block = Block::new(45);
pub const NETHER_BRICK: Block = Block::new(46);
pub const NETHERITE_BLOCK: Block = Block::new(487);
pub const OAK_FENCE: Block = Block::new(48);
pub const OAK_LEAVES: Block = Block::new(49);
pub const OAK_LOG: Block = Block::new(50);
pub const OAK_PLANKS: Block = Block::new(51);
pub const OAK_SLAB: Block = Block::new(52);
pub const ORANGE_TERRACOTTA: Block = Block::new(53);
pub const PODZOL: Block = Block::new(54);
pub const POLISHED_ANDESITE: Block = Block::new(55);

pub const QUARTZ_BLOCK: Block = Block::new(57);
pub const POLISHED_BLACKSTONE: Block = Block::new(58);
pub const POLISHED_DEEPSLATE: Block = Block::new(59);
pub const POLISHED_DIORITE: Block = Block::new(60);
pub const POLISHED_GRANITE: Block = Block::new(61);

pub const QUARTZ_BRICKS: Block = Block::new(65);
pub const RAIL: Block = Block::new(258);
pub const RED_FLOWER: Block = Block::new(67);

pub const RED_TERRACOTTA: Block = Block::new(69);
pub const RED_WOOL: Block = Block::new(259);
pub const SAND: Block = Block::new(71);
pub const SANDSTONE: Block = Block::new(72);
pub const SCAFFOLDING: Block = Block::new(73);
pub const SMOOTH_QUARTZ: Block = Block::new(74);

pub const SMOOTH_SANDSTONE: Block = Block::new(76);
pub const SMOOTH_STONE: Block = Block::new(77);
pub const SPONGE: Block = Block::new(495);
pub const SPRUCE_LOG: Block = Block::new(79);
pub const SPRUCE_PLANKS: Block = Block::new(80);
pub const STONE_BLOCK_SLAB: Block = Block::new(81);
pub const STONE_BRICK_SLAB: Block = Block::new(82);
pub const STONE_BRICKS: Block = Block::new(83);
pub const STONE: Block = Block::new(84);
pub const TERRACOTTA: Block = Block::new(85);

pub const WATER: Block = Block::new(87);
pub const WHITE_CONCRETE: Block = Block::new(88);
pub const WHITE_FLOWER: Block = Block::new(89);
pub const WHITE_STAINED_GLASS: Block = Block::new(90);
pub const WHITE_TERRACOTTA: Block = Block::new(91);
pub const WHITE_WOOL: Block = Block::new(92);
pub const YELLOW_CONCRETE: Block = Block::new(39);
pub const YELLOW_FLOWER: Block = Block::new(94);
pub const YELLOW_WOOL: Block = Block::new(261);
pub const LIME_CONCRETE: Block = Block::new(190);

pub const BLUE_CONCRETE: Block = Block::new(191);
pub const PURPLE_CONCRETE: Block = Block::new(146);
pub const RED_CONCRETE: Block = Block::new(100);
pub const MAGENTA_CONCRETE: Block = Block::new(173);

pub const YELLOW_TERRACOTTA: Block = Block::new(104);
pub const WAXED_OXIDIZED_COPPER: Block = Block::new(103);
pub const WAXED_COPPER_BLOCK: Block = Block::new(195);
pub const WAXED_EXPOSED_COPPER: Block = Block::new(199);
pub const WAXED_EXPOSED_CHISELED_COPPER: Block = Block::new(354);
pub const WAXED_EXPOSED_CUT_COPPER: Block = Block::new(311);
pub const RED_NETHER_BRICKS: Block = Block::new(68);
pub const CHERRY_LOG: Block = Block::new(230);
pub const CHERRY_LEAVES: Block = Block::new(231);
pub const COBBLESTONE_STAIRS: Block = Block::new(17);
pub const MOSSY_STONE_BRICK_STAIRS: Block = Block::new(56);
pub const MOSSY_COBBLESTONE_STAIRS: Block = Block::new(62);
pub const DEEPSLATE_BRICK_STAIRS: Block = Block::new(63);
pub const POLISHED_DEEPSLATE_STAIRS: Block = Block::new(64);
pub const SPRUCE_STAIRS: Block = Block::new(75);
pub const DARK_OAK_STAIRS: Block = Block::new(86);
pub const RED_NETHER_BRICK_STAIRS: Block = Block::new(312);
pub const ANDESITE_STAIRS: Block = Block::new(374);
pub const WAXED_EXPOSED_CUT_COPPER_STAIRS: Block = Block::new(133);
pub const WAXED_CUT_COPPER_STAIRS: Block = Block::new(390);
pub const WAXED_OXIDIZED_CUT_COPPER_STAIRS: Block = Block::new(102);
pub const SNOW_BLOCK: Block = Block::new(111);

pub const SIGN: Block = Block::new(274);
pub const ANDESITE_WALL: Block = Block::new(114);
pub const STONE_BRICK_WALL: Block = Block::new(115);
pub const CARROTS: Block = Block::new(105);
pub const DARK_OAK_DOOR_LOWER: Block = Block::new(106);
pub const DARK_OAK_DOOR_UPPER: Block = Block::new(107);
pub const POTATOES: Block = Block::new(108);
pub const WHEAT: Block = Block::new(109);
pub const BEDROCK: Block = Block::new(110);
pub const RAIL_NORTH_SOUTH: Block = Block::new(116);
pub const RAIL_EAST_WEST: Block = Block::new(117);
pub const RAIL_ASCENDING_EAST: Block = Block::new(118);
pub const RAIL_ASCENDING_WEST: Block = Block::new(119);
pub const RAIL_ASCENDING_NORTH: Block = Block::new(120);
pub const RAIL_ASCENDING_SOUTH: Block = Block::new(121);
pub const RAIL_NORTH_EAST: Block = Block::new(122);
pub const RAIL_NORTH_WEST: Block = Block::new(123);
pub const RAIL_SOUTH_EAST: Block = Block::new(124);
pub const RAIL_SOUTH_WEST: Block = Block::new(125);
pub const COARSE_DIRT: Block = Block::new(126);
pub const IRON_ORE: Block = Block::new(127);
pub const COAL_ORE: Block = Block::new(128);
pub const GOLD_ORE: Block = Block::new(129);
pub const COPPER_ORE: Block = Block::new(130);
pub const CLAY: Block = Block::new(131);
pub const DIRT_PATH: Block = Block::new(132);

pub const PACKED_ICE: Block = Block::new(134);
pub const MUD: Block = Block::new(135);
pub const DEAD_BUSH: Block = Block::new(136);
pub const TALL_GRASS_BOTTOM: Block = Block::new(137);
pub const TALL_GRASS_TOP: Block = Block::new(138);
pub const CRAFTING_TABLE: Block = Block::new(139);
pub const FURNACE: Block = Block::new(140);
pub const WHITE_CARPET: Block = Block::new(141);
pub const BOOKSHELF: Block = Block::new(142);
pub const OAK_PRESSURE_PLATE: Block = Block::new(268);
pub const OAK_STAIRS: Block = Block::new(144);
pub const WHITE_WALL_BANNER: Block = Block::new(363);
pub const BLUE_WALL_BANNER: Block = Block::new(275);
pub const BLACK_WALL_BANNER: Block = Block::new(277);
pub const RED_WALL_BANNER: Block = Block::new(278);
pub const GREEN_WALL_BANNER: Block = Block::new(285);
pub const MOSSY_STONE_BRICKS: Block = Block::new(150);
pub const DEEPSLATE: Block = Block::new(151);
pub const TUFF: Block = Block::new(152);
pub const COBBLED_DEEPSLATE: Block = Block::new(153);
pub const WATER_CAULDRON: Block = Block::new(286);
pub const CHEST: Block = Block::new(155);
pub const RED_CARPET: Block = Block::new(289);
pub const ANVIL: Block = Block::new(157);
pub const NOTE_BLOCK: Block = Block::new(496);
pub const OAK_DOOR: Block = Block::new(293);
pub const BREWING_STAND: Block = Block::new(160);
pub const RED_BED_NORTH_HEAD: Block = Block::new(161);
pub const RED_BED_NORTH_FOOT: Block = Block::new(162);
pub const RED_BED_EAST_HEAD: Block = Block::new(294);
pub const RED_BED_EAST_FOOT: Block = Block::new(295);
pub const RED_BED_SOUTH_HEAD: Block = Block::new(165);
pub const RED_BED_SOUTH_FOOT: Block = Block::new(166);
pub const RED_BED_WEST_HEAD: Block = Block::new(167);
pub const RED_BED_WEST_FOOT: Block = Block::new(168);
pub const GRAY_STAINED_GLASS: Block = Block::new(169);
pub const LIGHT_GRAY_STAINED_GLASS: Block = Block::new(170);
pub const BROWN_STAINED_GLASS: Block = Block::new(171);
pub const TINTED_GLASS: Block = Block::new(473);
pub const OAK_TRAPDOOR: Block = Block::new(299);
pub const BROWN_CONCRETE: Block = Block::new(174);
pub const BLACK_TERRACOTTA: Block = Block::new(175);
pub const BROWN_TERRACOTTA: Block = Block::new(176);
pub const STONE_BRICK_STAIRS: Block = Block::new(177);
pub const MUD_BRICK_STAIRS: Block = Block::new(178);
pub const POLISHED_BLACKSTONE_BRICK_STAIRS: Block = Block::new(179);
pub const BRICK_STAIRS: Block = Block::new(180);
pub const POLISHED_GRANITE_STAIRS: Block = Block::new(181);
pub const END_STONE_BRICK_STAIRS: Block = Block::new(422);
pub const POLISHED_DIORITE_STAIRS: Block = Block::new(183);
pub const SMOOTH_SANDSTONE_STAIRS: Block = Block::new(184);
pub const QUARTZ_STAIRS: Block = Block::new(185);
pub const POLISHED_ANDESITE_STAIRS: Block = Block::new(186);
pub const NETHER_BRICK_STAIRS: Block = Block::new(187);
pub const BARREL: Block = Block::new(188);
pub const FERN: Block = Block::new(189);
pub const COBWEB: Block = Block::new(301);
pub const CHISELLED_BOOKSHELF_NORTH: Block = Block::new(305);
pub const CHISELLED_BOOKSHELF_EAST: Block = Block::new(316);
pub const CHISELLED_BOOKSHELF_SOUTH: Block = Block::new(320);
pub const CHISELLED_BOOKSHELF_WEST: Block = Block::new(326);
// Backwards-compatible alias (defaults to north-facing)
pub const CHISELLED_BOOKSHELF: Block = CHISELLED_BOOKSHELF_NORTH;

pub const DAMAGED_ANVIL: Block = Block::new(332);
pub const LARGE_FERN_LOWER: Block = Block::new(197);
pub const LARGE_FERN_UPPER: Block = Block::new(198);

pub const END_ROD: Block = Block::new(345);
pub const LIGHTNING_ROD: Block = Block::new(201);
pub const GOLD_BLOCK: Block = Block::new(359);
pub const SEA_LANTERN: Block = Block::new(203);

pub const ORANGE_WOOL: Block = Block::new(360);
pub const BLUE_WOOL: Block = Block::new(361);
pub const GREEN_CONCRETE: Block = Block::new(207);
pub const BRICK_WALL: Block = Block::new(208);
pub const REDSTONE_BLOCK: Block = Block::new(524);
pub const CHAIN_X: Block = Block::new(210);
pub const CHAIN_Z: Block = Block::new(362);
pub const SPRUCE_DOOR_LOWER: Block = Block::new(364);
pub const SPRUCE_DOOR_UPPER: Block = Block::new(365);
pub const SMOOTH_STONE_SLAB: Block = Block::new(214);

pub const LIGHT_GRAY_TERRACOTTA: Block = Block::new(216);
pub const OAK_SLAB_TOP: Block = Block::new(217);
pub const OAK_DOOR_UPPER: Block = Block::new(366);
pub const DARK_OAK_LOG: Block = Block::new(219);
pub const DARK_OAK_LEAVES: Block = Block::new(220);
pub const JUNGLE_LOG: Block = Block::new(221);
pub const JUNGLE_LEAVES: Block = Block::new(222);
pub const ACACIA_LOG: Block = Block::new(223);
pub const ACACIA_LEAVES: Block = Block::new(224);
pub const SPRUCE_LEAVES: Block = Block::new(225);
pub const CYAN_STAINED_GLASS: Block = Block::new(226);
pub const BLUE_STAINED_GLASS: Block = Block::new(227);
pub const LIGHT_BLUE_STAINED_GLASS: Block = Block::new(228);
pub const DAYLIGHT_DETECTOR: Block = Block::new(229);

pub const FLOWER_POT: Block = Block::new(235);
pub const OAK_TRAPDOOR_OPEN_NORTH: Block = Block::new(236);

pub const QUARTZ_SLAB_TOP: Block = Block::new(240);
pub const DARK_OAK_TRAPDOOR: Block = Block::new(241);
pub const SPRUCE_TRAPDOOR: Block = Block::new(242);
pub const BIRCH_TRAPDOOR: Block = Block::new(243);
pub const MUD_BRICK_SLAB: Block = Block::new(244);
pub const BRICK_SLAB: Block = Block::new(245);
pub const POTTED_RED_TULIP: Block = Block::new(246);
pub const POTTED_DANDELION: Block = Block::new(247);
pub const POTTED_BLUE_ORCHID: Block = Block::new(248);

pub const GRAY_CONCRETE_POWDER: Block = Block::new(252);
pub const BROWN_CONCRETE_POWDER: Block = Block::new(348);
pub const CYAN_TERRACOTTA: Block = Block::new(253);
pub const BLACK_WOOL: Block = Block::new(254);
pub const LIGHT_GRAY_WALL_BANNER: Block = Block::new(255);

pub const MANGROVE_LOG: Block = Block::new(0);
pub const MANGROVE_LEAVES: Block = Block::new(233);
pub const AZALEA_LEAVES: Block = Block::new(234);

pub const DIAMOND_ORE: Block = Block::new(249);
pub const REDSTONE_ORE: Block = Block::new(250);
pub const LAPIS_ORE: Block = Block::new(251);

// Underwater bed palette + vegetation (ported from the Teddy fork; ids kept verbatim).
pub const SEAGRASS: Block = Block::new(238);
pub const KELP_PLANT: Block = Block::new(239);
pub const MAGMA_BLOCK: Block = Block::new(318);
pub const SNOW_LAYER: Block = Block::new(40);
pub const KELP: Block = Block::new(66);
pub const TALL_SEAGRASS_BOTTOM: Block = Block::new(70);
pub const TALL_SEAGRASS_TOP: Block = Block::new(93);
pub const SEA_PICKLE: Block = Block::new(95);
pub const SOUL_SAND: Block = Block::new(96);
// Structure-schematic blocks, placed with their original block-states.
pub const SANDSTONE_WALL: Block = Block::new(98);
pub const CUT_SANDSTONE_SLAB: Block = Block::new(99);
pub const SMOOTH_QUARTZ_SLAB: Block = Block::new(143);
pub const SMOOTH_QUARTZ_STAIRS: Block = Block::new(269);
pub const BLACKSTONE_STAIRS: Block = Block::new(270);
pub const BLACKSTONE_WALL: Block = Block::new(271);
pub const DIORITE_WALL: Block = Block::new(272);
pub const IRON_TRAPDOOR: Block = Block::new(101);
pub const JUNGLE_TRAPDOOR: Block = Block::new(113);
pub const BIRCH_FENCE: Block = Block::new(267);
pub const JUNGLE_FENCE: Block = Block::new(276);
pub const BIRCH_FENCE_GATE: Block = Block::new(147);
pub const DARK_OAK_FENCE_GATE: Block = Block::new(148);
pub const BIRCH_DOOR: Block = Block::new(279);
pub const BIRCH_PRESSURE_PLATE: Block = Block::new(280);
pub const STONE_PRESSURE_PLATE: Block = Block::new(281);
pub const BLAST_FURNACE: Block = Block::new(282);
pub const DISPENSER: Block = Block::new(283);
pub const HOPPER: Block = Block::new(284);
pub const GRINDSTONE: Block = Block::new(257);
pub const LANTERN: Block = Block::new(154);
pub const LODESTONE: Block = Block::new(287);
pub const REDSTONE_TORCH: Block = Block::new(288);
pub const STONE_BUTTON: Block = Block::new(156);
pub const CHISELED_POLISHED_BLACKSTONE: Block = Block::new(290);
pub const MOSSY_STONE_BRICK_WALL: Block = Block::new(291);
pub const BAMBOO_STAIRS: Block = Block::new(292);
pub const POLISHED_DEEPSLATE_WALL: Block = Block::new(159);
pub const BLACK_STAINED_GLASS: Block = Block::new(163);
pub const POLISHED_ANDESITE_SLAB: Block = Block::new(164);
pub const END_STONE_BRICK_WALL: Block = Block::new(296);
pub const BAMBOO_SLAB: Block = Block::new(297);
pub const CHISELED_DEEPSLATE: Block = Block::new(298);
pub const POLISHED_DEEPSLATE_SLAB: Block = Block::new(273);
pub const BIRCH_BUTTON: Block = Block::new(300);
pub const COBBLESTONE_SLAB: Block = Block::new(265);
pub const DARK_OAK_SLAB: Block = Block::new(302);
pub const JUNGLE_SLAB: Block = Block::new(303);
pub const JUNGLE_STAIRS: Block = Block::new(304);
pub const NETHER_BRICK_FENCE: Block = Block::new(266);
pub const OAK_BUTTON: Block = Block::new(306);
pub const POWERED_RAIL: Block = Block::new(307);
pub const SPRUCE_FENCE: Block = Block::new(308);
pub const SPRUCE_SLAB: Block = Block::new(309);
pub const ANDESITE_SLAB: Block = Block::new(310);
pub const COBBLED_DEEPSLATE_SLAB: Block = Block::new(215);
pub const COBBLED_DEEPSLATE_STAIRS: Block = Block::new(97);
pub const DARK_OAK_FENCE: Block = Block::new(313);
pub const DARK_OAK_PRESSURE_PLATE: Block = Block::new(314);
pub const GRAY_STAINED_GLASS_PANE: Block = Block::new(192);
pub const GRAY_WALL_BANNER: Block = Block::new(317);
pub const GRAY_WOOL: Block = Block::new(18);
pub const NETHER_WART_BLOCK: Block = Block::new(319);
pub const OAK_FENCE_GATE: Block = Block::new(494);
pub const POLISHED_BASALT: Block = Block::new(321);
pub const POLISHED_BLACKSTONE_BUTTON: Block = Block::new(322);
pub const POLISHED_BLACKSTONE_PRESSURE_PLATE: Block = Block::new(323);
pub const RED_NETHER_BRICK_SLAB: Block = Block::new(324);
pub const SPRUCE_BUTTON: Block = Block::new(325);
pub const SPRUCE_FENCE_GATE: Block = Block::new(194);
pub const ACACIA_TRAPDOOR: Block = Block::new(327);
pub const COMPOSTER: Block = Block::new(328);
pub const CYAN_CARPET: Block = Block::new(329);
pub const DARK_OAK_BUTTON: Block = Block::new(330);
pub const END_STONE_BRICK_SLAB: Block = Block::new(331);
pub const GLASS_PANE: Block = Block::new(196);
pub const GREEN_CARPET: Block = Block::new(333);
pub const LIGHT_BLUE_CARPET: Block = Block::new(334);
pub const NETHER_BRICK_WALL: Block = Block::new(335);
pub const SMOKER: Block = Block::new(336);
pub const SMOOTH_RED_SANDSTONE: Block = Block::new(337);
pub const SMOOTH_RED_SANDSTONE_SLAB: Block = Block::new(338);
pub const BLUE_STAINED_GLASS_PANE: Block = Block::new(339);
pub const CYAN_WOOL: Block = Block::new(340);
pub const LIGHT_GRAY_CARPET: Block = Block::new(341);
pub const MOSSY_COBBLESTONE_SLAB: Block = Block::new(342);
pub const MOSSY_STONE_BRICK_SLAB: Block = Block::new(343);
pub const PRISMARINE: Block = Block::new(344);
pub const STONE_STAIRS: Block = Block::new(200);
pub const TRIPWIRE_HOOK: Block = Block::new(346);
// Tombstone and wind-turbine schematic blocks.
pub const SPRUCE_WALL_SIGN: Block = Block::new(347);
pub const GRANITE_STAIRS: Block = Block::new(232);
pub const DIORITE_STAIRS: Block = Block::new(349);
pub const DEEPSLATE_TILES: Block = Block::new(350);
pub const DEEPSLATE_TILE_SLAB: Block = Block::new(351);
pub const DEEPSLATE_TILE_WALL: Block = Block::new(352);
pub const POLISHED_BLACKSTONE_SLAB: Block = Block::new(353);
pub const POLISHED_DIORITE_SLAB: Block = Block::new(204);
pub const SOUL_LANTERN: Block = Block::new(355);
pub const CHISELED_QUARTZ_BLOCK: Block = Block::new(356);
pub const QUARTZ_PILLAR: Block = Block::new(357);
pub const REDSTONE_WALL_TORCH: Block = Block::new(358);
pub const EMPTY_FLOWER_POT: Block = Block::new(202);
pub const WARPED_SLAB: Block = Block::new(522);
pub const WARPED_STAIRS: Block = Block::new(523);
pub const WARPED_TRAPDOOR: Block = Block::new(211);
pub const STRIPPED_WARPED_STEM: Block = Block::new(525);
pub const STRIPPED_WARPED_HYPHAE: Block = Block::new(526);
/// Invisible and solid: the cell of a thing built of displays, which has no body of its own.
pub const BARRIER: Block = Block::new(527);
pub const LIME_WOOL: Block = Block::new(528);
pub const LIME_CONCRETE_POWDER: Block = Block::new(529);
pub const PALE_OAK_FENCE: Block = Block::new(530);
pub const SMOOTH_SANDSTONE_SLAB: Block = Block::new(531);
pub const WAXED_EXPOSED_COPPER_DOOR: Block = Block::new(532);
pub const WAXED_EXPOSED_COPPER_GRATE: Block = Block::new(533);
pub const WAXED_WEATHERED_CUT_COPPER_SLAB: Block = Block::new(534);
pub const CRIMSON_DOOR: Block = Block::new(535);
pub const ORANGE_STAINED_GLASS_PANE: Block = Block::new(536);
pub const YELLOW_STAINED_GLASS_PANE: Block = Block::new(537);
pub const RED_STAINED_GLASS_PANE: Block = Block::new(538);
pub const BLACK_STAINED_GLASS_PANE: Block = Block::new(539);
pub const GREEN_STAINED_GLASS_PANE: Block = Block::new(540);
pub const CANDLE: Block = Block::new(541);
pub const RED_CANDLE: Block = Block::new(542);
pub const CAMPFIRE: Block = Block::new(543);
pub const PALE_OAK_PLANKS: Block = Block::new(544);
pub const BONE_BLOCK: Block = Block::new(545);
pub const STRIPPED_BIRCH_WOOD: Block = Block::new(546);
pub const MANGROVE_WOOD: Block = Block::new(547);
pub const MUD_BRICK_WALL: Block = Block::new(548);
pub const BROWN_GLAZED_TERRACOTTA: Block = Block::new(549);
pub const POTTED_ALLIUM: Block = Block::new(550);
pub const LIGHT_GRAY_STAINED_GLASS_PANE: Block = Block::new(551);
pub const BROWN_STAINED_GLASS_PANE: Block = Block::new(552);
pub const ORANGE_CONCRETE: Block = Block::new(145);
pub const REDSTONE_LAMP: Block = Block::new(218);
// Reuses the retired open-trapdoor slot.
pub const SUGAR_CANE: Block = Block::new(237);

// Aeroplane livery and jetbridge blocks.
pub const PURPUR_BLOCK: Block = Block::new(368);
pub const PURPUR_SLAB: Block = Block::new(369);
pub const PURPUR_STAIRS: Block = Block::new(370);
pub const CRIMSON_PLANKS: Block = Block::new(371);
pub const CRIMSON_SLAB: Block = Block::new(372);
pub const CRIMSON_STAIRS: Block = Block::new(373);
pub const CHERRY_PLANKS: Block = Block::new(112);
pub const CHERRY_SLAB: Block = Block::new(375);
pub const CHERRY_STAIRS: Block = Block::new(376);
pub const DARK_PRISMARINE: Block = Block::new(377);
pub const DARK_PRISMARINE_SLAB: Block = Block::new(378);
pub const DARK_PRISMARINE_STAIRS: Block = Block::new(379);
pub const WAXED_EXPOSED_CUT_COPPER_SLAB: Block = Block::new(380);
pub const PALE_OAK_TRAPDOOR: Block = Block::new(381);
pub const COAL_BLOCK: Block = Block::new(382);
pub const BLACKSTONE_SLAB: Block = Block::new(383);
pub const IRON_DOOR: Block = Block::new(384);

// Placed by the cave passes (--caves).
pub const LAVA: Block = Block::new(385);
pub const OBSIDIAN: Block = Block::new(386);
pub const ICE: Block = Block::new(387);
pub const BLUE_ICE: Block = Block::new(388);
pub const POWDER_SNOW: Block = Block::new(389);
pub const CALCITE: Block = Block::new(38);
pub const AMETHYST_BLOCK: Block = Block::new(391);
pub const BUDDING_AMETHYST: Block = Block::new(392);
pub const AMETHYST_CLUSTER: Block = Block::new(393);
pub const SMALL_AMETHYST_BUD: Block = Block::new(394);
pub const MEDIUM_AMETHYST_BUD: Block = Block::new(395);
pub const LARGE_AMETHYST_BUD: Block = Block::new(396);
pub const BASALT: Block = Block::new(397);
pub const SMOOTH_BASALT: Block = Block::new(398);
pub const DRIPSTONE_BLOCK: Block = Block::new(399);
pub const POINTED_DRIPSTONE: Block = Block::new(400);
pub const SCULK: Block = Block::new(401);
pub const SCULK_VEIN: Block = Block::new(402);
pub const SCULK_CATALYST: Block = Block::new(403);
pub const SCULK_SENSOR: Block = Block::new(404);
pub const SCULK_SHRIEKER: Block = Block::new(405);
pub const GLOW_LICHEN: Block = Block::new(406);
pub const MOSS_CARPET: Block = Block::new(407);
pub const CAVE_VINES: Block = Block::new(408);
pub const CAVE_VINES_PLANT: Block = Block::new(409);
pub const SPORE_BLOSSOM: Block = Block::new(410);
pub const AZALEA: Block = Block::new(411);
pub const FLOWERING_AZALEA: Block = Block::new(412);
pub const BIG_DRIPLEAF: Block = Block::new(413);
pub const BIG_DRIPLEAF_STEM: Block = Block::new(414);
pub const SMALL_DRIPLEAF_LOWER: Block = Block::new(415);
pub const SMALL_DRIPLEAF_UPPER: Block = Block::new(416);
pub const MYCELIUM: Block = Block::new(417);
pub const RED_MUSHROOM: Block = Block::new(418);
pub const BROWN_MUSHROOM: Block = Block::new(419);
pub const RED_MUSHROOM_BLOCK: Block = Block::new(420);
pub const BROWN_MUSHROOM_BLOCK: Block = Block::new(421);
pub const MUSHROOM_STEM: Block = Block::new(182);
pub const SHROOMLIGHT: Block = Block::new(423);
pub const TUBE_CORAL_BLOCK: Block = Block::new(424);
pub const BRAIN_CORAL_BLOCK: Block = Block::new(425);
pub const BUBBLE_CORAL_BLOCK: Block = Block::new(426);
pub const FIRE_CORAL_BLOCK: Block = Block::new(427);
pub const HORN_CORAL_BLOCK: Block = Block::new(428);
pub const DEAD_TUBE_CORAL_BLOCK: Block = Block::new(429);
pub const DEAD_BRAIN_CORAL_BLOCK: Block = Block::new(430);
pub const DEAD_BUBBLE_CORAL_BLOCK: Block = Block::new(431);
pub const DEAD_FIRE_CORAL_BLOCK: Block = Block::new(432);
pub const DEAD_HORN_CORAL_BLOCK: Block = Block::new(433);
pub const TUBE_CORAL: Block = Block::new(434);
pub const BRAIN_CORAL: Block = Block::new(435);
pub const BUBBLE_CORAL: Block = Block::new(436);
pub const FIRE_CORAL: Block = Block::new(437);
pub const HORN_CORAL: Block = Block::new(438);
pub const TUBE_CORAL_FAN: Block = Block::new(439);
pub const BRAIN_CORAL_FAN: Block = Block::new(440);
pub const BUBBLE_CORAL_FAN: Block = Block::new(441);
pub const FIRE_CORAL_FAN: Block = Block::new(442);
pub const HORN_CORAL_FAN: Block = Block::new(443);
pub const DEEPSLATE_COAL_ORE: Block = Block::new(444);
pub const DEEPSLATE_IRON_ORE: Block = Block::new(445);
pub const DEEPSLATE_COPPER_ORE: Block = Block::new(446);
pub const DEEPSLATE_GOLD_ORE: Block = Block::new(447);
pub const DEEPSLATE_REDSTONE_ORE: Block = Block::new(448);
pub const DEEPSLATE_LAPIS_ORE: Block = Block::new(449);
pub const DEEPSLATE_DIAMOND_ORE: Block = Block::new(450);
pub const CORNFLOWER: Block = Block::new(451);
pub const OXEYE_DAISY: Block = Block::new(452);
pub const ALLIUM: Block = Block::new(453);
pub const LILY_OF_THE_VALLEY: Block = Block::new(454);
pub const RED_TULIP: Block = Block::new(455);
pub const ORANGE_TULIP: Block = Block::new(456);
pub const WHITE_TULIP: Block = Block::new(457);
pub const PINK_TULIP: Block = Block::new(458);
pub const SUNFLOWER_LOWER: Block = Block::new(459);
pub const SUNFLOWER_UPPER: Block = Block::new(460);
pub const LILAC_LOWER: Block = Block::new(461);
pub const LILAC_UPPER: Block = Block::new(462);
pub const ROSE_BUSH_LOWER: Block = Block::new(463);
pub const ROSE_BUSH_UPPER: Block = Block::new(464);
pub const PEONY_LOWER: Block = Block::new(465);
pub const PEONY_UPPER: Block = Block::new(466);
pub const SWEET_BERRY_BUSH: Block = Block::new(467);
pub const PUMPKIN: Block = Block::new(468);
pub const LILY_PAD: Block = Block::new(469);
pub const CACTUS: Block = Block::new(470);
pub const SNOWY_GRASS_BLOCK: Block = Block::new(471);
pub const SNOWY_PODZOL: Block = Block::new(472);
pub const LIGHT_GRAY_CONCRETE_POWDER: Block = Block::new(172);
pub const FLOWERING_AZALEA_LEAVES: Block = Block::new(480);
/// Placed with explicit facing and part properties, like every bed.
pub const WHITE_BED: Block = Block::new(481);
pub const LECTERN: Block = Block::new(482);
pub const CAKE: Block = Block::new(483);
pub const MELON: Block = Block::new(484);
pub const LOOM: Block = Block::new(485);
pub const SMITHING_TABLE: Block = Block::new(486);
/// Invisible light source (level 15): lights an interior without showing a lamp
/// through the windows.
pub const LIGHT: Block = Block::new(47);
/// Dark red clay tile on roofs (Biberschwanz), with its stair and slab.
pub const MANGROVE_PLANKS: Block = Block::new(488);
pub const MANGROVE_STAIRS: Block = Block::new(489);
pub const MANGROVE_SLAB: Block = Block::new(490);
pub const DEEPSLATE_TILE_STAIRS: Block = Block::new(491);
pub const NETHER_BRICK_SLAB: Block = Block::new(492);
pub const WAXED_OXIDIZED_CUT_COPPER_SLAB: Block = Block::new(493);
pub const POLISHED_GRANITE_SLAB: Block = Block::new(193);
/// Pale ochre render on walls.
pub const BIRCH_PLANKS: Block = Block::new(78);
/// Net curtains seen through a window, with white wool.
pub const LIGHT_GRAY_WOOL: Block = Block::new(158);
/// Salmon-pink painted render (Latin America, South Asia, the tropics).
pub const PINK_TERRACOTTA: Block = Block::new(497);
/// Faded green painted render.
pub const LIME_TERRACOTTA: Block = Block::new(498);
pub const NETHERRACK: Block = Block::new(503);
pub const FIRE: Block = Block::new(504);
pub const CRACKED_DEEPSLATE_BRICKS: Block = Block::new(505);
pub const CRACKED_DEEPSLATE_TILES: Block = Block::new(506);
pub const CRACKED_POLISHED_BLACKSTONE_BRICKS: Block = Block::new(507);
pub const CRACKED_NETHER_BRICKS: Block = Block::new(508);
pub const MOSSY_COBBLESTONE_WALL: Block = Block::new(509);
pub const CHAIN_Y: Block = Block::new(510);
pub const PINK_CONCRETE: Block = Block::new(511);
pub const ORANGE_STAINED_GLASS: Block = Block::new(512);
pub const YELLOW_STAINED_GLASS: Block = Block::new(513);
pub const RED_STAINED_GLASS: Block = Block::new(514);
pub const LIME_STAINED_GLASS: Block = Block::new(515);
pub const CHISELED_SANDSTONE: Block = Block::new(516);
pub const CUT_SANDSTONE: Block = Block::new(517);
pub const RAW_GOLD_BLOCK: Block = Block::new(518);
pub const LAPIS_BLOCK: Block = Block::new(519);
pub const RED_SAND: Block = Block::new(520);
pub const RED_SANDSTONE: Block = Block::new(521);
// Sub-256 so farmland sections keep the one-byte storage and its merge fast path.
pub const BEETROOTS: Block = Block::new(205);
pub const WHEAT_YOUNG: Block = Block::new(206);
pub const CARROTS_YOUNG: Block = Block::new(209);
pub const POTATOES_YOUNG: Block = Block::new(212);
pub const BEETROOTS_YOUNG: Block = Block::new(213);
/// A vine clinging to the wall on its north, east, south or west side.
pub const VINES: [Block; 4] = [
    Block::new(499),
    Block::new(500),
    Block::new(501),
    Block::new(502),
];
/// Snow layers by depth in eighths of a block, one to seven.
pub const SNOW_LAYERS: [Block; 7] = [
    SNOW_LAYER,
    Block::new(474),
    Block::new(475),
    Block::new(476),
    Block::new(477),
    Block::new(478),
    Block::new(479),
];

/// Maps a block to a stair variant in the same colour family.
#[inline]
pub fn get_stair_block_for_material(material: Block) -> Block {
    match material {
        // Stone family
        STONE_BRICKS => STONE_BRICK_STAIRS,
        STONE => COBBLESTONE_STAIRS,
        COBBLESTONE => COBBLESTONE_STAIRS,
        MOSSY_COBBLESTONE => MOSSY_COBBLESTONE_STAIRS,
        MOSSY_STONE_BRICKS => MOSSY_STONE_BRICK_STAIRS,
        CRACKED_STONE_BRICKS => STONE_BRICK_STAIRS,
        CHISELED_STONE_BRICKS => STONE_BRICK_STAIRS,
        TUFF => COBBLESTONE_STAIRS,
        ANDESITE => ANDESITE_STAIRS,
        POLISHED_ANDESITE => POLISHED_ANDESITE_STAIRS,
        SMOOTH_STONE => POLISHED_ANDESITE_STAIRS,
        DIORITE => POLISHED_DIORITE_STAIRS,
        POLISHED_DIORITE => POLISHED_DIORITE_STAIRS,
        LIGHT_GRAY_CONCRETE_POWDER => POLISHED_ANDESITE_STAIRS,

        // Dark stone family
        DEEPSLATE => DEEPSLATE_BRICK_STAIRS,
        DEEPSLATE_BRICKS => DEEPSLATE_BRICK_STAIRS,
        POLISHED_DEEPSLATE => POLISHED_DEEPSLATE_STAIRS,
        COBBLED_DEEPSLATE => COBBLED_DEEPSLATE_STAIRS,
        DEEPSLATE_TILES => DEEPSLATE_TILE_STAIRS,
        BLACKSTONE => POLISHED_BLACKSTONE_BRICK_STAIRS,
        POLISHED_BLACKSTONE => POLISHED_BLACKSTONE_BRICK_STAIRS,
        POLISHED_BLACKSTONE_BRICKS => POLISHED_BLACKSTONE_BRICK_STAIRS,
        BLACK_TERRACOTTA => POLISHED_BLACKSTONE_BRICK_STAIRS,

        // Warm reds and browns
        BRICK => BRICK_STAIRS,
        TERRACOTTA => GRANITE_STAIRS,
        ORANGE_TERRACOTTA => BRICK_STAIRS,
        RED_TERRACOTTA => BRICK_STAIRS,
        GRANITE => GRANITE_STAIRS,
        POLISHED_GRANITE => POLISHED_GRANITE_STAIRS,

        // Mud and earth tones
        MUD_BRICKS => MUD_BRICK_STAIRS,
        MUD => MUD_BRICK_STAIRS,
        BROWN_CONCRETE => MUD_BRICK_STAIRS,
        BROWN_CONCRETE_POWDER => MUD_BRICK_STAIRS,
        BROWN_TERRACOTTA => MUD_BRICK_STAIRS,
        GRAY_TERRACOTTA => MUD_BRICK_STAIRS,
        LIGHT_GRAY_TERRACOTTA => MUD_BRICK_STAIRS,

        // White and pale tones
        WHITE_TERRACOTTA => QUARTZ_STAIRS,
        MUSHROOM_STEM | CALCITE => QUARTZ_STAIRS,
        // Painted render: white-painted trim.
        PINK_TERRACOTTA | LIME_TERRACOTTA => QUARTZ_STAIRS,
        LIGHT_BLUE_TERRACOTTA => POLISHED_DIORITE_STAIRS,

        // Cool blues / cyan get dark stone stairs
        BLUE_TERRACOTTA => DEEPSLATE_BRICK_STAIRS,
        CYAN_TERRACOTTA => DEEPSLATE_BRICK_STAIRS,

        // Yellow and sand tones
        END_STONE_BRICKS => END_STONE_BRICK_STAIRS,
        YELLOW_TERRACOTTA => SMOOTH_SANDSTONE_STAIRS,
        SANDSTONE => SMOOTH_SANDSTONE_STAIRS,
        SMOOTH_SANDSTONE => SMOOTH_SANDSTONE_STAIRS,

        // Whites and quartz
        QUARTZ_BLOCK => QUARTZ_STAIRS,
        QUARTZ_BRICKS => POLISHED_DIORITE_STAIRS,
        SMOOTH_QUARTZ => SMOOTH_QUARTZ_STAIRS,
        WHITE_CONCRETE => QUARTZ_STAIRS,
        GLASS => QUARTZ_STAIRS,

        // Greys and concretes
        GRAY_CONCRETE => POLISHED_BLACKSTONE_BRICK_STAIRS,
        LIGHT_GRAY_CONCRETE => STONE_BRICK_STAIRS,
        BLACK_CONCRETE => POLISHED_BLACKSTONE_BRICK_STAIRS,
        LIGHT_BLUE_CONCRETE => POLISHED_DIORITE_STAIRS,
        CYAN_CONCRETE => DEEPSLATE_BRICK_STAIRS,
        GREEN_CONCRETE => MOSSY_COBBLESTONE_STAIRS,
        DARK_PRISMARINE => DARK_PRISMARINE_STAIRS,

        // Nether brick family
        NETHER_BRICK => NETHER_BRICK_STAIRS,
        RED_NETHER_BRICKS => RED_NETHER_BRICK_STAIRS,

        // Copper family
        WAXED_OXIDIZED_COPPER => WAXED_OXIDIZED_CUT_COPPER_STAIRS,
        WAXED_COPPER_BLOCK => WAXED_CUT_COPPER_STAIRS,
        WAXED_EXPOSED_COPPER => WAXED_EXPOSED_CUT_COPPER_STAIRS,
        WAXED_EXPOSED_CHISELED_COPPER => WAXED_EXPOSED_CUT_COPPER_STAIRS,
        WAXED_EXPOSED_CUT_COPPER => WAXED_EXPOSED_CUT_COPPER_STAIRS,

        // Wood family
        MANGROVE_PLANKS => MANGROVE_STAIRS,
        CHERRY_PLANKS => CHERRY_STAIRS,
        BIRCH_PLANKS => SMOOTH_SANDSTONE_STAIRS,
        PALE_OAK_PLANKS => SMOOTH_QUARTZ_STAIRS,
        OAK_PLANKS => OAK_STAIRS,
        SPRUCE_PLANKS => SPRUCE_STAIRS,
        DARK_OAK_PLANKS => DARK_OAK_STAIRS,
        OAK_LOG => OAK_STAIRS,
        SPRUCE_LOG => SPRUCE_STAIRS,

        // Misc
        IRON_BLOCK => POLISHED_DIORITE_STAIRS,
        NETHERITE_BLOCK => POLISHED_BLACKSTONE_BRICK_STAIRS,
        HAY_BALE => OAK_STAIRS,
        GRAVEL => COBBLESTONE_STAIRS,
        GRASS_BLOCK => MOSSY_COBBLESTONE_STAIRS,
        MOSS_BLOCK => MOSSY_COBBLESTONE_STAIRS,

        _ => STONE_BRICK_STAIRS,
    }
}

/// Returns a matching slab block for the given wall material.
/// Used for floor-level ledges and cornices in building depth features.
/// Always gives one; `rooftops::own_colour_slab` only where a slab comes in the block's colour.
pub fn get_slab_block_for_material(material: Block) -> Block {
    match material {
        STONE_BRICKS | CHISELED_STONE_BRICKS | CRACKED_STONE_BRICKS => STONE_BRICK_SLAB,
        BRICK | BROWN_TERRACOTTA | BROWN_CONCRETE_POWDER | RED_TERRACOTTA => BRICK_SLAB,
        GRANITE | POLISHED_GRANITE | TERRACOTTA => POLISHED_GRANITE_SLAB,
        MUD_BRICKS | WHITE_TERRACOTTA | GRAY_TERRACOTTA | LIGHT_BLUE_TERRACOTTA => MUD_BRICK_SLAB,
        OAK_PLANKS | OAK_LOG => OAK_SLAB,
        SPRUCE_PLANKS => SPRUCE_SLAB,
        DARK_OAK_PLANKS => DARK_OAK_SLAB,
        QUARTZ_BLOCK | QUARTZ_BRICKS | WHITE_CONCRETE | MUSHROOM_STEM | CALCITE
        | PINK_TERRACOTTA | LIME_TERRACOTTA => QUARTZ_SLAB_TOP,
        POLISHED_ANDESITE => POLISHED_ANDESITE_SLAB,
        ANDESITE => ANDESITE_SLAB,
        SMOOTH_STONE | GRAY_CONCRETE | LIGHT_GRAY_CONCRETE | LIGHT_GRAY_CONCRETE_POWDER => {
            SMOOTH_STONE_SLAB
        }
        // Roof coverings: the slab of the same texture as the stair.
        DEEPSLATE_BRICKS | POLISHED_DEEPSLATE => POLISHED_DEEPSLATE_SLAB,
        DEEPSLATE_TILES => DEEPSLATE_TILE_SLAB,
        COBBLED_DEEPSLATE => COBBLED_DEEPSLATE_SLAB,
        POLISHED_BLACKSTONE_BRICKS | POLISHED_BLACKSTONE => POLISHED_BLACKSTONE_SLAB,
        BLACKSTONE => BLACKSTONE_SLAB,
        RED_NETHER_BRICKS => RED_NETHER_BRICK_SLAB,
        NETHER_BRICK => NETHER_BRICK_SLAB,
        DARK_PRISMARINE => DARK_PRISMARINE_SLAB,
        WAXED_OXIDIZED_COPPER => WAXED_OXIDIZED_CUT_COPPER_SLAB,
        MANGROVE_PLANKS => MANGROVE_SLAB,
        CHERRY_PLANKS => CHERRY_SLAB,
        BIRCH_PLANKS => CUT_SANDSTONE_SLAB,
        PALE_OAK_PLANKS => SMOOTH_QUARTZ_SLAB,
        SANDSTONE | SMOOTH_SANDSTONE => SMOOTH_SANDSTONE_SLAB,
        _ => STONE_BRICK_SLAB,
    }
}

/// Returns a matching wall piece block (thin wall) for the given wall material.
/// Used for parapets and decorative wall elements in building depth features.
pub fn get_wall_piece_for_material(material: Block) -> Block {
    match material {
        STONE_BRICKS
        | CHISELED_STONE_BRICKS
        | CRACKED_STONE_BRICKS
        | POLISHED_ANDESITE
        | SMOOTH_STONE
        | POLISHED_DEEPSLATE
        | DEEPSLATE_BRICKS => STONE_BRICK_WALL,
        BRICK | BROWN_TERRACOTTA | BROWN_CONCRETE_POWDER | MUD_BRICKS | WHITE_TERRACOTTA => {
            BRICK_WALL
        }
        ANDESITE
        | GRAY_CONCRETE
        | LIGHT_GRAY_CONCRETE
        | LIGHT_GRAY_CONCRETE_POWDER
        | CYAN_TERRACOTTA => ANDESITE_WALL,
        SANDSTONE | SMOOTH_SANDSTONE => SANDSTONE_WALL,
        MUSHROOM_STEM | CALCITE => DIORITE_WALL,
        _ => COBBLESTONE_WALL,
    }
}

// Window glass. Seen from the street a window reads grey to black; the tinted,
// brown and blue glass this once drew from looked like coloured panels.
// Repeats weight an entry.
pub static WINDOW_VARIATIONS: [Block; 5] = [
    GRAY_STAINED_GLASS,
    LIGHT_GRAY_STAINED_GLASS,
    GRAY_STAINED_GLASS,
    LIGHT_GRAY_STAINED_GLASS,
    GLASS,
];

// Residential window options
pub static RESIDENTIAL_WINDOW_OPTIONS: [Block; 5] = [
    GRAY_STAINED_GLASS,
    LIGHT_GRAY_STAINED_GLASS,
    GRAY_STAINED_GLASS,
    LIGHT_GRAY_STAINED_GLASS,
    GLASS,
];

// Institutional window options (offices, shops, schools, hospitals).
pub static INSTITUTIONAL_WINDOW_OPTIONS: [Block; 4] = [
    GRAY_STAINED_GLASS,
    LIGHT_GRAY_STAINED_GLASS,
    GRAY_STAINED_GLASS,
    BLACK_STAINED_GLASS,
];

// Hospitality window options (hotel, restaurant).
pub static HOSPITALITY_WINDOW_OPTIONS: [Block; 4] = [
    GRAY_STAINED_GLASS,
    LIGHT_GRAY_STAINED_GLASS,
    GRAY_STAINED_GLASS,
    BLACK_STAINED_GLASS,
];

// Industrial window options
pub static INDUSTRIAL_WINDOW_OPTIONS: [Block; 3] =
    [GRAY_STAINED_GLASS, LIGHT_GRAY_STAINED_GLASS, GLASS];

// Glass of the windowed tower families: grey and black, cyan on some
// contemporary towers.
pub static TOWER_WINDOW_OPTIONS: [Block; 5] = [
    GRAY_STAINED_GLASS,
    GRAY_STAINED_GLASS,
    LIGHT_GRAY_STAINED_GLASS,
    BLACK_STAINED_GLASS,
    CYAN_STAINED_GLASS,
];

// Religious window options (stained glass).
pub static RELIGIOUS_WINDOW_OPTIONS: [Block; 5] = [
    BLUE_STAINED_GLASS,
    CYAN_STAINED_GLASS,
    LIGHT_BLUE_STAINED_GLASS,
    BROWN_STAINED_GLASS,
    WHITE_STAINED_GLASS,
];

// Farm window options, plain glazing since barns don't get tinted variety.
pub static FARM_WINDOW_OPTIONS: [Block; 3] = [GLASS, WHITE_STAINED_GLASS, LIGHT_GRAY_STAINED_GLASS];

// Historic window options (clear, slightly aged glazing).
pub static HISTORIC_WINDOW_OPTIONS: [Block; 3] =
    [LIGHT_GRAY_STAINED_GLASS, GRAY_STAINED_GLASS, GLASS];

// Floor block options for buildings
pub static FLOOR_BLOCK_OPTIONS: [Block; 8] = [
    WHITE_CONCRETE,
    GRAY_CONCRETE,
    LIGHT_GRAY_CONCRETE,
    POLISHED_ANDESITE,
    SMOOTH_STONE,
    STONE_BRICKS,
    MUD_BRICKS,
    OAK_PLANKS,
];

// Random floor block selection (non-deterministic, for backwards compatibility)
pub fn get_random_floor_block() -> Block {
    use rand::RngExt;
    let mut rng = rand::rng();
    FLOOR_BLOCK_OPTIONS[rng.random_range(0..FLOOR_BLOCK_OPTIONS.len())]
}

/// Deterministic floor block selection using provided RNG
pub fn get_floor_block_with_rng(rng: &mut impl rand::RngExt) -> Block {
    FLOOR_BLOCK_OPTIONS[rng.random_range(0..FLOOR_BLOCK_OPTIONS.len())]
}

// Wall of an untyped building where no regional palette applies. Plain
// masonry, render and concrete only: nether, end and blackstone blocks read as
// fantasy, light blue terracotta as a painted toy.
pub fn get_fallback_building_block(rng: &mut impl rand::RngExt) -> Block {
    let fallback_options = [
        BRICK,
        BROWN_CONCRETE,
        BROWN_TERRACOTTA,
        CYAN_TERRACOTTA,
        GRAY_CONCRETE,
        GRAY_TERRACOTTA,
        LIGHT_GRAY_CONCRETE,
        MUD_BRICKS,
        MUSHROOM_STEM,
        POLISHED_ANDESITE,
        POLISHED_GRANITE,
        QUARTZ_BLOCK,
        QUARTZ_BRICKS,
        SANDSTONE,
        SMOOTH_SANDSTONE,
        SMOOTH_STONE,
        STONE_BRICKS,
        WHITE_CONCRETE,
        WHITE_TERRACOTTA,
    ];
    fallback_options[rng.random_range(0..fallback_options.len())]
}

// Function to get a random castle wall block
pub fn get_castle_wall_block(rng: &mut impl rand::RngExt) -> Block {
    let castle_wall_options = [
        STONE_BRICKS,
        CHISELED_STONE_BRICKS,
        CRACKED_STONE_BRICKS,
        COBBLESTONE,
        MOSSY_COBBLESTONE,
        DEEPSLATE_BRICKS,
        POLISHED_ANDESITE,
        ANDESITE,
        SMOOTH_STONE,
        BRICK,
    ];
    castle_wall_options[rng.random_range(0..castle_wall_options.len())]
}

/// Maps an OSM building:material to a wall block, or None if unrecognized.
pub fn get_wall_block_for_material(material: &str, rng: &mut impl rand::RngExt) -> Option<Block> {
    let normalized: String = material
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect();

    let options: &[Block] = match normalized.as_str() {
        "brick" | "bricks" | "redbrick" => &[BRICK, BRICK, BRICK, POLISHED_GRANITE],
        // `hard` and `block` are among the most common building:material values.
        "stone" | "naturalstone" | "hard" => {
            &[STONE_BRICKS, SMOOTH_STONE, POLISHED_ANDESITE, ANDESITE]
        }
        // Building limestone is cream to buff.
        "limestone" => &[MUSHROOM_STEM, SMOOTH_SANDSTONE, CALCITE],
        "sandstone" => &[SMOOTH_SANDSTONE, SMOOTH_SANDSTONE, SANDSTONE],
        "marble" => &[QUARTZ_BLOCK, CALCITE, POLISHED_DIORITE],
        // Most building granite is grey; Minecraft's granite is the pink kind.
        "granite" => &[
            POLISHED_ANDESITE,
            POLISHED_ANDESITE,
            LIGHT_GRAY_CONCRETE,
            POLISHED_GRANITE,
        ],
        "slate" => &[DEEPSLATE_BRICKS, POLISHED_DEEPSLATE, POLISHED_BLACKSTONE],
        "concrete"
        | "reinforcedconcrete"
        | "cementblock"
        | "cement"
        | "breezeblock"
        | "concreteblock"
        | "concreteblocks"
        | "block"
        | "concretemasonryunit" => &[
            LIGHT_GRAY_CONCRETE,
            LIGHT_GRAY_CONCRETE,
            SMOOTH_STONE,
            WHITE_CONCRETE,
        ],
        // Pale render: white, cream, peach.
        "plaster" | "stucco" | "render" | "rendering" | "limerender" | "plastered" => &[
            WHITE_CONCRETE,
            WHITE_CONCRETE,
            WHITE_TERRACOTTA,
            SMOOTH_SANDSTONE,
            MUSHROOM_STEM,
        ],
        // timber_framing normalizes to "timberframing", which this arm was missing.
        "wood" | "timber" | "timberframe" | "timberframing" | "timberplanks" | "halftimber"
        | "halftimbered" | "loghouse" | "logs" | "bamboo" => {
            &[OAK_PLANKS, SPRUCE_PLANKS, DARK_OAK_PLANKS, OAK_LOG]
        }
        "reed" => &[HAY_BALE],
        "metal" | "steel" | "iron" | "aluminium" | "aluminum" | "corrugatedsteel"
        | "corrugatediron" | "corrugatedmetal" | "tin" | "sheetmetal" | "metalsheet"
        | "metalplates" => &[IRON_BLOCK, LIGHT_GRAY_CONCRETE, GRAY_CONCRETE],
        "copper" | "oxidisedcopper" | "oxidizedcopper" | "patina" | "verdigris" => &[
            WAXED_OXIDIZED_COPPER,
            WAXED_EXPOSED_COPPER,
            WAXED_COPPER_BLOCK,
        ],
        // Curtain glass is tinted, often grey or teal; clear glass reads as no wall.
        "glass" => &[
            GRAY_STAINED_GLASS,
            LIGHT_GRAY_STAINED_GLASS,
            CYAN_STAINED_GLASS,
            BLACK_STAINED_GLASS,
        ],
        "mirror" | "solarpanels" => &[GRAY_STAINED_GLASS, CYAN_STAINED_GLASS, BLACK_STAINED_GLASS],
        "tiles" | "tile" | "rooftiles" | "ceramictiles" | "ceramic" | "terracotta" => &[
            WHITE_TERRACOTTA,
            BROWN_TERRACOTTA,
            RED_TERRACOTTA,
            ORANGE_TERRACOTTA,
        ],
        "mud" | "adobe" | "earth" | "clay" | "rammedearth" | "cob" | "loam" => {
            &[MUD_BRICKS, BROWN_TERRACOTTA, BROWN_CONCRETE]
        }
        "thatch" | "straw" => &[HAY_BALE],
        "asbestos" | "asbestoscement" | "fibrecement" | "fibercement" => {
            &[LIGHT_GRAY_CONCRETE, GRAY_CONCRETE]
        }
        "vinyl" | "siding" | "vinylsiding" | "weatherboard" | "weatherboarding" | "clapboard" => {
            &[OAK_PLANKS, SPRUCE_PLANKS, WHITE_CONCRETE]
        }
        "panel" | "panels" | "panelling" | "paneling" | "panelhouse" | "prefab"
        | "prefabricated" => &[LIGHT_GRAY_CONCRETE, GRAY_CONCRETE, WHITE_CONCRETE],
        "plastic" | "light" => &[WHITE_CONCRETE, LIGHT_GRAY_CONCRETE, QUARTZ_BLOCK, GLASS],
        "mixed" | "masonry" => &[STONE_BRICKS, BRICK, SMOOTH_STONE, COBBLESTONE],
        "pebbledash" => &[ANDESITE, COBBLESTONE, STONE_BRICKS],
        _ => return None,
    };

    Some(options[rng.random_range(0..options.len())])
}

/// Maps an OSM roof:material to a roof block, or None if unrecognized.
pub fn get_roof_block_for_material(material: &str, rng: &mut impl rand::RngExt) -> Option<Block> {
    let normalized: String = material
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect();

    let options: &[Block] = match normalized.as_str() {
        "glass" | "glazing" | "acrylicglass" | "mirror" => {
            &[GLASS, WHITE_STAINED_GLASS, LIGHT_GRAY_STAINED_GLASS]
        }
        "tile" | "tiles" | "rooftile" | "rooftiles" | "ceramic" | "ceramictiles" | "claytile"
        | "claytiles" | "cementtile" | "terracotta" => &[RED_TERRACOTTA, BRICK, BRICK, TERRACOTTA],
        "slate" | "slates" => &[COBBLED_DEEPSLATE, DEEPSLATE_TILES],
        "metal"
        | "steel"
        | "aluminium"
        | "aluminum"
        | "corrugatedsteel"
        | "corrugatediron"
        | "corrugatedmetal"
        | "corrugatedironsheets"
        | "corrugated"
        | "cgi"
        | "tin"
        | "ironsheet"
        | "ironsheets"
        | "sheetmetal"
        | "metalsheet"
        | "metalplates" => &[
            POLISHED_ANDESITE,
            SMOOTH_STONE,
            LIGHT_GRAY_CONCRETE,
            IRON_BLOCK,
        ],
        // Zinc and lead weather to a light blue-grey.
        "zinc" | "zink" | "lead" => &[POLISHED_ANDESITE, POLISHED_ANDESITE, STONE_BRICKS],
        "copper" => &[WAXED_OXIDIZED_COPPER],
        "concrete" | "reinforcedconcrete" | "rcc" | "concerte" | "cement" | "concreteslab" => {
            &[LIGHT_GRAY_CONCRETE, GRAY_CONCRETE, SMOOTH_STONE]
        }
        "wood" | "timber" | "shingle" | "shingles" | "woodshingle" | "woodshingles" => {
            &[OAK_PLANKS, SPRUCE_PLANKS, DARK_OAK_PLANKS]
        }
        "thatch" | "straw" | "reed" | "reeds" | "palmleaves" => &[HAY_BALE],
        "asphalt" | "bitumen" | "tar" | "tarpaper" | "rolledasphalt" | "rolledroofing"
        | "asphaltshingle" | "asphaltshingles" | "roofingfelt" => &[
            COBBLED_DEEPSLATE,
            DEEPSLATE_TILES,
            POLISHED_BLACKSTONE_BRICKS,
        ],
        "stone" => &[STONE_BRICKS, SMOOTH_STONE, ANDESITE],
        "gravel" => &[GRAVEL],
        "grass" | "green" | "vegetation" | "greenroof" | "sod" => &[GRASS_BLOCK, MOSS_BLOCK],
        "eternit" | "asbestos" | "fibrecement" | "fibercement" => {
            &[POLISHED_ANDESITE, COBBLED_DEEPSLATE, DEEPSLATE_TILES]
        }
        "plastic" => &[LIGHT_GRAY_CONCRETE, GRAY_CONCRETE, WHITE_CONCRETE, GLASS],
        // These blocks share one stair variant, so pitched panel roofs stay uniform.
        "solarpanels" | "photovoltaic" => &[BLACK_CONCRETE, BLACKSTONE, POLISHED_BLACKSTONE],
        _ => return None,
    };

    Some(options[rng.random_range(0..options.len())])
}

#[cfg(test)]
mod material_tests {
    use super::*;
    use rand::rngs::ChaCha8Rng;
    use rand::SeedableRng;

    fn rng() -> ChaCha8Rng {
        ChaCha8Rng::seed_from_u64(1)
    }

    // Equal states share one compound, and the table does not keep it alive on its own.
    #[test]
    fn interned_states_are_shared_and_then_released() {
        // A key no other test uses, so nothing else holds this state meanwhile.
        let state = || fastnbt::nbt!({ "facing": "north", "interner_test": "released" });
        let a = intern_props(state());
        let b = intern_props(state());
        assert!(Arc::ptr_eq(&a, &b));
        let gone = Arc::downgrade(&a);
        drop((a, b));
        assert!(gone.upgrade().is_none(), "the table must not own the state");
        // Asking again builds it afresh rather than handing back a dead entry.
        let again = intern_props(state());
        assert_eq!(again.as_ref(), &state());
    }

    // Every flip of one stair state shares a compound, and the flip still reads half=top.
    #[test]
    fn top_stairs_share_one_compound_per_state() {
        let flip = |facing, shape| {
            top_stair(create_stair_with_properties(OAK_STAIRS, facing, shape))
                .properties
                .unwrap()
        };
        let a = flip(StairFacing::North, StairShape::Straight);
        let b = flip(StairFacing::North, StairShape::Straight);
        assert!(Arc::ptr_eq(&a, &b));
        let Value::Compound(map) = a.as_ref() else {
            panic!("not a compound");
        };
        assert_eq!(map.get("half"), Some(&Value::String("top".into())));
        assert_eq!(map.get("facing"), Some(&Value::String("north".into())));

        let c = flip(StairFacing::North, StairShape::OuterLeft);
        let d = flip(StairFacing::South, StairShape::Straight);
        assert!(!Arc::ptr_eq(&a, &c) && !Arc::ptr_eq(&a, &d));
    }

    #[test]
    fn widely_placed_blocks_keep_compact_ids() {
        // Lights hang in every empty building and these walls, trims and
        // curtains cover whole districts: each must keep sections compact.
        for block in [
            LIGHT,
            CALCITE,
            MUSHROOM_STEM,
            BIRCH_PLANKS,
            LIGHT_GRAY_CONCRETE_POWDER,
            LIGHT_GRAY_WOOL,
            POLISHED_DIORITE_SLAB,
            COBBLED_DEEPSLATE_STAIRS,
            GRAY_WOOL,
            POLISHED_GRANITE_SLAB,
            GRANITE_STAIRS,
            COBBLED_DEEPSLATE_SLAB,
            SMOOTH_QUARTZ_SLAB,
            CHERRY_PLANKS,
            // Glass skins: tints, backpans, mullions and transoms.
            GRAY_STAINED_GLASS,
            BLACK_STAINED_GLASS,
            CYAN_STAINED_GLASS,
            LIGHT_GRAY_STAINED_GLASS,
            CYAN_TERRACOTTA,
            GRAY_TERRACOTTA,
            BROWN_TERRACOTTA,
            POLISHED_DEEPSLATE,
            ANDESITE_WALL,
            POLISHED_DEEPSLATE_WALL,
            POLISHED_ANDESITE_SLAB,
            // Masonry tower shafts: dark glass and spandrel panels.
            BLACK_TERRACOTTA,
            POLISHED_BLACKSTONE,
            // Shades of tagged brick and stone, and crown louvres.
            TUFF,
            LIGHT_GRAY_TERRACOTTA,
            QUARTZ_BRICKS,
            IRON_TRAPDOOR,
        ] {
            assert!(block.id() < 256, "{} has id {}", block.name(), block.id());
        }
    }

    #[test]
    fn newly_added_wall_materials_resolve() {
        // High-use building:material values that previously returned None.
        for m in [
            "hard",
            "block",
            "plastered",
            "metal_plates",
            "concrete masonry unit",
            "slate",
            "sandstone",
            "limestone",
            "marble",
            "mixed",
            "masonry",
            "pebbledash",
            "mirror",
            "timber_framing",
            "timber framing",
            "timber_planks",
        ] {
            assert!(
                get_wall_block_for_material(m, &mut rng()).is_some(),
                "wall material {m} should resolve"
            );
        }
    }

    #[test]
    fn newly_added_roof_materials_resolve() {
        for m in [
            "copper",
            "palm_leaves",
            "asphalt_shingle",
            "plastic",
            "acrylic_glass",
            "solar_panels",
            "photovoltaic",
            "rcc",
            "cement",
            "zink",
            "cgi",
            "corrugated",
            "roof_tile",
            "asphalt_shingles",
            "roofing_felt",
            "mirror",
        ] {
            assert!(
                get_roof_block_for_material(m, &mut rng()).is_some(),
                "roof material {m} should resolve"
            );
        }
    }

    #[test]
    fn underscore_and_space_normalization_holds() {
        // The normalizer strips spaces/underscores/hyphens and lowercases.
        assert_eq!(
            get_wall_block_for_material("Metal_Plates", &mut rng()),
            get_wall_block_for_material("metalplates", &mut rng()),
        );
        assert_eq!(
            get_roof_block_for_material("asphalt_shingle", &mut rng()),
            get_roof_block_for_material("asphaltshingle", &mut rng()),
        );
    }

    #[test]
    fn brick_is_never_nether_brick() {
        for seed in 0..100 {
            let mut r = ChaCha8Rng::seed_from_u64(seed);
            for m in ["brick", "bricks", "red_brick"] {
                let b = get_wall_block_for_material(m, &mut r).unwrap();
                assert!(matches!(b, BRICK | POLISHED_GRANITE), "{m}: {}", b.name());
            }
            let tile = get_roof_block_for_material("roof_tiles", &mut r).unwrap();
            assert!(
                !matches!(tile, NETHER_BRICK | RED_NETHER_BRICKS | MUD_BRICKS),
                "roof tiles drew {}",
                tile.name()
            );
        }
    }

    #[test]
    fn unknown_materials_still_return_none() {
        assert!(get_wall_block_for_material("notamaterial", &mut rng()).is_none());
        assert!(get_roof_block_for_material("notamaterial", &mut rng()).is_none());
    }

    /// The distinct block kinds that common generator paths can emit into one
    /// section must still fit the section-local paletted representation.
    #[test]
    fn common_generator_block_set_fits_paletted_storage() {
        let mut blocks = std::collections::BTreeSet::new();

        for table in [
            (&WINDOW_VARIATIONS[..], "WINDOW_VARIATIONS"),
            (
                &RESIDENTIAL_WINDOW_OPTIONS[..],
                "RESIDENTIAL_WINDOW_OPTIONS",
            ),
            (
                &INSTITUTIONAL_WINDOW_OPTIONS[..],
                "INSTITUTIONAL_WINDOW_OPTIONS",
            ),
            (
                &HOSPITALITY_WINDOW_OPTIONS[..],
                "HOSPITALITY_WINDOW_OPTIONS",
            ),
            (&INDUSTRIAL_WINDOW_OPTIONS[..], "INDUSTRIAL_WINDOW_OPTIONS"),
            (&RELIGIOUS_WINDOW_OPTIONS[..], "RELIGIOUS_WINDOW_OPTIONS"),
            (&FLOOR_BLOCK_OPTIONS[..], "FLOOR_BLOCK_OPTIONS"),
            (
                crate::celestial::PLANETARY_SURFACE_BLOCKS,
                "PLANETARY_SURFACE_BLOCKS",
            ),
        ] {
            for &block in table.0 {
                blocks.insert(block);
            }
        }

        for block in crate::block_palette::all_building_palette_blocks() {
            blocks.insert(block);
        }

        // Every named block can flow through the material -> stair/slab/wall
        // derivations, so walk the whole assigned id space rather than a sample.
        for id in 0..crate::block_definitions::FIRST_DRAWN_ID {
            let material = Block::from_raw_id(id);
            if material.try_name().is_none() {
                continue;
            }
            blocks.insert(get_stair_block_for_material(material));
            blocks.insert(get_slab_block_for_material(material));
            blocks.insert(get_wall_piece_for_material(material));
        }

        // The random pickers draw from inline option arrays, so sample each one
        // often enough to reach every entry.
        for seed in 0..64 {
            let mut r = ChaCha8Rng::seed_from_u64(seed);
            blocks.insert(get_fallback_building_block(&mut r));
            blocks.insert(get_castle_wall_block(&mut r));
            blocks.insert(get_floor_block_with_rng(&mut r));
            for material in WALL_MATERIALS {
                if let Some(block) = get_wall_block_for_material(material, &mut r) {
                    blocks.insert(block);
                }
            }
            for material in ROOF_MATERIALS {
                if let Some(block) = get_roof_block_for_material(material, &mut r) {
                    blocks.insert(block);
                }
            }
        }

        let mut storage = crate::world_editor::BlockStorage::Uniform(AIR);
        for (i, &block) in blocks.iter().enumerate() {
            storage.set(i, block);
        }
        assert!(
            !matches!(storage, crate::world_editor::BlockStorage::Direct(_)),
            "common generator block set grew to {} unique blocks and no longer fits the section palette",
            blocks.len()
        );
    }

    /// Every `building:material` / `roof:material` value the mappers recognise.
    /// Keep in sync when adding an arm, so the generator palette coverage stays complete.
    const WALL_MATERIALS: &[&str] = &[
        "brick",
        "bricks",
        "redbrick",
        "stone",
        "naturalstone",
        "hard",
        "limestone",
        "sandstone",
        "marble",
        "granite",
        "slate",
        "concrete",
        "reinforcedconcrete",
        "cementblock",
        "cement",
        "breezeblock",
        "concreteblock",
        "concreteblocks",
        "block",
        "concretemasonryunit",
        "plaster",
        "stucco",
        "render",
        "rendering",
        "limerender",
        "plastered",
        "wood",
        "timber",
        "timberframe",
        "timberframing",
        "timberplanks",
        "halftimber",
        "halftimbered",
        "loghouse",
        "logs",
        "bamboo",
        "reed",
        "metal",
        "steel",
        "iron",
        "aluminium",
        "aluminum",
        "corrugatedsteel",
        "corrugatediron",
        "corrugatedmetal",
        "tin",
        "sheetmetal",
        "metalsheet",
        "metalplates",
        "copper",
        "oxidisedcopper",
        "oxidizedcopper",
        "patina",
        "verdigris",
        "glass",
        "mirror",
        "solarpanels",
        "tiles",
        "tile",
        "rooftiles",
        "ceramictiles",
        "ceramic",
        "terracotta",
        "mud",
        "adobe",
        "earth",
        "clay",
        "rammedearth",
        "cob",
        "loam",
        "thatch",
        "straw",
        "asbestos",
        "asbestoscement",
        "fibrecement",
        "fibercement",
        "vinyl",
        "siding",
        "vinylsiding",
        "weatherboard",
        "weatherboarding",
        "clapboard",
        "panel",
        "panels",
        "panelling",
        "paneling",
        "panelhouse",
        "prefab",
        "prefabricated",
        "plastic",
        "light",
        "mixed",
        "masonry",
        "pebbledash",
    ];

    const ROOF_MATERIALS: &[&str] = &[
        "glass",
        "glazing",
        "acrylicglass",
        "mirror",
        "tile",
        "tiles",
        "rooftile",
        "rooftiles",
        "ceramic",
        "ceramictiles",
        "claytile",
        "claytiles",
        "cementtile",
        "terracotta",
        "slate",
        "slates",
        "metal",
        "steel",
        "aluminium",
        "aluminum",
        "corrugatedsteel",
        "corrugatediron",
        "corrugatedmetal",
        "corrugatedironsheets",
        "corrugated",
        "cgi",
        "tin",
        "zinc",
        "zink",
        "lead",
        "sheetmetal",
        "metalsheet",
        "metalplates",
        "copper",
        "concrete",
        "reinforcedconcrete",
        "rcc",
        "concerte",
        "cement",
        "concreteslab",
        "wood",
        "timber",
        "shingle",
        "shingles",
        "woodshingle",
        "woodshingles",
        "thatch",
        "straw",
        "reed",
        "reeds",
        "palmleaves",
        "asphalt",
        "bitumen",
        "tar",
        "tarpaper",
        "rolledasphalt",
        "rolledroofing",
        "asphaltshingle",
        "asphaltshingles",
        "roofingfelt",
        "stone",
        "gravel",
        "grass",
        "green",
        "vegetation",
        "greenroof",
        "sod",
        "eternit",
        "asbestos",
        "fibrecement",
        "fibercement",
        "plastic",
        "solarpanels",
        "photovoltaic",
    ];
}
