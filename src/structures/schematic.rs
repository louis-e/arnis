//! Generic Sponge .schem loader keeping full blocks + states, for stamping props.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::Arc;

use fastnbt::Value;

use crate::block_definitions::*;
use crate::java_version::JavaVersion;
use crate::trees::schematic::rotate_xz;
use crate::world_editor::WorldEditor;

/// Parsed structure: voxels with block-states, plus the tallest column as anchor.
pub struct StructureSchematic {
    pub width: i32,
    pub length: i32,
    pub voxels: Vec<(i32, i32, i32, BlockWithProperties)>,
    pub anchor_x: i32,
    pub anchor_z: i32,
    // Max horizontal distance from the anchor to any voxel, precomputed for the halo guard.
    pub max_extent: i32,
}

// Max Chebyshev distance from (ax, az) to any voxel. Rotation-invariant, so it holds for any rot.
fn extent_from_anchor(voxels: &[(i32, i32, i32, BlockWithProperties)], ax: i32, az: i32) -> i32 {
    voxels
        .iter()
        .map(|&(vx, _, vz, _)| (vx - ax).abs().max((vz - az).abs()))
        .max()
        .unwrap_or(0)
}

impl StructureSchematic {
    /// Re-anchor on the footprint centre, for models whose base fills the full footprint.
    pub fn centered(mut self) -> Self {
        self.anchor_x = self.width / 2;
        self.anchor_z = self.length / 2;
        self.max_extent = extent_from_anchor(&self.voxels, self.anchor_x, self.anchor_z);
        self
    }

    /// Re-anchor on the centroid of the lowest layer, for tall models with a wide top.
    pub fn base_anchored(mut self) -> Self {
        let (mut sx, mut sz, mut n) = (0i64, 0i64, 0i64);
        for &(vx, vy, vz, _) in &self.voxels {
            if vy == 0 {
                sx += vx as i64;
                sz += vz as i64;
                n += 1;
            }
        }
        if n > 0 {
            self.anchor_x = (sx / n) as i32;
            self.anchor_z = (sz / n) as i32;
        }
        self.max_extent = extent_from_anchor(&self.voxels, self.anchor_x, self.anchor_z);
        self
    }
}

/// Map a Minecraft block-state string to a block + parsed properties; None for air/unmodeled.
fn map_structure_block(name: &str) -> Option<BlockWithProperties> {
    let base = name
        .split('[')
        .next()
        .unwrap_or(name)
        .trim_start_matches("minecraft:");
    let block = match base {
        "sandstone" => SANDSTONE,
        "smooth_sandstone" => SMOOTH_SANDSTONE,
        "smooth_sandstone_stairs" => SMOOTH_SANDSTONE_STAIRS,
        "cut_sandstone_slab" => CUT_SANDSTONE_SLAB,
        "sandstone_wall" => SANDSTONE_WALL,
        "andesite" => ANDESITE,
        "andesite_wall" => ANDESITE_WALL,
        "diorite_wall" => DIORITE_WALL,
        "stone" => STONE,
        "stone_slab" => STONE_BLOCK_SLAB,
        "smooth_quartz_slab" => SMOOTH_QUARTZ_SLAB,
        "smooth_quartz_stairs" => SMOOTH_QUARTZ_STAIRS,
        "blackstone_stairs" => BLACKSTONE_STAIRS,
        "blackstone_wall" => BLACKSTONE_WALL,
        "iron_bars" => IRON_BARS,
        // Chain axis is carried through properties; either const serialises to "chain".
        "iron_chain" | "chain" => CHAIN_X,
        "glass" => GLASS,
        "ladder" => LADDER,
        "lever" => LEVER,
        "scaffolding" => SCAFFOLDING,
        "white_carpet" => WHITE_CARPET,
        "anvil" | "chipped_anvil" => ANVIL,
        "black_wall_banner" => BLACK_WALL_BANNER,
        "birch_trapdoor" => BIRCH_TRAPDOOR,
        "dark_oak_trapdoor" => DARK_OAK_TRAPDOOR,
        "iron_trapdoor" => IRON_TRAPDOOR,
        "jungle_trapdoor" => JUNGLE_TRAPDOOR,
        "birch_fence" => BIRCH_FENCE,
        "jungle_fence" => JUNGLE_FENCE,
        "birch_fence_gate" => BIRCH_FENCE_GATE,
        "dark_oak_fence_gate" => DARK_OAK_FENCE_GATE,
        "birch_door" => BIRCH_DOOR,
        "birch_pressure_plate" => BIRCH_PRESSURE_PLATE,
        "stone_pressure_plate" => STONE_PRESSURE_PLATE,
        "blast_furnace" => BLAST_FURNACE,
        "dispenser" => DISPENSER,
        "hopper" => HOPPER,
        "grindstone" => GRINDSTONE,
        "lantern" => LANTERN,
        "lodestone" => LODESTONE,
        "redstone_torch" => REDSTONE_TORCH,
        // Excavator blocks.
        "grass" => GRASS,
        "oak_log" => OAK_LOG,
        "stone_brick_wall" => STONE_BRICK_WALL,
        "mossy_stone_brick_wall" => MOSSY_STONE_BRICK_WALL,
        "end_stone_brick_wall" => END_STONE_BRICK_WALL,
        "polished_deepslate_wall" => POLISHED_DEEPSLATE_WALL,
        "polished_deepslate_slab" => POLISHED_DEEPSLATE_SLAB,
        "polished_tuff_slab" => POLISHED_TUFF_SLAB,
        "smooth_stone_slab" => SMOOTH_STONE_SLAB,
        "polished_andesite_slab" => POLISHED_ANDESITE_SLAB,
        "polished_andesite_stairs" => POLISHED_ANDESITE_STAIRS,
        "bamboo_stairs" => BAMBOO_STAIRS,
        "bamboo_slab" => BAMBOO_SLAB,
        "yellow_terracotta" => YELLOW_TERRACOTTA,
        "black_stained_glass" => BLACK_STAINED_GLASS,
        "chiseled_polished_blackstone" => CHISELED_POLISHED_BLACKSTONE,
        "chiseled_deepslate" => CHISELED_DEEPSLATE,
        "stone_button" => STONE_BUTTON,
        "lightning_rod" => LIGHTNING_ROD,
        // Playground blocks.
        "short_grass" => GRASS,
        "chest" => CHEST,
        "glowstone" => GLOWSTONE,
        "spruce_log" => SPRUCE_LOG,
        "dark_oak_log" => DARK_OAK_LOG,
        "dark_oak_planks" => DARK_OAK_PLANKS,
        "cobblestone_stairs" => COBBLESTONE_STAIRS,
        "cobblestone_slab" => COBBLESTONE_SLAB,
        "jungle_stairs" => JUNGLE_STAIRS,
        "jungle_slab" => JUNGLE_SLAB,
        "dark_oak_slab" => DARK_OAK_SLAB,
        "spruce_slab" => SPRUCE_SLAB,
        "oak_slab" => OAK_SLAB,
        "oak_fence" => OAK_FENCE,
        "spruce_fence" => SPRUCE_FENCE,
        "nether_brick_fence" => NETHER_BRICK_FENCE,
        "oak_trapdoor" => OAK_TRAPDOOR,
        "oak_button" => OAK_BUTTON,
        "birch_button" => BIRCH_BUTTON,
        "powered_rail" => POWERED_RAIL,
        // Boat + tractor blocks. Block-entity/invisible blocks (barriers, skulls, signs) are dropped.
        "andesite_slab" => ANDESITE_SLAB,
        "cobbled_deepslate_slab" => COBBLED_DEEPSLATE_SLAB,
        "cobbled_deepslate_stairs" => COBBLED_DEEPSLATE_STAIRS,
        "cyan_terracotta" => CYAN_TERRACOTTA,
        "dark_oak_fence" => DARK_OAK_FENCE,
        "dark_oak_stairs" => DARK_OAK_STAIRS,
        "dark_oak_pressure_plate" => DARK_OAK_PRESSURE_PLATE,
        "oak_pressure_plate" => OAK_PRESSURE_PLATE,
        "oak_fence_gate" => OAK_FENCE_GATE,
        "spruce_stairs" => SPRUCE_STAIRS,
        "spruce_trapdoor" => SPRUCE_TRAPDOOR,
        "spruce_button" => SPRUCE_BUTTON,
        "spruce_fence_gate" => SPRUCE_FENCE_GATE,
        "end_rod" => END_ROD,
        "flower_pot" => EMPTY_FLOWER_POT,
        "sea_pickle" => SEA_PICKLE,
        "gray_concrete_powder" => GRAY_CONCRETE_POWDER,
        "gray_stained_glass_pane" => GRAY_STAINED_GLASS_PANE,
        "gray_wall_banner" => GRAY_WALL_BANNER,
        "gray_wool" => GRAY_WOOL,
        "nether_wart_block" => NETHER_WART_BLOCK,
        "polished_basalt" => POLISHED_BASALT,
        "polished_blackstone_button" => POLISHED_BLACKSTONE_BUTTON,
        "polished_blackstone_pressure_plate" => POLISHED_BLACKSTONE_PRESSURE_PLATE,
        "red_nether_brick_slab" => RED_NETHER_BRICK_SLAB,
        "red_nether_brick_stairs" => RED_NETHER_BRICK_STAIRS,
        "stone_brick_slab" => STONE_BRICK_SLAB,
        // Lighthouse blocks (vanilla; modded furniture is dropped by the no-match arm).
        "stone_bricks" => STONE_BRICKS,
        "cracked_stone_bricks" => CRACKED_STONE_BRICKS,
        "mossy_stone_bricks" => MOSSY_STONE_BRICKS,
        "stone_brick_stairs" => STONE_BRICK_STAIRS,
        "end_stone_bricks" => END_STONE_BRICKS,
        "end_stone_brick_slab" => END_STONE_BRICK_SLAB,
        "smooth_red_sandstone" => SMOOTH_RED_SANDSTONE,
        "smooth_red_sandstone_slab" => SMOOTH_RED_SANDSTONE_SLAB,
        "nether_brick_stairs" => NETHER_BRICK_STAIRS,
        "nether_brick_wall" => NETHER_BRICK_WALL,
        "glass_pane" => GLASS_PANE,
        "spruce_planks" => SPRUCE_PLANKS,
        "oak_door" => OAK_DOOR,
        "acacia_trapdoor" => ACACIA_TRAPDOOR,
        "dark_oak_button" => DARK_OAK_BUTTON,
        "barrel" => BARREL,
        "composter" => COMPOSTER,
        "smoker" => SMOKER,
        "crafting_table" => CRAFTING_TABLE,
        "cyan_carpet" => CYAN_CARPET,
        "green_carpet" => GREEN_CARPET,
        "light_blue_carpet" => LIGHT_BLUE_CARPET,
        "potted_oxeye_daisy" => FLOWER_POT,
        "tall_grass" => GRASS,
        // Fountain blocks. Water makes the basin; player_head (block entity) is dropped.
        "water" => WATER,
        "water_cauldron" => WATER_CAULDRON,
        "cobblestone" => COBBLESTONE,
        "cobblestone_wall" => COBBLESTONE_WALL,
        "chiseled_stone_bricks" => CHISELED_STONE_BRICKS,
        "stone_stairs" => STONE_STAIRS,
        "coarse_dirt" => COARSE_DIRT,
        "mossy_cobblestone" => MOSSY_COBBLESTONE,
        "mossy_cobblestone_slab" => MOSSY_COBBLESTONE_SLAB,
        "mossy_stone_brick_slab" => MOSSY_STONE_BRICK_SLAB,
        "polished_andesite" => POLISHED_ANDESITE,
        "light_gray_concrete" => LIGHT_GRAY_CONCRETE,
        "light_gray_carpet" => LIGHT_GRAY_CARPET,
        "cyan_wool" => CYAN_WOOL,
        "prismarine" => PRISMARINE,
        "blue_stained_glass_pane" => BLUE_STAINED_GLASS_PANE,
        "tripwire_hook" => TRIPWIRE_HOOK,
        "oak_leaves" => OAK_LEAVES,
        "poppy" => RED_FLOWER,
        "red_tulip" => RED_FLOWER,
        "dandelion" => YELLOW_FLOWER,
        "potted_azalea_bush" | "potted_flowering_azalea_bush" => FLOWER_POT,
        // Tombstone blocks. Skeleton skulls are dropped by the no-match arm.
        "gravel" => GRAVEL,
        "podzol" => PODZOL,
        "dirt" => DIRT,
        "potted_allium" | "potted_cornflower" => FLOWER_POT,
        "spruce_wall_sign" => SPRUCE_WALL_SIGN,
        "mossy_cobblestone_stairs" => MOSSY_COBBLESTONE_STAIRS,
        "mossy_stone_brick_stairs" => MOSSY_STONE_BRICK_STAIRS,
        "granite_stairs" => GRANITE_STAIRS,
        "diorite_stairs" => DIORITE_STAIRS,
        "cobbled_deepslate" => COBBLED_DEEPSLATE,
        "deepslate_tiles" => DEEPSLATE_TILES,
        "deepslate_tile_slab" => DEEPSLATE_TILE_SLAB,
        "deepslate_tile_wall" => DEEPSLATE_TILE_WALL,
        "polished_blackstone" => POLISHED_BLACKSTONE,
        "polished_blackstone_slab" => POLISHED_BLACKSTONE_SLAB,
        "polished_deepslate" => POLISHED_DEEPSLATE,
        "polished_diorite" => POLISHED_DIORITE,
        "polished_diorite_slab" => POLISHED_DIORITE_SLAB,
        "soul_lantern" => SOUL_LANTERN,
        "chiseled_quartz_block" => CHISELED_QUARTZ_BLOCK,
        // Helicopter blocks.
        "white_concrete" => WHITE_CONCRETE,
        // Starship blocks. Bedrock is remapped so schems never place unbreakable blocks.
        "blackstone" => BLACKSTONE,
        "clay" => CLAY,
        "furnace" => FURNACE,
        "polished_blackstone_bricks" => POLISHED_BLACKSTONE_BRICKS,
        "polished_deepslate_stairs" => POLISHED_DEEPSLATE_STAIRS,
        "polished_blackstone_stairs" => BLACKSTONE_STAIRS,
        "observer" => BLAST_FURNACE,
        "light_gray_wool" => LIGHT_GRAY_CONCRETE,
        "light_gray_stained_glass_pane" => GRAY_STAINED_GLASS_PANE,
        "tuff" => TUFF,
        "polished_tuff" => POLISHED_ANDESITE,
        "tuff_wall" | "polished_tuff_wall" | "granite_wall" => ANDESITE_WALL,
        "mud_brick_wall" => BRICK_WALL,
        "deepslate_brick_wall" => DEEPSLATE_TILE_WALL,
        "polished_blackstone_wall" => BLACKSTONE_WALL,
        "reinforced_deepslate" => CHISELED_DEEPSLATE,
        "netherite_block" => NETHERITE_BLOCK,
        "bedrock" => POLISHED_BLACKSTONE,
        // Car blocks. Substitutions keep the shape class (slab/stairs/pane) over exact color.
        "black_concrete" | "black_concrete_powder" => BLACK_CONCRETE,
        "black_stained_glass_pane" => GRAY_STAINED_GLASS_PANE,
        "white_stained_glass_pane" => GLASS_PANE,
        "white_stained_glass" => WHITE_STAINED_GLASS,
        "cyan_concrete" => CYAN_CONCRETE,
        "orange_concrete" => ORANGE_CONCRETE,
        "pink_concrete" => RED_CONCRETE,
        "smooth_quartz" => SMOOTH_QUARTZ,
        "smooth_stone" => SMOOTH_STONE,
        "quartz_bricks" => QUARTZ_BRICKS,
        "iron_block" => IRON_BLOCK,
        "gray_carpet" => LIGHT_GRAY_CARPET,
        "snow" => SNOW_LAYER,
        "mangrove_slab" => RED_NETHER_BRICK_SLAB,
        "deepslate_brick_slab" => POLISHED_DEEPSLATE_SLAB,
        "warped_slab" => WARPED_SLAB,
        "warped_stairs" => WARPED_STAIRS,
        "warped_trapdoor" => WARPED_TRAPDOOR,
        "polished_diorite_stairs" => POLISHED_DIORITE_STAIRS,
        "acacia_stairs" => GRANITE_STAIRS,
        "acacia_button" | "bamboo_button" | "mangrove_button" | "warped_button" => STONE_BUTTON,
        "light_gray_candle" | "gray_candle" => END_ROD,
        "polished_blackstone_brick_wall" => BLACKSTONE_WALL,
        "black_wool" => BLACK_WOOL,
        "blue_carpet" => LIGHT_BLUE_CARPET,
        "nether_brick_slab" => NETHER_BRICK_SLAB,
        "mossy_cobblestone_wall" => MOSSY_STONE_BRICK_WALL,
        // Bridge segment blocks. Wall signs are block entities and stay dropped.
        "sandstone_stairs" => SMOOTH_SANDSTONE_STAIRS,
        "sandstone_slab" => CUT_SANDSTONE_SLAB,
        "cut_sandstone" => CUT_SANDSTONE,
        "chiseled_sandstone" => CHISELED_SANDSTONE,
        "sea_lantern" | "beacon" => SEA_LANTERN,
        "stripped_warped_stem" => STRIPPED_WARPED_STEM,
        "stripped_warped_hyphae" => STRIPPED_WARPED_HYPHAE,
        "warped_fence_gate" => SPRUCE_FENCE_GATE,
        // Wind-turbine blocks.
        "quartz_block" => QUARTZ_BLOCK,
        "quartz_pillar" => QUARTZ_PILLAR,
        "quartz_slab" => QUARTZ_SLAB_TOP,
        "quartz_stairs" => QUARTZ_STAIRS,
        "red_concrete" => RED_CONCRETE,
        "redstone_wall_torch" => REDSTONE_WALL_TORCH,
        // Landmark blocks.
        "green_wool" => GREEN_WOOL,
        "green_terracotta" => GREEN_STAINED_HARDENED_CLAY,
        "red_terracotta" => RED_TERRACOTTA,
        "gray_concrete" => GRAY_CONCRETE,
        "diorite" => DIORITE,
        "snow_block" => SNOW_BLOCK,
        "acacia_log" => ACACIA_LOG,
        // No cracked/glazed variants exist; nearest match.
        "cracked_polished_blackstone_bricks" => POLISHED_BLACKSTONE_BRICKS,
        "brown_glazed_terracotta" => BROWN_TERRACOTTA,
        "cut_red_sandstone" => SMOOTH_RED_SANDSTONE,
        "andesite_stairs" => ANDESITE_STAIRS,
        // Olympiahalle palette. All already carry through to Bedrock and Luanti.
        "mud" => MUD,
        "brown_stained_glass" => BROWN_STAINED_GLASS,
        "nether_bricks" => NETHER_BRICK,
        "black_terracotta" => BLACK_TERRACOTTA,
        "tinted_glass" => TINTED_GLASS,
        // Eiffel Tower iron, Olympic roof joints.
        "brown_mushroom_block" => BROWN_MUSHROOM_BLOCK,
        "light_gray_stained_glass" => LIGHT_GRAY_STAINED_GLASS,
        // Taj Mahal finials, red sandstone and garden turf.
        "gold_block" => GOLD_BLOCK,
        "granite" => GRANITE,
        "polished_granite" => POLISHED_GRANITE,
        "polished_granite_slab" => POLISHED_GRANITE_SLAB,
        "grass_block" => GRASS_BLOCK,
        // Olympiastadion seats, pitch stripes, jump pits, signs and booth glazing.
        "lime_concrete" => LIME_CONCRETE,
        "lime_wool" => LIME_WOOL,
        // Invisible light source; its `level` carries through.
        "light" => LIGHT,
        "lime_concrete_powder" => LIME_CONCRETE_POWDER,
        "moss_block" => MOSS_BLOCK,
        "sand" => SAND,
        "light_blue_concrete" => LIGHT_BLUE_CONCRETE,
        "gray_stained_glass" => GRAY_STAINED_GLASS,
        // Parthenon and Arc de Triomphe marble, the Unknown Soldier's flame.
        "calcite" => CALCITE,
        "netherrack" => NETHERRACK,
        "fire" => FIRE,
        // Aeroplane liveries differ only in the accent material, so no substitutions here.
        "purpur_block" => PURPUR_BLOCK,
        "purpur_slab" => PURPUR_SLAB,
        "purpur_stairs" => PURPUR_STAIRS,
        "crimson_planks" => CRIMSON_PLANKS,
        "crimson_slab" => CRIMSON_SLAB,
        "crimson_stairs" => CRIMSON_STAIRS,
        "cherry_planks" => CHERRY_PLANKS,
        "pale_oak_planks" => PALE_OAK_PLANKS,
        "cherry_slab" => CHERRY_SLAB,
        "cherry_stairs" => CHERRY_STAIRS,
        "dark_prismarine" => DARK_PRISMARINE,
        "dark_prismarine_slab" => DARK_PRISMARINE_SLAB,
        "dark_prismarine_stairs" => DARK_PRISMARINE_STAIRS,
        "waxed_exposed_cut_copper" => WAXED_EXPOSED_CUT_COPPER,
        "waxed_exposed_cut_copper_slab" => WAXED_EXPOSED_CUT_COPPER_SLAB,
        "waxed_exposed_cut_copper_stairs" => WAXED_EXPOSED_CUT_COPPER_STAIRS,
        "pale_oak_trapdoor" => PALE_OAK_TRAPDOOR,
        // Jetbridge blocks. Hanging signs stay dropped by the no-match arm.
        "coal_block" => COAL_BLOCK,
        "blackstone_slab" => BLACKSTONE_SLAB,
        "iron_door" => IRON_DOOR,
        // Scattered rocks and bushes. Tuff shapes and the bark-all-round wood
        // blocks have no block of their own, so the nearest one stands in.
        "tuff_slab" => ANDESITE_SLAB,
        "tuff_stairs" => ANDESITE_STAIRS,
        "acacia_leaves" => ACACIA_LEAVES,
        "azalea_leaves" | "flowering_azalea_leaves" => AZALEA_LEAVES,
        "birch_leaves" => BIRCH_LEAVES,
        "cherry_leaves" => CHERRY_LEAVES,
        "dark_oak_leaves" => DARK_OAK_LEAVES,
        "jungle_leaves" => JUNGLE_LEAVES,
        "mangrove_leaves" => MANGROVE_LEAVES,
        "spruce_leaves" => SPRUCE_LEAVES,
        "acacia_wood" => ACACIA_LOG,
        "birch_wood" => BIRCH_LOG,
        "cherry_wood" => CHERRY_LOG,
        "dark_oak_wood" => DARK_OAK_LOG,
        "jungle_wood" => JUNGLE_LOG,
        "mangrove_wood" => MANGROVE_LOG,
        "oak_wood" => OAK_LOG,
        "spruce_wood" => SPRUCE_LOG,
        // New York landmark blocks; a door's half comes with its state.
        "bricks" => BRICK,
        "dark_oak_door" => DARK_OAK_DOOR_LOWER,
        "deepslate_tile_stairs" => DEEPSLATE_TILE_STAIRS,
        "dripstone_block" => DRIPSTONE_BLOCK,
        "fern" => FERN,
        "oak_planks" => OAK_PLANKS,
        "oxeye_daisy" => OXEYE_DAISY,
        "pale_oak_fence" => PALE_OAK_FENCE,
        "polished_granite_stairs" => POLISHED_GRANITE_STAIRS,
        "blue_wool" => BLUE_WOOL,
        "red_wool" => RED_WOOL,
        "white_wool" => WHITE_WOOL,
        "white_terracotta" => WHITE_TERRACOTTA,
        "smooth_sandstone_slab" => SMOOTH_SANDSTONE_SLAB,
        "waxed_exposed_copper" => WAXED_EXPOSED_COPPER,
        "waxed_exposed_copper_door" => WAXED_EXPOSED_COPPER_DOOR,
        "waxed_exposed_copper_grate" => WAXED_EXPOSED_COPPER_GRATE,
        "waxed_oxidized_copper" => WAXED_OXIDIZED_COPPER,
        "waxed_oxidized_cut_copper_stairs" => WAXED_OXIDIZED_CUT_COPPER_STAIRS,
        "waxed_weathered_cut_copper_slab" => WAXED_WEATHERED_CUT_COPPER_SLAB,
        _ => return None,
    };
    Some(BlockWithProperties::new(block, parse_state(name)))
}

/// Families of blocks no drawing may hold, in the table or not: they act on the world.
const ACTING: [&str; 21] = [
    "lava",
    "barrier",
    "bedrock",
    "tnt",
    "command_block",
    "structure_",
    "jigsaw",
    "spawner",
    "portal",
    "gateway",
    "piston",
    "infested_",
    "frogspawn",
    "turtle_egg",
    "sniffer_egg",
    "dried_ghast",
    "_cauldron",
    "dragon_egg",
    "respawn_anchor",
    "sculk",
    "vault",
];
/// The same, by their whole name; a dry sponge drains the water around it.
const ACTING_NAMED: [&str; 8] = [
    "fire",
    "soul_fire",
    "frosted_ice",
    "redstone_block",
    "redstone_torch",
    "redstone_wall_torch",
    "observer",
    "sponge",
];
/// Blocks a falling block drops through.
const GIVES_WAY: [&str; 16] = [
    "water",
    "short_grass",
    "tall_grass",
    "fern",
    "large_fern",
    "dead_bush",
    "vine",
    "glow_lichen",
    "seagrass",
    "tall_seagrass",
    "snow",
    "light",
    "structure_void",
    "nether_sprouts",
    "crimson_roots",
    "warped_roots",
];
/// Families a drawing may not hold beyond the table: they keep data beside their state.
const KEEPS_DATA: [&str; 31] = [
    "sign",
    "banner",
    "_bed",
    "shulker_box",
    "_head",
    "skull",
    "chest",
    "barrel",
    "furnace",
    "smoker",
    "hopper",
    "dropper",
    "dispenser",
    "brewing_stand",
    "beacon",
    "bell",
    "lectern",
    "jukebox",
    "campfire",
    "enchanting_table",
    "conduit",
    "beehive",
    "bee_nest",
    "decorated_pot",
    "chiseled_bookshelf",
    "suspicious_",
    "crafter",
    "comparator",
    "daylight_detector",
    "creaking_heart",
    "test_",
];
/// Blocks whose look is their age: a drawing cannot hold them at any other age than a seedling's.
const AGED: [&str; 13] = [
    "wheat",
    "carrots",
    "potatoes",
    "beetroots",
    "nether_wart",
    "cocoa",
    "sweet_berry_bush",
    "melon_stem",
    "pumpkin_stem",
    "torchflower_crop",
    "pitcher_crop",
    "chorus_flower",
    "bamboo",
];
/// States a drawing's block keeps, beside `level` on water and light and `lit` on lamps and candles.
const KEPT_STATES: [&str; 28] = [
    "facing",
    "axis",
    "half",
    "type",
    "shape",
    "hinge",
    "open",
    "part",
    "rotation",
    "north",
    "east",
    "south",
    "west",
    "up",
    "down",
    "attachment",
    "face",
    "layers",
    "hanging",
    "persistent",
    "waterlogged",
    "vertical_direction",
    "thickness",
    "in_wall",
    "candles",
    "pickles",
    "flower_amount",
    "bites",
];
/// Most characters of a block's name, most states of it, most characters of a state's key or value.
const MAX_NAME: usize = 64;
const MAX_STATES: usize = 16;
const MAX_STATE_WORD: usize = 32;
/// The blocks of 1.21.4, which a drawing may name, a line a name.
const VANILLA: &str = include_str!("../../assets/minecraft/blocks_1_21_4.txt");
/// Stands for a block beyond the table while a drawing is only judged.
const UNNAMED: Block = Block::from_raw_id(u16::MAX);

/// A drawing's block as this build takes it.
struct Drawn<'a> {
    name: &'a str,
    /// The generator's own block of that name, where its table has one.
    table: Option<Block>,
    states: Vec<(&'a str, &'a str)>,
}

/// A drawing's block state `name[k=v,...]`: `None` is air, an error keeps the drawing out.
fn drawing_block<'a>(name: &'a str) -> Result<Option<Drawn<'a>>, String> {
    static TABLE: once_cell::sync::Lazy<HashMap<String, Block>> =
        once_cell::sync::Lazy::new(|| {
            let mut table = HashMap::new();
            for block in (0..crate::block_definitions::FIRST_DRAWN_ID).map(Block::from_raw_id) {
                // Ids of one name differ in a state they bring along; the drawing's own applies.
                if let Some(name) = block.try_name() {
                    table.entry(name.to_string()).or_insert(block);
                }
            }
            table
        });
    static GAME: once_cell::sync::Lazy<std::collections::HashSet<&'static str>> =
        once_cell::sync::Lazy::new(|| VANILLA.lines().collect());
    let word = |w: &str, most: usize| {
        let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
        (1..=most).contains(&w.len()) && w.bytes().all(plain)
    };
    let (base, states) = match name.split_once('[') {
        Some((base, states)) => (base, states.strip_suffix(']')),
        None => (name, Some("")),
    };
    let base = base.strip_prefix("minecraft:").unwrap_or(base);
    let states: Option<Vec<(&str, &str)>> = states.and_then(|s| {
        let pairs = s.split(',').filter(|kv| !kv.is_empty());
        pairs.map(|kv| kv.split_once('=')).collect()
    });
    // A way to face that is none cannot be turned with the drawing.
    const SIDES: [&str; 4] = ["north", "east", "south", "west"];
    let faces = |&(k, v): &(&str, &str)| match k {
        "facing" => SIDES.contains(&v) || v == "up" || v == "down",
        "axis" => ["x", "y", "z"].contains(&v),
        "rotation" => v.parse::<u8>().is_ok_and(|r| r < 16),
        "shape" => v
            .strip_prefix("ascending_")
            .is_none_or(|to| SIDES.contains(&to)),
        _ => true,
    };
    let well_formed = word(base, MAX_NAME)
        && states.as_ref().is_some_and(|s| {
            let words = |(k, v): &(&str, &str)| word(k, MAX_STATE_WORD) && word(v, MAX_STATE_WORD);
            s.len() <= MAX_STATES && s.iter().all(words) && s.iter().all(faces)
        });
    let Some(states) = states.filter(|_| well_formed) else {
        return Err("it names a block in no form this build reads".to_string());
    };
    if matches!(base, "air" | "cave_air" | "void_air") {
        return Ok(None);
    }
    let refused = || {
        Err(format!(
            "it names a block this build does not place ({base})"
        ))
    };
    let state = |key: &str| states.iter().find(|&&(k, _)| k == key).map(|&(_, v)| v);
    let flows = base == "water" && state("level").is_some_and(|level| level != "0");
    let acts = ACTING.iter().any(|family| base.contains(family)) || ACTING_NAMED.contains(&base);
    // A state the placer cannot turn with the drawing.
    if acts || flows || state("orientation").is_some() || AGED.contains(&base) {
        return refused();
    }
    let level_ok = state("level").is_none_or(|l| l.parse::<u8>().is_ok_and(|l| l <= 15));
    if base == "light" && !level_ok {
        return Err("it names a block in no form this build reads".to_string());
    }
    let table = TABLE.get(base).copied();
    let passed = GAME.contains(base) && !KEEPS_DATA.iter().any(|family| base.contains(family));
    if table.is_none() && !passed {
        return refused();
    }
    let kept = |&(k, _): &(&str, &str)| match base {
        // An invisible light only shines: its level and nothing else.
        "light" => k == "level",
        "water" => k == "level" || KEPT_STATES.contains(&k),
        "bubble_column" => k == "drag",
        _ => KEPT_STATES.contains(&k) || (k == "lit" && lit_as_drawn(base)),
    };
    Ok(Some(Drawn {
        name: base,
        table,
        states: states.into_iter().filter(kept).collect(),
    }))
}

/// Whether a block's `lit` is taken as drawn: a lamp or a candle only gives light.
fn lit_as_drawn(base: &str) -> bool {
    base.contains("lamp") || base.contains("candle")
}

/// The table block's states, the drawing's over them, and a safe value where a default would act.
fn safe_states(drawn: &Drawn, built_in: Option<Value>) -> HashMap<String, Value> {
    let mut states = match built_in.filter(|_| drawn.table.is_some()) {
        Some(Value::Compound(states)) => states,
        _ => HashMap::new(),
    };
    for &(k, v) in &drawn.states {
        states.insert(k.to_string(), Value::String(v.to_string()));
    }
    let base = drawn.name;
    let set = |states: &mut HashMap<String, Value>, k: &str, v: &str| {
        states.insert(k.to_string(), Value::String(v.to_string()));
    };
    let wet_by_default = base == "sea_pickle" || base.ends_with("coral") || base.contains("coral_");
    let coral_block = base.ends_with("coral_block");
    if states.contains_key("waterlogged") || (wet_by_default && !coral_block) {
        set(&mut states, "waterlogged", "false");
    }
    let lit_by_default =
        base.ends_with("campfire") || (base.starts_with("redstone_") && base.contains("torch"));
    if !lit_as_drawn(base) && (states.contains_key("lit") || lit_by_default) {
        set(&mut states, "lit", "false");
    }
    if base.ends_with("_leaves") {
        set(&mut states, "persistent", "true");
    }
    states
}

/// Drawing palettes are nested. Every output takes the shared table, Bedrock
/// also takes names with tested translations, and modern Java takes every
/// name accepted by `drawing_block`. The most restrictive block decides.
/// An older Java target goes by its game instead (`BlockNeeds::java`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DrawingPalette {
    Shared,
    Bedrock,
    Java,
}

/// What the blocks of a drawing ask of a world, the most any of them does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BlockNeeds {
    pub palette: DrawingPalette,
    /// The oldest Java version whose game has every one of them.
    pub java: JavaVersion,
}

impl BlockNeeds {
    /// The table's blocks, which every output writes.
    pub const TABLE: Self = Self {
        palette: DrawingPalette::Shared,
        java: JavaVersion::V1_20_1,
    };

    fn beyond_table(name: &str) -> Self {
        let palette = match crate::bedrock_block_map::supports_drawing_block(name) {
            true => DrawingPalette::Bedrock,
            false => DrawingPalette::Java,
        };
        let java = crate::java_version::block_since(name);
        Self { palette, java }
    }

    fn and(self, other: Self) -> Self {
        Self {
            palette: self.palette.max(other.palette),
            java: self.java.max(other.java),
        }
    }
}

/// Check the advertised palette before downloading. The file is checked
/// independently, even when its listing omits a block.
pub(crate) fn drawing_block_listed(name: &str) -> Result<BlockNeeds, String> {
    Ok(match drawing_block(name)? {
        Some(drawn) if drawn.table.is_none() => BlockNeeds::beyond_table(drawn.name),
        _ => BlockNeeds::TABLE,
    })
}

/// A relief's block by a drawing's rules (`None` air), with beyond-table, falls and bears flags.
pub(crate) fn relief_block(
    state: &str,
    named: bool,
) -> Result<Option<(BlockWithProperties, bool, bool, bool)>, String> {
    let Some(drawn) = drawing_block(state)? else {
        return Ok(None);
    };
    let (falling, bears) = (falls(drawn.name), !GIVES_WAY.contains(&drawn.name));
    let beyond = drawn.table.is_none();
    let block = match drawn.table {
        Some(block) => block,
        None if named => Block::drawn(drawn.name)
            .ok_or("it names more kinds of block beyond this build's than a run takes")?,
        None => UNNAMED,
    };
    let states = safe_states(&drawn, block.properties());
    let states = (!states.is_empty()).then_some(Value::Compound(states));
    Ok(Some((
        BlockWithProperties::new(block, states),
        beyond,
        falling,
        bears,
    )))
}

/// A block of a drawing with the states it keeps; one beyond the table is `named`.
fn map_drawing_block(
    name: &str,
    named: &dyn Fn(&str) -> Option<Block>,
) -> Result<Option<BlockWithProperties>, String> {
    let Some(drawn) = drawing_block(name)? else {
        return Ok(None);
    };
    let block = match drawn.table {
        Some(block) => block,
        None => named(drawn.name)
            .ok_or("it names more kinds of block beyond this build's than a run takes")?,
    };
    let states = safe_states(&drawn, block.properties());
    let states = (!states.is_empty()).then_some(Value::Compound(states));
    Ok(Some(BlockWithProperties::new(block, states)))
}

/// Most cells a drawing's box spans, as many as its file may unpack to, and most of them that
/// hold a block.
pub(crate) const MAX_DRAWN_VOLUME: usize = 32 << 20;
const MAX_DRAWN_CELLS: usize = 2_000_000;
/// Most a tag of a drawing's file may nest, most tags it may hold, most bytes a name or text.
const MAX_NBT_DEPTH: usize = 16;
const MAX_NBT_TAGS: usize = 65_536;
const MAX_NBT_TEXT: usize = 2_048;

/// Walks unpacked NBT without recursion before a parser that recurses reads it.
pub(crate) fn nbt_within_bounds(raw: &[u8]) -> Result<(), String> {
    let bad = || "schem: it is no NBT a drawing is made of".to_string();
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let end = at.checked_add(n).filter(|&end| end <= raw.len());
        let bytes = &raw[at..end.ok_or_else(bad)?];
        at += n;
        Ok(bytes)
    };
    let mut tags = 0usize;
    // An open compound is `None`; an open list is the kind of its elements and how many are left.
    let mut open: Vec<Option<(u8, u32)>> = Vec::new();
    let mut next = Some(take(1)?[0]);
    let mut named = true;
    loop {
        let kind = match next.take() {
            Some(kind) => kind,
            None => match open.last_mut() {
                None => return Ok(()),
                Some(None) => {
                    named = true;
                    take(1)?[0]
                }
                Some(Some((_, 0))) => {
                    open.pop();
                    continue;
                }
                Some(Some((kind, left))) => {
                    *left -= 1;
                    named = false;
                    *kind
                }
            },
        };
        if kind == 0 && named && !open.is_empty() {
            open.pop();
            continue;
        }
        tags += 1;
        if tags > MAX_NBT_TAGS {
            return Err(bad());
        }
        let short = |b: &[u8]| usize::from(u16::from_be_bytes([b[0], b[1]]));
        let long = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        if named {
            let length = short(take(2)?);
            if length > MAX_NBT_TEXT {
                return Err(bad());
            }
            take(length)?;
        }
        match kind {
            1 => drop(take(1)?),
            2 => drop(take(2)?),
            3 | 5 => drop(take(4)?),
            4 | 6 => drop(take(8)?),
            7 | 11 | 12 => {
                let width = [1, 4, 8][usize::from(kind == 11) + 2 * usize::from(kind == 12)];
                let length = long(take(4)?) as usize;
                take(length.checked_mul(width).ok_or_else(bad)?)?;
            }
            8 => {
                let length = short(take(2)?);
                if length > MAX_NBT_TEXT {
                    return Err(bad());
                }
                take(length)?;
            }
            9 | 10 => {
                if open.len() >= MAX_NBT_DEPTH {
                    return Err(bad());
                }
                open.push(match kind {
                    9 => {
                        let of = take(1)?[0];
                        let count = long(take(4)?);
                        if of == 0 && count > 0 {
                            return Err(bad());
                        }
                        Some((of, count))
                    }
                    _ => None,
                });
            }
            _ => return Err(bad()),
        }
    }
}

/// A gzipped Sponge v3 `.schem` of `size` holding the block states of `cells`, for tests.
#[cfg(test)]
pub(crate) fn test_schem(size: [i16; 3], cells: &[([i16; 3], &str)]) -> Vec<u8> {
    use std::io::Write;
    let [width, height, length] = size.map(|s| s as usize);
    let mut names: Vec<&str> = vec!["minecraft:air"];
    let mut slots = vec![0u16; width * height * length];
    for &([x, y, z], name) in cells {
        let slot = names.iter().position(|n| *n == name).unwrap_or_else(|| {
            names.push(name);
            names.len() - 1
        });
        slots[x as usize + z as usize * width + y as usize * width * length] = slot as u16;
    }
    let mut data = Vec::with_capacity(slots.len());
    for mut slot in slots {
        while slot >= 0x80 {
            data.push((slot as u8 & 0x7f | 0x80) as i8);
            slot >>= 7;
        }
        data.push(slot as i8);
    }
    let palette = names.iter().enumerate();
    let palette: HashMap<String, Value> = palette
        .map(|(i, n)| (n.to_string(), Value::Int(i as i32)))
        .collect();
    let blocks = HashMap::from([
        ("Palette".to_string(), Value::Compound(palette)),
        (
            "Data".to_string(),
            Value::ByteArray(fastnbt::ByteArray::new(data)),
        ),
    ]);
    let schematic = HashMap::from([
        ("Version".to_string(), Value::Int(3)),
        ("Width".to_string(), Value::Short(size[0])),
        ("Height".to_string(), Value::Short(size[1])),
        ("Length".to_string(), Value::Short(size[2])),
        ("Blocks".to_string(), Value::Compound(blocks)),
    ]);
    let root = HashMap::from([("Schematic".to_string(), Value::Compound(schematic))]);
    let nbt = fastnbt::to_bytes(&Value::Compound(root)).unwrap();
    let mut out = Vec::new();
    let mut gz = flate2::write::GzEncoder::new(&mut out, flate2::Compression::fast());
    gz.write_all(&nbt).unwrap();
    gz.finish().unwrap();
    out
}

/// Parse the `[k=v,...]` suffix into an NBT compound (values as strings); None if no state.
fn parse_state(name: &str) -> Option<Value> {
    let start = name.find('[')?;
    let end = name.rfind(']')?;
    if end <= start + 1 {
        return None;
    }
    let mut props: HashMap<String, Value> = HashMap::new();
    for kv in name[start + 1..end].split(',') {
        if let Some((k, v)) = kv.split_once('=') {
            props.insert(k.trim().to_string(), Value::String(v.trim().to_string()));
        }
    }
    if props.is_empty() {
        None
    } else {
        Some(Value::Compound(props))
    }
}

/// Decode a Sponge `Data` byte stream: LEB128 varint palette indices. Lazy, so
/// a large model needs no `Vec<i32>` four times the size of its block data.
fn varint_indices(data: &[i8]) -> impl Iterator<Item = i32> + '_ {
    let mut i = 0usize;
    std::iter::from_fn(move || {
        if i >= data.len() {
            return None;
        }
        let mut val: i32 = 0;
        let mut shift = 0u32;
        loop {
            let byte = data[i] as u8;
            i += 1;
            if shift < 32 {
                val |= i32::from(byte & 0x7F) << shift;
            }
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if i >= data.len() {
                break;
            }
        }
        Some(val)
    })
}

/// Decode a Sponge `Data`/`BlockData` byte stream: LEB128 varint palette indices.
#[cfg(test)]
fn decode_varints(data: &[u8]) -> Vec<i32> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let mut val: i32 = 0;
        let mut shift = 0u32;
        loop {
            let byte = data[i];
            i += 1;
            if shift < 32 {
                val |= i32::from(byte & 0x7F) << shift;
            }
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if i >= data.len() {
                break;
            }
        }
        out.push(val);
    }
    out
}

fn as_compound(v: &Value) -> Option<&HashMap<String, Value>> {
    match v {
        Value::Compound(c) => Some(c),
        _ => None,
    }
}

fn short_field(c: &HashMap<String, Value>, k: &str) -> Result<i32, String> {
    match c.get(k) {
        Some(Value::Short(s)) => Ok(i32::from(*s)),
        Some(Value::Int(i)) => Ok(*i),
        _ => Err(format!("schem: missing short field {k}")),
    }
}

/// A parsed `.schem` still referring to its blocks by palette index. One byte
/// per voxel, which at landmark size costs a quarter of expanded blocks.
pub struct PalettizedSchematic {
    pub width: i32,
    pub length: i32,
    /// One entry per accepted palette id; index with a voxel's `.3`.
    pub palette: Vec<BlockWithProperties>,
    /// (x, y, z, palette index); `load_palettized` floors y so the lowest layer is 0.
    pub voxels: Vec<(i16, i16, i16, u8)>,
}

/// Load a gzipped Sponge `.schem` keeping palette indices. Unmapped entries are
/// dropped, so the palette is dense and fits a `u8`.
pub fn load_palettized(gz_bytes: &[u8]) -> Result<PalettizedSchematic, String> {
    let (mut schematic, _) = load_palettized_in_box(gz_bytes)?;
    // Drop empty layers below so the model's lowest block sits at y=0.
    if let Some(min_y) = schematic.voxels.iter().map(|v| v.1).min() {
        for v in &mut schematic.voxels {
            v.1 -= min_y;
        }
    }
    Ok(schematic)
}

/// As `load_palettized`, keeping the empty layers below so files drawn in one box stay aligned;
/// also the box's height.
pub fn load_palettized_in_box(gz_bytes: &[u8]) -> Result<(PalettizedSchematic, i32), String> {
    load_in_box(gz_bytes, u64::MAX, false, |name| {
        Ok(map_structure_block(name))
    })
}

/// A drawing, its height and what its blocks need.
pub fn load_drawing(
    gz_bytes: &[u8],
    max_unpacked: u64,
    named: bool,
    ground_y: i32,
) -> Result<(PalettizedSchematic, i32, BlockNeeds), String> {
    let (drawing, height, states, required) = read_drawing(gz_bytes, max_unpacked, named)?;
    nothing_falls(&drawing, &states, ground_y)?;
    Ok((drawing, height, required))
}

/// A drawing's file, size and origin, and where that lies from the first's of its group.
pub(crate) struct DrawingFile<'a> {
    pub schem: &'a [u8],
    pub size: [i32; 3],
    pub origin: [i32; 3],
    pub at: (f64, f64),
}

/// The whole offset nearest `at`, or of two nearly as near where `columns` meet less of `taken`.
fn apart(taken: &HashSet<(i32, i32)>, columns: &HashSet<(i32, i32)>, at: (f64, f64)) -> (i32, i32) {
    let beside = |v: f64| match (v - v.round()).abs() < 0.4 {
        true => [v.round() as i32; 2],
        false => [v.floor() as i32, v.ceil() as i32],
    };
    let all = beside(at.0).map(|x| beside(at.1).map(|z| (x, z)));
    let cost = |&(x, z): &(i32, i32)| {
        let met = columns
            .iter()
            .filter(|c| taken.contains(&(c.0 + x, c.1 + z)));
        let off = (f64::from(x) - at.0).powi(2) + (f64::from(z) - at.1).powi(2);
        (met.count(), (off * 1e6).round() as i64, x, z)
    };
    let best = all.into_iter().flatten().min_by_key(cost);
    best.unwrap_or_default()
}

/// `files` turned by any angle, all as one about the first's origin.
pub(crate) fn turn_drawings(
    files: &[DrawingFile],
    max_unpacked: impl Fn([i32; 3]) -> u64,
    degrees: f64,
) -> Result<Vec<super::free_turn::Cells>, String> {
    use super::free_turn::{turned, turned_together, Cells};
    let read = |file: &DrawingFile| -> Result<Cells, String> {
        let most = max_unpacked(file.size);
        let (drawing, height, states, _) = read_drawing(file.schem, most, false)?;
        if [drawing.width, height, drawing.length] != file.size {
            return Err(OTHER_SIZE.to_string());
        }
        let voxels = drawing.voxels.into_iter();
        Ok(Cells {
            size: file.size,
            origin: file.origin,
            states,
            voxels: voxels.map(|(x, y, z, s)| (x, y, z, s.into())).collect(),
            shared: Vec::new(),
        })
    };
    if let [alone] = files {
        return Ok(vec![turned(read(alone)?, degrees)]);
    }
    let mut members: Vec<(Cells, (i32, i32))> = Vec::new();
    let mut taken: HashSet<(i32, i32)> = HashSet::new();
    for file in files {
        let cells = read(file)?;
        let at = |v: &(i16, i16, i16, u16)| {
            (
                i32::from(v.0) - cells.origin[0],
                i32::from(v.2) - cells.origin[2],
            )
        };
        let columns: HashSet<(i32, i32)> = cells.voxels.iter().map(at).collect();
        let to = apart(&taken, &columns, file.at);
        taken.extend(columns.iter().map(|c| (c.0 + to.0, c.1 + to.1)));
        members.push((cells, to));
    }
    Ok(turned_together(members, degrees))
}

/// The blocks of turned cells, the shared ones last, and what they need.
pub(crate) fn turned_blocks(
    cells: &super::free_turn::Cells,
    named: bool,
) -> Result<(PalettizedSchematic, BlockNeeds), String> {
    let [width, height, length] = cells.size;
    if (width * height * length) as usize > MAX_DRAWN_VOLUME
        || cells.voxels.len() + cells.shared.len() > MAX_DRAWN_CELLS
        || cells.states.len() > 256
    {
        return Err("turned with this world it is larger than a drawing may be".to_string());
    }
    let required = std::cell::Cell::new(BlockNeeds::TABLE);
    let name = drawn_name(named, &required);
    let mut palette = Vec::with_capacity(cells.states.len());
    for state in &cells.states {
        palette.push(map_drawing_block(state, &name)?.ok_or("schem: a block turned to air")?);
    }
    let voxels = cells.voxels.iter().chain(&cells.shared);
    let drawing = PalettizedSchematic {
        width,
        length,
        palette,
        voxels: voxels.map(|&(x, y, z, s)| (x, y, z, s as u8)).collect(),
    };
    nothing_falls(&drawing, &cells.states, cells.origin[1])?;
    Ok((drawing, required.get()))
}

/// Why a file that is not as its entry lists it is left out.
pub(crate) const OTHER_SIZE: &str = "it is not of its listed size";

/// The block of a name beyond the table; while a drawing is only judged, a stand-in.
fn drawn_name(
    named: bool,
    required: &std::cell::Cell<BlockNeeds>,
) -> impl Fn(&str) -> Option<Block> + '_ {
    move |name| {
        required.set(required.get().and(BlockNeeds::beyond_table(name)));
        if named {
            Block::drawn(name)
        } else {
            Some(UNNAMED)
        }
    }
}

/// A drawing's blocks, height, states and what the blocks need.
fn read_drawing(
    gz_bytes: &[u8],
    max_unpacked: u64,
    named: bool,
) -> Result<(PalettizedSchematic, i32, Vec<String>, BlockNeeds), String> {
    let required = std::cell::Cell::new(BlockNeeds::TABLE);
    let name = drawn_name(named, &required);
    let states = std::cell::RefCell::new(Vec::new());
    let (drawing, height) = load_in_box(gz_bytes, max_unpacked, true, |state| {
        let block = map_drawing_block(state, &name)?;
        if block.is_some() {
            states.borrow_mut().push(state.to_string());
        }
        Ok(block)
    })?;
    Ok((drawing, height, states.into_inner(), required.get()))
}

/// A drawing's cells as the turn takes them.
#[cfg(test)]
pub(crate) fn read_cells(gz_bytes: &[u8], origin: [i32; 3]) -> super::free_turn::Cells {
    let (drawing, height, states, _) = read_drawing(gz_bytes, 32 << 20, false).unwrap();
    let voxels = drawing.voxels.into_iter();
    super::free_turn::Cells {
        size: [drawing.width, height, drawing.length],
        origin,
        states,
        voxels: voxels.map(|(x, y, z, s)| (x, y, z, s.into())).collect(),
        shared: Vec::new(),
    }
}

/// Refuses a drawing that holds a block the game would let fall.
fn nothing_falls(
    drawing: &PalettizedSchematic,
    states: &[String],
    ground_y: i32,
) -> Result<(), String> {
    // Per palette slot: the name of a block that falls, and whether it holds one up.
    let kinds: Vec<(Option<&str>, bool)> = states
        .iter()
        .map(|state| {
            let base = state.split('[').next().unwrap_or(state);
            let base = base.strip_prefix("minecraft:").unwrap_or(base);
            (falls(base).then_some(base), !GIVES_WAY.contains(&base))
        })
        .collect();
    if kinds.iter().any(|k| k.0.is_some()) {
        // A file's cells come layer by layer and row by row, turned ones do not.
        let place = |v: &(i16, i16, i16, u8)| (v.1, v.2, v.0);
        let mut cells = std::borrow::Cow::Borrowed(drawing.voxels.as_slice());
        if !cells.is_sorted_by_key(place) {
            cells.to_mut().sort_unstable_by_key(place);
        }
        let at = |x: i16, y: i16, z: i16| {
            let i = cells.binary_search_by_key(&(y, z, x), place);
            i.ok().map(|i| usize::from(cells[i].3))
        };
        let column = |x: i16, z: i16| x as usize + z as usize * drawing.width as usize;
        let mut lowest = vec![i16::MAX; drawing.width as usize * drawing.length as usize];
        for &(x, y, z, _) in &drawing.voxels {
            let low = &mut lowest[column(x, z)];
            *low = (*low).min(y);
        }
        for &(x, y, z, s) in &drawing.voxels {
            let Some(falling) = kinds[s as usize].0 else {
                continue;
            };
            let held = y > 0 && at(x, y - 1, z).is_some_and(|b| kinds[b].1);
            // The lowest block of a column on the ground stands on what the placer fills under it.
            let borne = lowest[column(x, z)] == y && i32::from(y) <= ground_y;
            if !held && !borne {
                return Err(format!("{falling} in it would fall"));
            }
        }
    }
    Ok(())
}

/// Blocks the game lets fall where nothing holds them up.
pub(super) fn falls(base: &str) -> bool {
    let anvil = matches!(base, "anvil" | "chipped_anvil" | "damaged_anvil");
    anvil || matches!(base, "sand" | "red_sand" | "gravel") || base.ends_with("_concrete_powder")
}

/// A palette's entries by index. The small ones, all a sound file uses, are not hashed.
pub(crate) struct ByIndex<T> {
    dense: Vec<Option<T>>,
    rest: HashMap<i32, T>,
}

impl<T: Copy> ByIndex<T> {
    const DENSE: usize = 1 << 12;

    pub fn new() -> Self {
        Self {
            dense: Vec::new(),
            rest: HashMap::new(),
        }
    }

    #[inline]
    pub fn get(&self, index: i32) -> Option<T> {
        match self.dense.get(index as usize) {
            Some(&entry) => entry,
            None if self.rest.is_empty() => None,
            None => self.rest.get(&index).copied(),
        }
    }

    pub fn insert(&mut self, index: i32, entry: T) {
        match usize::try_from(index) {
            Ok(i) if i < Self::DENSE => {
                if self.dense.len() <= i {
                    self.dense.resize(i + 1, None);
                }
                self.dense[i] = Some(entry);
            }
            _ => {
                self.rest.insert(index, entry);
            }
        }
    }
}

/// `strict`: the file is from outside the build, and anything amiss in it refuses it whole.
fn load_in_box(
    gz_bytes: &[u8],
    max_unpacked: u64,
    strict: bool,
    block: impl Fn(&str) -> Result<Option<BlockWithProperties>, String>,
) -> Result<(PalettizedSchematic, i32), String> {
    // Scoped so the decompressed NBT is freed before the voxel list grows.
    let root: Value = {
        // A gzip file ends in its unpacked size, which a broken one may overstate.
        let unpacked = gz_bytes.last_chunk().map_or(0, |b| u32::from_le_bytes(*b));
        let room = u64::from(unpacked).min(max_unpacked).min(32 << 20);
        let mut raw = Vec::with_capacity(room as usize + 1);
        flate2::read::GzDecoder::new(gz_bytes)
            .take(max_unpacked.saturating_add(1))
            .read_to_end(&mut raw)
            .map_err(|e| format!("schem: gunzip failed: {e}"))?;
        if raw.len() as u64 > max_unpacked {
            return Err("schem: it unpacks to more than its size allows".into());
        }
        if strict {
            nbt_within_bounds(&raw)?;
        }
        fastnbt::from_bytes(&raw).map_err(|e| format!("schem: nbt parse: {e}"))?
    };
    let root_c = as_compound(&root).ok_or("schem: root not a compound")?;
    let scm = root_c
        .get("Schematic")
        .and_then(as_compound)
        .unwrap_or(root_c);

    let width = short_field(scm, "Width")?;
    let height = short_field(scm, "Height")?;
    let length = short_field(scm, "Length")?;
    if width <= 0 || height <= 0 || length <= 0 {
        return Err("schem: non-positive dimensions".into());
    }
    if width > i32::from(i16::MAX) || height > i32::from(i16::MAX) || length > i32::from(i16::MAX) {
        return Err("schem: dimensions exceed the i16 voxel coordinate range".into());
    }

    let (palette_v, data_v) = match scm.get("Blocks").and_then(as_compound) {
        Some(blocks) => (blocks.get("Palette"), blocks.get("Data")),
        None => (scm.get("Palette"), scm.get("BlockData")),
    };
    let palette_c = palette_v
        .and_then(as_compound)
        .ok_or("schem: missing Palette")?;

    // Compacted so the per-voxel index stays a byte however sparse the source is.
    let mut palette: Vec<BlockWithProperties> = Vec::new();
    // No slot for a listed block the caller leaves out.
    let mut slots: ByIndex<Option<u8>> = ByIndex::new();
    for (name, v) in palette_c {
        if let Value::Int(i) = v {
            // Which of two entries of one index a cell takes would hang on the hash order.
            let listed = slots.get(*i).is_some();
            if listed && strict {
                return Err("schem: two palette entries share an index".into());
            }
            if let Some(bwp) = block(name)? {
                if palette.len() >= 256 {
                    return Err("schem: more than 256 rendered palette entries".into());
                }
                slots.insert(*i, Some(palette.len() as u8));
                palette.push(bwp);
            } else if !listed {
                slots.insert(*i, None);
            }
        } else if strict {
            return Err("schem: a palette entry has no index".into());
        }
    }

    let Some(Value::ByteArray(data)) = data_v else {
        return Err("schem: missing BlockData".into());
    };

    // Sponge requires exactly Width*Height*Length entries. A stream that runs long
    // or short is corrupt, and would otherwise fold into out-of-range coordinates.
    let volume = i64::from(width) * i64::from(height) * i64::from(length);
    if volume > i64::from(i32::MAX) {
        return Err("schem: volume exceeds the supported range".into());
    }
    let volume = volume as usize;
    if strict && volume > MAX_DRAWN_VOLUME {
        return Err("schem: its box is larger than a drawing's".into());
    }

    let wl = width * length;
    // Counted first: a big model's list would be copied, and held twice, each time it grew.
    let drawn = varint_indices(data.iter().as_slice())
        .take(volume)
        .filter(|&idx| slots.get(idx).flatten().is_some())
        .count();
    let most = if strict { MAX_DRAWN_CELLS } else { volume };
    let mut voxels: Vec<(i16, i16, i16, u8)> = Vec::with_capacity(drawn.min(most));
    let mut seen = 0usize;
    for (i, idx) in varint_indices(data.iter().as_slice()).enumerate() {
        if i >= volume {
            return Err("schem: BlockData longer than Width*Height*Length".into());
        }
        seen = i + 1;
        let slot = slots.get(idx);
        if strict && slot.is_none() {
            return Err("schem: a cell holds a block the palette does not list".into());
        }
        if let Some(slot) = slot.flatten() {
            // A solid box would cost gigabytes once the placer maps it.
            if strict && voxels.len() >= MAX_DRAWN_CELLS {
                return Err("schem: it holds more blocks than a drawing may".into());
            }
            let i = i as i32;
            let y = i / wl;
            voxels.push((
                (i % width) as i16,
                y as i16,
                ((i / width) % length) as i16,
                slot,
            ));
        }
    }
    if seen != volume {
        return Err(format!(
            "schem: BlockData has {seen} entries, expected {volume}"
        ));
    }

    Ok((
        PalettizedSchematic {
            width,
            length,
            palette,
            voxels,
        },
        height,
    ))
}

/// Load a gzipped Sponge `.schem` (v2 or v3) keeping all mapped blocks + states.
pub fn load_structure(gz_bytes: &[u8]) -> Result<StructureSchematic, String> {
    let p = load_palettized(gz_bytes)?;
    let (width, length) = (p.width, p.length);
    let voxels: Vec<(i32, i32, i32, BlockWithProperties)> = p
        .voxels
        .iter()
        .map(|&(x, y, z, slot)| {
            (
                i32::from(x),
                i32::from(y),
                i32::from(z),
                p.palette[slot as usize].clone(),
            )
        })
        .collect();

    // Anchor on the tallest column (the mast) so callers can place it precisely.
    let mut anchor = (0, 0);
    let mut best = -1;
    for &(x, y, z, _) in &voxels {
        if y > best {
            best = y;
            anchor = (x, z);
        }
    }

    let max_extent = extent_from_anchor(&voxels, anchor.0, anchor.1);
    Ok(StructureSchematic {
        width,
        length,
        voxels,
        anchor_x: anchor.0,
        anchor_z: anchor.1,
        max_extent,
    })
}

/// Rotate a cardinal direction string by `k` clockwise quarter-turns.
fn rotate_dir(d: &str, k: u8) -> &'static str {
    const ORDER: [&str; 4] = ["north", "east", "south", "west"];
    match ORDER.iter().position(|&x| x == d) {
        Some(i) => ORDER[(i + k as usize) & 3],
        None => match d {
            "up" => "up",
            "down" => "down",
            _ => "north",
        },
    }
}

/// Rotate a rail `shape` by `k` quarter-turns; stairs shapes carry no absolute dir, returned as-is.
fn rotate_rail_shape(s: &str, k: u8) -> String {
    match s {
        "north_south" | "east_west" => if k & 1 == 1 {
            if s == "north_south" {
                "east_west"
            } else {
                "north_south"
            }
        } else {
            s
        }
        .to_string(),
        _ if s.starts_with("ascending_") => format!("ascending_{}", rotate_dir(&s[10..], k)),
        "north_east" | "north_west" | "south_east" | "south_west" => {
            let mut it = s.split('_');
            let a = rotate_dir(it.next().unwrap_or("north"), k);
            let b = rotate_dir(it.next().unwrap_or("east"), k);
            let (ns, ew) = if a == "north" || a == "south" {
                (a, b)
            } else {
                (b, a)
            };
            format!("{ns}_{ew}")
        }
        _ => s.to_string(),
    }
}

/// Rotate a block-state compound by `k` quarter-turns: facing, connection sides, rail shape, axis.
pub(crate) fn rotate_props(props: &Value, k: u8) -> Value {
    turn_props(props, k, false)
}

/// As `rotate_props`, and a standing sign's, banner's or head's sixteenths of a turn too.
pub(crate) fn rotate_drawing_props(props: &Value, k: u8) -> Value {
    turn_props(props, k, true)
}

fn turn_props(props: &Value, k: u8, sixteenths: bool) -> Value {
    let Value::Compound(c) = props else {
        return props.clone();
    };
    let mut out: HashMap<String, Value> = HashMap::with_capacity(c.len());
    for (key, val) in c {
        match (key.as_str(), val) {
            ("north" | "south" | "east" | "west", _) => {
                out.insert(rotate_dir(key, k).to_string(), val.clone());
            }
            ("facing", Value::String(s)) => {
                out.insert("facing".into(), Value::String(rotate_dir(s, k).to_string()));
            }
            ("shape", Value::String(s)) => {
                out.insert("shape".into(), Value::String(rotate_rail_shape(s, k)));
            }
            ("rotation", Value::String(s))
                if sixteenths && s.parse::<u8>().is_ok_and(|r| r < 16) =>
            {
                let r = (s.parse::<u8>().unwrap_or(0) + 4 * (k & 3)) % 16;
                out.insert("rotation".into(), Value::String(r.to_string()));
            }
            ("axis", Value::String(s)) if k & 1 == 1 => {
                let a = match s.as_str() {
                    "x" => "z",
                    "z" => "x",
                    o => o,
                };
                out.insert("axis".into(), Value::String(a.to_string()));
            }
            _ => {
                out.insert(key.clone(), val.clone());
            }
        }
    }
    Value::Compound(out)
}

/// A schematic laid out for stamping at a free yaw, voxels sorted so each column is contiguous.
/// For props that follow a real bearing instead of snapping to a quarter turn.
pub struct ColumnSchematic {
    pub width: i32,
    pub length: i32,
    palette: Vec<BlockWithProperties>,
    /// (x, y, z, palette slot), sorted by (x, z, y); y floored so the lowest layer is 0.
    voxels: Vec<(i16, i16, i16, u8)>,
    /// (offset, len) into `voxels`, indexed by `z * width + x`.
    columns: Vec<(u32, u32)>,
}

impl ColumnSchematic {
    pub fn load(gz_bytes: &[u8]) -> Result<Self, String> {
        let p = load_palettized(gz_bytes)?;
        let mut voxels = p.voxels;
        if voxels.is_empty() {
            return Err("no mapped blocks".to_string());
        }
        voxels.sort_unstable_by_key(|v| (v.0, v.2, v.1));

        let (w, l) = (p.width, p.length);
        let mut columns = vec![(0u32, 0u32); (w * l) as usize];
        let mut i = 0usize;
        while i < voxels.len() {
            let (x, _, z, _) = voxels[i];
            let mut j = i + 1;
            while j < voxels.len() && voxels[j].0 == x && voxels[j].2 == z {
                j += 1;
            }
            columns[(i32::from(z) * w + i32::from(x)) as usize] = (i as u32, (j - i) as u32);
            i = j;
        }
        Ok(Self {
            width: w,
            length: l,
            palette: p.palette,
            voxels,
            columns,
        })
    }

    fn column(&self, x: i32, z: i32) -> Option<&[(i16, i16, i16, u8)]> {
        if x < 0 || z < 0 || x >= self.width || z >= self.length {
            return None;
        }
        let (off, len) = self.columns[(z * self.width + x) as usize];
        (len > 0).then(|| &self.voxels[off as usize..(off + len) as usize])
    }

    /// Highest occupied layer. Only the asset tests need it.
    #[cfg(test)]
    pub fn height(&self) -> i32 {
        self.voxels
            .iter()
            .map(|v| i32::from(v.1))
            .max()
            .unwrap_or(0)
            + 1
    }
}

/// Per Z lift that tilts the model nose up. A shear, not a rotation, so each slice moves whole
/// and no block is lost or resampled. Nose is -Z, so slices ahead of the centre rise.
pub(crate) fn pitch_lift(length: i32, z: i32, pitch_degrees: f64) -> i32 {
    if pitch_degrees == 0.0 {
        return 0;
    }
    let centre = f64::from(length - 1) / 2.0;
    ((centre - f64::from(z)) * pitch_degrees.to_radians().tan()).round() as i32
}

/// Sine and cosine of a yaw, exact on quarter turns. cos(90 deg) comes back as 6.1e-17, which is
/// harmless in a rotation but under floor it tips boundary samples into the next cell.
fn yaw_sin_cos(yaw_degrees: f64) -> (f64, f64) {
    let quarters = yaw_degrees / 90.0;
    if (quarters - quarters.round()).abs() < 1e-9 {
        return match (quarters.round() as i64).rem_euclid(4) {
            0 => (0.0, 1.0),
            1 => (1.0, 0.0),
            2 => (0.0, -1.0),
            _ => (-1.0, 0.0),
        };
    }
    yaw_degrees.to_radians().sin_cos()
}

/// Model cell sampled by the world cell `(dx, dz)` blocks from the anchor.
/// Both sides use corner coordinates, so the offset stays an exact integer at a quarter turn.
#[inline]
fn sample_model_cell(w: i32, l: i32, dx: i32, dz: i32, sin_t: f64, cos_t: f64) -> (i32, i32) {
    let (dx, dz) = (f64::from(dx), f64::from(dz));
    (
        (f64::from(w) / 2.0 + dx * cos_t + dz * sin_t).floor() as i32,
        (f64::from(l) / 2.0 - dx * sin_t + dz * cos_t).floor() as i32,
    )
}

/// Stamps `schem` centred on (base_x, base_z), lowest block at `base_y`, yawed so its -Z face
/// points along `yaw_degrees` and tilted nose up by `pitch_degrees`.
/// Samples the destination grid, which stays hole free at any angle, like landmarks does.
/// Block states only rotate in quarter turns, so they snap to the nearest cardinal.
pub fn place_structure_yaw(
    editor: &mut WorldEditor,
    schem: &ColumnSchematic,
    base_x: i32,
    base_z: i32,
    base_y: i32,
    yaw_degrees: f64,
    pitch_degrees: f64,
) {
    let (w, l) = (schem.width, schem.length);
    let (cx, cz) = (f64::from(w) / 2.0, f64::from(l) / 2.0);
    let (sin_t, cos_t) = yaw_sin_cos(yaw_degrees);

    // Rotate states once per palette entry rather than once per voxel.
    let quarter = (yaw_degrees / 90.0).round().rem_euclid(4.0) as u8;
    let palette: Vec<BlockWithProperties> = if quarter == 0 {
        schem.palette.clone()
    } else {
        schem
            .palette
            .iter()
            .map(|b| {
                let props = b
                    .properties
                    .as_ref()
                    .map(|p| intern_props(rotate_props(p, quarter)));
                BlockWithProperties::from_arc(b.block, props)
            })
            .collect()
    };

    // Re-floor on the sheared extent so base_y stays the lowest block whatever the pitch.
    let lift_floor = schem
        .voxels
        .iter()
        .map(|&(_, y, z, _)| i32::from(y) + pitch_lift(l, i32::from(z), pitch_degrees))
        .min()
        .unwrap_or(0);

    // World AABB of the yawed footprint: transform its four corners.
    let (mut min_x, mut max_x, mut min_z, mut max_z) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for (mx, mz) in [
        (0.0, 0.0),
        (f64::from(w), 0.0),
        (0.0, f64::from(l)),
        (f64::from(w), f64::from(l)),
    ] {
        let (dx, dz) = (mx - cx, mz - cz);
        let wx = f64::from(base_x) + dx * cos_t - dz * sin_t;
        let wz = f64::from(base_z) + dx * sin_t + dz * cos_t;
        min_x = min_x.min(wx.floor() as i32);
        max_x = max_x.max(wx.ceil() as i32);
        min_z = min_z.min(wz.floor() as i32);
        max_z = max_z.max(wz.ceil() as i32);
    }

    for wz in min_z..=max_z {
        for wx in min_x..=max_x {
            let (mx, mz) = sample_model_cell(w, l, wx - base_x, wz - base_z, sin_t, cos_t);
            let Some(column) = schem.column(mx, mz) else {
                continue;
            };
            let lift = pitch_lift(l, mz, pitch_degrees) - lift_floor;
            for &(_, vy, _, slot) in column {
                // Empty blacklist forces overwrites so blocks land over water/terrain too.
                editor.set_block_with_properties_absolute(
                    palette[slot as usize].clone(),
                    wx,
                    base_y + i32::from(vy) + lift,
                    wz,
                    None,
                    Some(&[]),
                );
            }
        }
    }
}

/// Where a model's voxel columns land for one anchor and rotation.
struct Stamp {
    base_x: i32,
    base_z: i32,
    w: i32,
    l: i32,
    k: u8,
    ax: i32,
    az: i32,
}

impl Stamp {
    fn new(schem: &StructureSchematic, base_x: i32, base_z: i32, rot: u8) -> Self {
        let (k, w, l) = (rot & 3, schem.width, schem.length);
        let (ax, az) = rotate_xz(schem.anchor_x, schem.anchor_z, w, l, k);
        Stamp {
            base_x,
            base_z,
            w,
            l,
            k,
            ax,
            az,
        }
    }

    fn column(&self, vx: i32, vz: i32) -> (i32, i32) {
        let (rx, rz) = rotate_xz(vx, vz, self.w, self.l, self.k);
        (self.base_x + rx - self.ax, self.base_z + rz - self.az)
    }
}

/// The world columns, each once, that `place_structure` fills from the model's bottom
/// `storey` layers with the same anchor and rotation: what the model stands on, without
/// an overhang further up.
pub fn structure_base(
    schem: &StructureSchematic,
    base_x: i32,
    base_z: i32,
    rot: u8,
    storey: i32,
) -> Vec<(i32, i32)> {
    base_columns(schem, base_x, base_z, rot, storey, |_| true)
}

/// [`structure_base`] without the columns only plants stand in.
pub fn structure_footing(
    schem: &StructureSchematic,
    base_x: i32,
    base_z: i32,
    rot: u8,
    storey: i32,
) -> Vec<(i32, i32)> {
    base_columns(schem, base_x, base_z, rot, storey, |b| {
        !crate::ground_decoration::is_undergrowth(b)
    })
}

fn base_columns(
    schem: &StructureSchematic,
    base_x: i32,
    base_z: i32,
    rot: u8,
    storey: i32,
    keep: impl Fn(Block) -> bool,
) -> Vec<(i32, i32)> {
    let stamp = Stamp::new(schem, base_x, base_z, rot);
    let mut columns: Vec<(i32, i32)> = schem
        .voxels
        .iter()
        .filter(|&&(_, vy, _, ref b)| vy < storey && keep(b.block))
        .map(|&(vx, _, vz, _)| stamp.column(vx, vz))
        .collect();
    columns.sort_unstable();
    columns.dedup();
    columns
}

/// Stamp anchor at (base_x, base_z), lowest voxel at base_y, rotated by `rot`; `ground` fills under each column. Keep half-extent under TILE_EDITOR_HALO (64) or it clips at tile seams.
/// Returns whether it was placed.
pub fn place_structure(
    editor: &mut WorldEditor,
    schem: &StructureSchematic,
    base_x: i32,
    base_z: i32,
    base_y: i32,
    rot: u8,
    ground: Option<Block>,
) -> bool {
    // Skip if any voxel sits farther from the anchor than the tile halo, else it clips at seams.
    if schem.max_extent > crate::tile::TILE_EDITOR_HALO {
        eprintln!(
            "structure extent {} exceeds tile halo {}; skipping to avoid seam clipping",
            schem.max_extent,
            crate::tile::TILE_EDITOR_HALO
        );
        return false;
    }
    let stamp = Stamp::new(schem, base_x, base_z, rot);
    let k = stamp.k;
    // Voxels share their states, so each distinct one is rotated once per placement.
    let mut rotated: Vec<(*const Value, Arc<Value>)> = Vec::new();
    let mut plants = Vec::new();
    for (vx, vy, vz, bwp) in &schem.voxels {
        let (wx, wz) = stamp.column(*vx, *vz);
        let placed = if k == 0 {
            bwp.clone()
        } else {
            let props = bwp.properties.as_ref().map(|p| {
                match rotated
                    .iter()
                    .find(|(src, _)| std::ptr::eq(*src, Arc::as_ptr(p)))
                {
                    Some((_, r)) => Arc::clone(r),
                    None => {
                        let r = intern_props(rotate_props(p, k));
                        rotated.push((Arc::as_ptr(p), Arc::clone(&r)));
                        r
                    }
                }
            });
            BlockWithProperties::from_arc(bwp.block, props)
        };
        if let Some(g) = ground {
            editor.set_block_absolute(g, wx, base_y - 1, wz, None, Some(&[]));
        }
        if crate::ground_decoration::is_undergrowth(placed.block) {
            plants.push((wx, base_y + vy, wz, placed));
            continue;
        }
        // Empty blacklist forces overwrites so blocks land over water/terrain too.
        editor.set_block_with_properties_absolute(placed, wx, base_y + vy, wz, None, Some(&[]));
    }
    // Plants go in last, once the model's own blocks are there to stand on.
    plants.sort_unstable_by_key(|p| p.1);
    for (x, y, z, plant) in plants {
        let free = editor
            .get_block_absolute(x, y, z)
            .is_none_or(crate::ground_decoration::is_undergrowth);
        if free && plant_holds(editor, x, y, z, plant.block) {
            editor.set_block_with_properties_absolute(plant, x, y, z, None, Some(&[]));
        }
    }
    true
}

/// Ground under a model's plant: a solid block, or the terrain level the ground pass lays.
fn plant_holds(editor: &WorldEditor, x: i32, y: i32, z: i32, plant: Block) -> bool {
    use crate::ground_decoration::{LOOSE_PLANTS, PLANT_LOWER_HALVES, STACKED_PLANT_PARTS};
    let below = editor.get_block_absolute(x, y - 1, z);
    // A lower half under a world block would stand without its top.
    if PLANT_LOWER_HALVES.contains(&plant)
        && editor
            .get_block_absolute(x, y + 1, z)
            .is_some_and(|b| !crate::ground_decoration::is_undergrowth(b))
    {
        return false;
    }
    if STACKED_PLANT_PARTS.contains(&plant) {
        if below.is_some_and(|b| b == plant || PLANT_LOWER_HALVES.contains(&b)) {
            return true;
        }
        if !matches!(plant, SUGAR_CANE | CACTUS) {
            return false;
        }
    }
    match below {
        Some(b) => !LOOSE_PLANTS.contains(&b) && b != WATER && b != LAVA,
        None => y - 1 == editor.get_ground_level(x, z),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawing_beside_another_goes_where_they_meet_least() {
        let floor = |w: i32, l: i32| -> HashSet<(i32, i32)> {
            (0..w).flat_map(|x| (0..l).map(move |z| (x, z))).collect()
        };
        let (one, two) = (floor(20, 12), floor(14, 9));
        // Half way it gives way, and what fits wall to wall stays there.
        assert_eq!(apart(&one, &two, (19.45, 1.2)), (20, 1));
        assert_eq!(apart(&one, &two, (20.45, 1.2)), (20, 1));
        assert_eq!(apart(&one, &two, (19.1, 1.2)), (19, 1));
        assert_eq!(apart(&one, &two, (-13.45, -0.4)), (-14, 0));
        assert_eq!(apart(&HashSet::new(), &one, (0.0, 0.0)), (0, 0));
    }

    /// A model's plant lands only on ground: its own block, or the terrain the ground pass lays.
    #[test]
    fn a_models_plants_need_ground_under_them() {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;
        let bbox = XZBBox::rect_from_min_max(-16, -16, 16, 16).unwrap();
        let llbbox = LLBBox::new(48.13, 11.57, 48.14, 11.58).unwrap();
        let mut editor =
            WorldEditor::new(std::path::PathBuf::from("/dev/null/unused"), &bbox, llbbox);
        let s = BlockWithProperties::simple;
        // A stone with grass on it, grass beside it, and grass stacked on that grass.
        let schem = StructureSchematic {
            width: 2,
            length: 1,
            voxels: vec![
                (0, 0, 0, s(STONE)),
                (0, 1, 0, s(GRASS)),
                (1, 0, 0, s(GRASS)),
                (1, 1, 0, s(GRASS)),
            ],
            anchor_x: 0,
            anchor_z: 0,
            max_extent: 1,
        };
        // Without terrain the ground is at 0: stamped on it, the loose grass has its surface.
        assert!(place_structure(&mut editor, &schem, 0, 0, 1, 0, None));
        assert_eq!(editor.get_block_absolute(0, 2, 0), Some(GRASS));
        assert_eq!(editor.get_block_absolute(1, 1, 0), Some(GRASS));
        assert_eq!(editor.get_block_absolute(1, 2, 0), None, "grass on grass");
        // A block too high, the loose grass would hang over the ground.
        assert!(place_structure(&mut editor, &schem, 0, 5, 2, 0, None));
        assert_eq!(editor.get_block_absolute(0, 3, 5), Some(GRASS));
        assert_eq!(editor.get_block_absolute(1, 2, 5), None);
        // On a surface already laid it stands on that.
        editor.set_block_absolute(COARSE_DIRT, 1, 1, 10, None, None);
        assert!(place_structure(&mut editor, &schem, 0, 10, 2, 0, None));
        assert_eq!(editor.get_block_absolute(1, 2, 10), Some(GRASS));
        // Tall grass under a world block goes in neither half.
        let tall = StructureSchematic {
            width: 1,
            length: 1,
            voxels: vec![
                (0, 0, 0, s(TALL_GRASS_BOTTOM)),
                (0, 1, 0, s(TALL_GRASS_TOP)),
            ],
            anchor_x: 0,
            anchor_z: 0,
            max_extent: 0,
        };
        editor.set_block_absolute(STONE, 5, 2, 0, None, None);
        assert!(place_structure(&mut editor, &tall, 5, 0, 1, 0, None));
        assert_eq!(editor.get_block_absolute(5, 1, 0), None);
        assert!(place_structure(&mut editor, &tall, 7, 0, 1, 0, None));
        assert_eq!(editor.get_block_absolute(7, 1, 0), Some(TALL_GRASS_BOTTOM));
        assert_eq!(editor.get_block_absolute(7, 2, 0), Some(TALL_GRASS_TOP));
    }

    /// A quarter turn has to be an exact permutation. A half cell offset between the two
    /// conventions used to stamp every other row twice and stretch the model.
    #[test]
    fn quarter_turns_sample_each_model_cell_exactly_once() {
        let (w, l) = (45, 40);
        for quarter in 0..4 {
            let (sin_t, cos_t) = yaw_sin_cos(f64::from(quarter * 90));
            let mut seen = vec![0u32; (w * l) as usize];
            // Sweep a window comfortably larger than the yawed footprint.
            let r = w + l;
            for dz in -r..=r {
                for dx in -r..=r {
                    let (mx, mz) = sample_model_cell(w, l, dx, dz, sin_t, cos_t);
                    if (0..w).contains(&mx) && (0..l).contains(&mz) {
                        seen[(mz * w + mx) as usize] += 1;
                    }
                }
            }
            assert!(
                seen.iter().all(|&n| n == 1),
                "quarter turn {quarter}: {} cells missed, {} sampled twice or more",
                seen.iter().filter(|&&n| n == 0).count(),
                seen.iter().filter(|&&n| n > 1).count(),
            );
        }
    }

    /// Off axis yaws alias, which is fine on a hull, but the stamped area must still match the
    /// model or it is being stretched rather than resampled.
    #[test]
    fn oblique_yaw_keeps_coverage_close_to_the_model_area() {
        let (w, l) = (45, 40);
        for yaw in [17.0_f64, 33.5, 45.0, 61.0, 128.0, 213.7, 301.0] {
            let (sin_t, cos_t) = yaw_sin_cos(yaw);
            let mut hit = vec![false; (w * l) as usize];
            let r = w + l;
            let mut stamped = 0usize;
            for dz in -r..=r {
                for dx in -r..=r {
                    let (mx, mz) = sample_model_cell(w, l, dx, dz, sin_t, cos_t);
                    if (0..w).contains(&mx) && (0..l).contains(&mz) {
                        hit[(mz * w + mx) as usize] = true;
                        stamped += 1;
                    }
                }
            }
            let area = (w * l) as usize;
            let missed = hit.iter().filter(|&&h| !h).count();
            // Worst case is 45 degrees, which skips about a sixth of the columns.
            assert!(
                missed * 4 < area,
                "yaw {yaw}: {missed}/{area} model columns never sampled"
            );
            assert!(
                stamped.abs_diff(area) * 20 < area,
                "yaw {yaw}: stamped {stamped} cells for a {area}-cell model"
            );
        }
    }

    #[test]
    fn varint_decode() {
        assert_eq!(decode_varints(&[0xAC, 0x02]), vec![300]);
        assert_eq!(decode_varints(&[0x01, 0x80, 0x01]), vec![1, 128]);
    }

    #[test]
    fn parse_state_reads_properties() {
        let v = parse_state("minecraft:sandstone_wall[east=low,up=true]").unwrap();
        match v {
            Value::Compound(c) => {
                assert_eq!(c.get("east"), Some(&Value::String("low".to_string())));
                assert_eq!(c.get("up"), Some(&Value::String("true".to_string())));
            }
            _ => panic!("expected compound"),
        }
        assert!(parse_state("minecraft:stone").is_none());
    }

    #[test]
    fn maps_known_blocks_drops_unknown() {
        assert!(map_structure_block("minecraft:sandstone").is_some());
        assert!(map_structure_block("minecraft:iron_bars[north=true]").is_some());
        assert!(map_structure_block("minecraft:air").is_none());
        assert!(map_structure_block("minecraft:diamond_block").is_none());
    }

    /// Gzipped Sponge v2 with `entries` single-byte indices, all sandstone.
    fn schem_bytes(width: i16, height: i16, length: i16, entries: usize) -> Vec<u8> {
        use std::io::Write;
        let mut palette = HashMap::new();
        palette.insert("minecraft:sandstone".to_string(), Value::Int(0));
        let mut root = HashMap::new();
        root.insert("Width".to_string(), Value::Short(width));
        root.insert("Height".to_string(), Value::Short(height));
        root.insert("Length".to_string(), Value::Short(length));
        root.insert("Palette".to_string(), Value::Compound(palette));
        root.insert(
            "BlockData".to_string(),
            Value::ByteArray(fastnbt::ByteArray::new(vec![0i8; entries])),
        );
        let nbt = fastnbt::to_bytes(&Value::Compound(root)).unwrap();
        let mut out = Vec::new();
        let mut enc = flate2::write::GzEncoder::new(&mut out, flate2::Compression::fast());
        enc.write_all(&nbt).unwrap();
        enc.finish().unwrap();
        out
    }

    fn gz(raw: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut out = Vec::new();
        let mut enc = flate2::write::GzEncoder::new(&mut out, flate2::Compression::fast());
        enc.write_all(raw).unwrap();
        enc.finish().unwrap();
        out
    }

    /// An unnamed root compound around `body`, as raw NBT.
    fn root_around(body: &[u8]) -> Vec<u8> {
        [&[10u8, 0, 0][..], body, &[0]].concat()
    }

    fn refused_unread(raw: &[u8]) -> String {
        let why = load_drawing(&gz(raw), 32 << 20, false, 0).err().unwrap();
        assert!(nbt_within_bounds(raw).is_err());
        why
    }

    #[test]
    fn a_drawing_file_beyond_the_bounds_is_refused_before_it_is_parsed() {
        // Lists nested 200,000 deep would overflow the parser's stack.
        let mut deep = vec![9u8, 0, 1, b'x'];
        for _ in 0..200_000 {
            deep.extend([9, 0, 0, 0, 1]);
        }
        deep.extend([0, 0, 0, 0, 0]);
        let why = refused_unread(&root_around(&deep));
        assert!(why.contains("no NBT a drawing"), "{why}");
        // A list of 100,000 empty compounds, and a text no schematic holds.
        let mut many = vec![9u8, 0, 1, b'x', 10];
        many.extend(100_000u32.to_be_bytes());
        many.extend(vec![0u8; 100_000]);
        assert!(refused_unread(&root_around(&many)).contains("no NBT"));
        let mut long = vec![8u8, 0, 1, b'x'];
        long.extend(4000u16.to_be_bytes());
        long.extend(vec![b'a'; 4000]);
        assert!(refused_unread(&root_around(&long)).contains("no NBT"));
        let mut cut = vec![9u8, 0, 1, b'x', 1];
        cut.extend(9u32.to_be_bytes());
        assert!(refused_unread(&root_around(&cut)).contains("no NBT"));
        // A schematic's own shape passes.
        let schem = test_schem([2, 1, 1], &[([0, 0, 0], "minecraft:stone")]);
        assert!(load_drawing(&schem, 32 << 20, false, 0).is_ok());
    }

    fn schem_of(palette: &[(&str, Value)], data: Vec<i8>) -> Vec<u8> {
        let palette = palette.iter().map(|(n, v)| (n.to_string(), v.clone()));
        let blocks = HashMap::from([
            ("Palette".to_string(), Value::Compound(palette.collect())),
            (
                "Data".to_string(),
                Value::ByteArray(fastnbt::ByteArray::new(data)),
            ),
        ]);
        let schematic = HashMap::from([
            ("Width".to_string(), Value::Short(3)),
            ("Height".to_string(), Value::Short(1)),
            ("Length".to_string(), Value::Short(1)),
            ("Blocks".to_string(), Value::Compound(blocks)),
        ]);
        let root = HashMap::from([("Schematic".to_string(), Value::Compound(schematic))]);
        gz(&fastnbt::to_bytes(&Value::Compound(root)).unwrap())
    }

    // A drawing is placed whole or not at all; a bundled model keeps what it can read.
    #[test]
    fn a_drawing_with_a_palette_amiss_is_refused_whole() {
        let stone = ("minecraft:stone", Value::Int(1));
        let unindexed = schem_of(
            &[stone.clone(), ("minecraft:dirt", Value::Short(2))],
            vec![1; 3],
        );
        let unlisted = schem_of(std::slice::from_ref(&stone), vec![1, 2, 1]);
        let shared = schem_of(&[stone, ("minecraft:dirt", Value::Int(1))], vec![1; 3]);
        for (file, why) in [
            (unindexed, "no index"),
            (unlisted, "does not list"),
            (shared, "share an index"),
        ] {
            let said = load_drawing(&file, 32 << 20, false, 0).err().unwrap();
            assert!(said.contains(why), "{said}");
            assert!(load_palettized(&file).is_ok());
        }
    }

    /// A box of `size` with stone in its lowest `layers`.
    fn stone_schem(size: [i16; 3], layers: i16) -> Vec<u8> {
        let [width, height, length] = size.map(|s| s as usize);
        let mut cells = vec![0; width * height * length];
        cells[..width * layers as usize * length].fill(1);
        let palette = [
            ("minecraft:air", Value::Int(0)),
            ("minecraft:stone", Value::Int(1)),
        ];
        let blocks = HashMap::from([
            (
                "Palette".to_string(),
                Value::Compound(palette.map(|(n, v)| (n.to_string(), v)).into()),
            ),
            (
                "Data".to_string(),
                Value::ByteArray(fastnbt::ByteArray::new(cells)),
            ),
        ]);
        let schematic = HashMap::from([
            ("Width".to_string(), Value::Short(size[0])),
            ("Height".to_string(), Value::Short(size[1])),
            ("Length".to_string(), Value::Short(size[2])),
            ("Blocks".to_string(), Value::Compound(blocks)),
        ]);
        let root = HashMap::from([("Schematic".to_string(), Value::Compound(schematic))]);
        gz(&fastnbt::to_bytes(&Value::Compound(root)).unwrap())
    }

    // A small file of a large solid box would cost gigabytes at placing.
    #[test]
    fn a_drawing_holds_a_bounded_box_and_count_of_blocks() {
        let load = |size: [i16; 3], layers: i16| {
            let file = stone_schem(size, layers);
            load_drawing(&file, 48 << 20, false, 0).map(|d| d.0.voxels.len())
        };
        let why = load([256, 520, 256], 1).err().unwrap();
        assert!(why.contains("box is larger"), "{why}");
        let why = load([200, 60, 200], 60).err().unwrap();
        assert!(why.contains("more blocks"), "{why}");
        assert_eq!(load([100, 60, 100], 60), Ok(600_000));
        // The box of the tallest tower there is.
        assert_eq!(load([150, 830, 150], 2), Ok(45_000));
    }

    fn kept_states(name: &str) -> Option<Vec<String>> {
        let block = map_drawing_block(name, &|_| Some(UNNAMED)).ok()??;
        let Some(Value::Compound(states)) = block.properties.as_deref() else {
            return Some(Vec::new());
        };
        let mut kept: Vec<String> = states
            .iter()
            .map(|(k, v)| match v {
                Value::String(v) => format!("{k}={v}"),
                _ => panic!("{k} is no text"),
            })
            .collect();
        kept.sort();
        Some(kept)
    }

    #[test]
    fn a_drawing_names_only_blocks_of_the_game_that_neither_act_nor_keep_data() {
        let refused = |name: &str| drawing_block(name).err().unwrap_or_default();
        // Not a block of the oldest version that takes names: a typo, or one too new.
        for name in [
            "minecraft:block_of_tomorrow",
            "minecraft:leaf_litter",
            "minecraft:stone_brik",
        ] {
            assert!(refused(name).contains("does not place"), "{name}");
        }
        for name in [
            "minecraft:infested_stone_bricks",
            "minecraft:frogspawn",
            "minecraft:turtle_egg[eggs=2,hatch=0]",
            "minecraft:sniffer_egg",
            "minecraft:dried_ghast",
            "minecraft:water_cauldron[level=3]",
            "minecraft:lava_cauldron",
            "minecraft:powder_snow_cauldron[level=1]",
            "minecraft:trial_spawner",
            "minecraft:sticky_piston[facing=up]",
            "minecraft:end_gateway",
            "minecraft:sculk_shrieker[can_summon=true]",
            "minecraft:soul_fire",
            "minecraft:oak_hanging_sign[rotation=2]",
            "minecraft:trapped_chest[facing=north]",
            "minecraft:wheat[age=7]",
            "minecraft:frosted_ice[age=0]",
            "minecraft:redstone_block",
            "minecraft:redstone_torch[lit=true]",
            "minecraft:redstone_wall_torch[facing=north,lit=true]",
            "minecraft:observer[facing=up,powered=false]",
            "minecraft:sponge",
            "minecraft:carrots",
            "minecraft:bamboo[age=1,leaves=large,stage=0]",
        ] {
            assert!(refused(name).contains("does not place"), "{name}");
        }
        for name in [
            "minecraft:cauldron",
            "minecraft:fire_coral",
            "minecraft:bone_block",
            "minecraft:purpur_pillar[axis=x]",
            "minecraft:wet_sponge",
            "minecraft:magma_block",
        ] {
            assert!(drawing_block(name).is_ok(), "{name}");
        }
        // A way to face that cannot be turned keeps the drawing out.
        for name in [
            "minecraft:oak_stairs[facing=sideways]",
            "minecraft:oak_log[axis=w]",
            "minecraft:oak_sign[rotation=16]",
            "minecraft:rail[shape=ascending_up]",
            "minecraft:light[level=16]",
        ] {
            assert!(refused(name).contains("no form"), "{name}");
        }
    }

    // Shape and direction stay, over the table's own states; nothing arrives powered, lit or wet.
    #[test]
    fn a_drawings_block_keeps_only_its_shape_and_direction() {
        for (name, kept) in [
            (
                "minecraft:lever[face=wall,facing=north,powered=true]",
                &["face=wall", "facing=north"][..],
            ),
            (
                "minecraft:oak_button[face=floor,facing=north,powered=true]",
                &["face=floor", "facing=north"],
            ),
            ("minecraft:redstone_lamp[lit=true]", &["lit=true"]),
            (
                "minecraft:white_candle[candles=2,lit=true]",
                &["candles=2", "lit=true"],
            ),
            ("minecraft:redstone_ore[lit=true]", &[]),
            ("minecraft:light[level=7,waterlogged=true]", &["level=7"]),
            ("minecraft:light", &[]),
            (
                "minecraft:campfire[facing=north,lit=false,signal_fire=false]",
                &["facing=north", "lit=false"],
            ),
            (
                "minecraft:sea_pickle[pickles=3,waterlogged=true]",
                &["pickles=3", "waterlogged=false"],
            ),
            ("minecraft:sea_pickle", &["pickles=2", "waterlogged=false"]),
            ("minecraft:tube_coral", &["waterlogged=false"]),
            ("minecraft:dead_brain_coral_fan", &["waterlogged=false"]),
            ("minecraft:tube_coral_block", &[]),
            (
                "minecraft:oak_leaves[waterlogged=false]",
                &["persistent=true", "waterlogged=false"],
            ),
            (
                "minecraft:pointed_dripstone[thickness=tip,vertical_direction=down]",
                &["thickness=tip", "vertical_direction=down"],
            ),
            (
                "minecraft:oak_fence_gate[facing=north,in_wall=true,open=false,powered=false]",
                &["facing=north", "in_wall=true", "open=false"],
            ),
            ("minecraft:cake[bites=3]", &["bites=3"]),
            (
                "minecraft:pink_petals[facing=east,flower_amount=3]",
                &["facing=east", "flower_amount=3"],
            ),
            ("minecraft:note_block[instrument=bell,note=3]", &[]),
            ("minecraft:water[level=0]", &["level=0"]),
            (
                "minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=true]",
                &[
                    "facing=east",
                    "half=bottom",
                    "shape=straight",
                    "waterlogged=false",
                ],
            ),
            (
                "minecraft:oak_leaves[distance=3,persistent=false]",
                &["persistent=true"],
            ),
            (
                "minecraft:stone_brick_wall[east=low,north=none,south=tall,up=true,west=none]",
                &[
                    "east=low",
                    "north=none",
                    "south=tall",
                    "up=true",
                    "west=none",
                ],
            ),
        ] {
            let kept: Vec<String> = kept.iter().map(|s| s.to_string()).collect();
            assert_eq!(kept_states(name), Some(kept), "{name}");
        }
    }

    // Every output format takes a building entry's drawing only where its blocks are in the table.
    #[test]
    fn the_blocks_building_entries_name_are_in_the_table() {
        for name in [
            "bone_block",
            "stripped_birch_wood",
            "mangrove_wood",
            "mud_brick_wall",
            "brown_glazed_terracotta",
            "potted_allium",
            "light_gray_stained_glass_pane",
            "brown_stained_glass_pane",
            "birch_planks",
            "blue_concrete",
            "cyan_stained_glass",
            "dead_bush",
            "deepslate_bricks",
            "lime_terracotta",
            "mud_brick_slab",
            "mud_brick_stairs",
            "mud_bricks",
            "pink_terracotta",
            "pink_tulip",
            "rail",
            "redstone_lamp",
            "terracotta",
            "yellow_concrete",
        ] {
            assert_eq!(drawing_block_listed(name), Ok(BlockNeeds::TABLE), "{name}");
        }
    }

    #[test]
    fn a_drawing_of_table_blocks_comes_out_as_drawn() {
        let drawn = [
            "minecraft:bone_block[axis=y]",
            "minecraft:brown_glazed_terracotta[facing=east]",
            "minecraft:light_gray_stained_glass_pane[east=true,north=false,south=false,waterlogged=false,west=true]",
            "minecraft:mud_brick_slab[type=top,waterlogged=false]",
            "minecraft:mud_brick_stairs[facing=north,half=top,shape=outer_left,waterlogged=false]",
            "minecraft:mud_brick_wall[east=low,north=none,south=tall,up=true,waterlogged=false,west=none]",
            "minecraft:potted_allium",
            "minecraft:rail[shape=north_east,waterlogged=false]",
            "minecraft:redstone_lamp[lit=false]",
            "minecraft:stripped_birch_wood[axis=x]",
        ];
        let cells: Vec<([i16; 3], &str)> = drawn
            .iter()
            .enumerate()
            .map(|(x, &state)| ([x as i16, 0, 0], state))
            .collect();
        let schem = test_schem([drawn.len() as i16, 1, 1], &cells);
        let (drawing, _, beyond) = load_drawing(&schem, 32 << 20, false, 0).unwrap();
        assert_eq!(beyond, BlockNeeds::TABLE);
        let mut out = vec![String::new(); drawn.len()];
        for &(x, _, _, slot) in &drawing.voxels {
            let block = &drawing.palette[slot as usize];
            let mut states: Vec<String> = match block.properties.as_deref() {
                Some(Value::Compound(states)) => states
                    .iter()
                    .map(|(k, v)| match v {
                        Value::String(v) => format!("{k}={v}"),
                        _ => panic!("{k} is no text"),
                    })
                    .collect(),
                _ => Vec::new(),
            };
            states.sort();
            let name = format!("minecraft:{}", block.block.name());
            out[x as usize] = match states.is_empty() {
                true => name,
                false => format!("{name}[{}]", states.join(",")),
            };
        }
        assert_eq!(out, drawn);
    }

    // Sand, gravel, concrete powder and anvils stay only where something holds them up.
    #[test]
    fn a_block_that_would_fall_keeps_the_drawing_out() {
        let load = |cells: &[([i16; 3], &str)], ground_y: i32| {
            load_drawing(&test_schem([2, 3, 1], cells), 32 << 20, false, ground_y)
        };
        let sand = "minecraft:sand";
        assert!(load(&[([0, 0, 0], "minecraft:stone"), ([0, 1, 0], sand)], 0).is_ok());
        assert!(load(
            &[
                ([0, 0, 0], "minecraft:oak_slab[type=bottom]"),
                ([0, 1, 0], sand)
            ],
            0
        )
        .is_ok());
        assert!(load(&[([0, 0, 0], sand)], 0).is_ok(), "on the ground");
        assert!(
            load(&[([0, 1, 0], sand)], 1).is_ok(),
            "on the ground, a layer up"
        );
        let why = load(&[([1, 0, 0], "minecraft:stone"), ([0, 1, 0], sand)], 0)
            .err()
            .unwrap();
        assert!(why.contains("sand in it would fall"), "{why}");
        let powder = "minecraft:white_concrete_powder";
        let on_grass = [([0, 0, 0], "minecraft:short_grass"), ([0, 1, 0], powder)];
        assert!(load(&on_grass, 0).is_err());
        let anvil = [
            ([0, 0, 0], "minecraft:stone"),
            ([0, 2, 0], "minecraft:anvil[facing=north]"),
        ];
        assert!(load(&anvil, 0).is_err());
    }

    // Turned cells come column by column, a file's layer by layer.
    #[test]
    fn a_turned_drawing_keeps_a_block_that_is_held_up() {
        let load = |held: bool| {
            let columns = (0..6).flat_map(|x| [(x, 0, 0, 0), (x, 1, 0, 1)]);
            let cells = crate::structures::free_turn::Cells {
                size: [6, 2, 1],
                origin: [0, 0, 0],
                states: ["minecraft:stone", "minecraft:sand"]
                    .map(String::from)
                    .into(),
                voxels: columns
                    .filter(|&(x, y, ..)| held || x != 5 || y > 0)
                    .collect(),
                shared: vec![(2, 1, 0, 1)],
            };
            turned_blocks(&cells, false)
        };
        assert!(load(true).is_ok());
        assert!(load(false).is_err());
    }

    // BlockData must match the declared volume. A stream that runs long or short
    // would otherwise fold into out-of-range Y instead of failing.
    #[test]
    fn block_data_length_must_match_the_volume() {
        let p = load_palettized(&schem_bytes(2, 3, 2, 12)).expect("exact volume loads");
        assert_eq!(p.voxels.len(), 12);
        for &(_, y, _, _) in &p.voxels {
            assert!((0..3).contains(&y), "y {y} outside the declared height");
        }
        assert!(
            load_palettized(&schem_bytes(2, 3, 2, 13)).is_err(),
            "too long"
        );
        assert!(
            load_palettized(&schem_bytes(2, 3, 2, 11)).is_err(),
            "too short"
        );
    }
}
