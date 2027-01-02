use crate::block_definitions::Block;
use fastnbt::Value;
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::sync::Mutex;

/* * This file contains data converted from MC2MT.
 * Original C++ Source Copyright (C) 2016 rollerozxa
 * * Converted to Rust and modified by 3rd3 in 2026.
 * * This file is free software; you can redistribute it and/or
 * modify it under the terms of the GNU Lesser General Public
 * License as published by the Free Software Foundation; either
 * version 2.1 of the License, or (at your option) any later version.
 */

// Part of the table below no longer comes from MC2MT: node names added or
// corrected since are read off the Mineclonia source (mods/ITEMS/**), which is
// LGPL-2.1-or-later as well. The MC2MT attribution above still applies -- the
// conv_* helpers are direct ports of its C macros, and most of the mapping is
// unchanged from it.

/// Supported Luanti game pack
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, clap::ValueEnum)]
pub enum LuantiGame {
    /// Close to Minecraft, with most of its blocks
    #[default]
    Mineclonia,
    /// Minetest Game, the simpler game Luanti used to come with
    #[value(name = "minetest", aliases = ["minetest_game", "minetest-game"])]
    MinetestGame,
}

impl LuantiGame {
    /// Returns the gameid string for world.mt
    pub fn game_id(&self) -> &'static str {
        match self {
            Self::Mineclonia => "mineclonia",
            // The engine drops the "_game" of the folder minetest_game.
            Self::MinetestGame => "minetest",
        }
    }

    /// The game a GUI output format ("luanti_mineclonia", "luanti_minetest") names, if any.
    pub fn from_world_format(format: &str) -> Option<Self> {
        match format.strip_prefix("luanti")? {
            "_minetest" => Some(Self::MinetestGame),
            _ => Some(Self::Mineclonia),
        }
    }
}

/// A Luanti node with its name and param2 value
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LuantiNode {
    pub name: &'static str,
    pub param2: u8,
}

// ---------------------------------------------------------------------------
// MC2MT-style conversion functions
// ---------------------------------------------------------------------------
// Ported from MC2MT's conversions.h (C macros → Rust functions).
// Each function resolves block properties into a LuantiNode with both
// the correct node name AND the correct facedir/wallmounted param2.

/// MC facing direction → Luanti facedir (with Z-axis flip applied).
///
/// Minecraft:  Z+ = South, Z- = North
/// Luanti:     Z+ = North, Z- = South
///
/// Facedir mapping:
///   "north" (-Z_mc = +Z_lt) → 0
///   "east"  (+X)             → 1
///   "south" (+Z_mc = -Z_lt) → 2
///   "west"  (-X)             → 3
pub(crate) fn facing_to_facedir(facing: &str) -> u8 {
    match facing {
        "north" => 0,
        "east" => 1,
        "south" => 2,
        "west" => 3,
        _ => 0,
    }
}

/// Read a string property from an optional NBT compound.
pub(crate) fn prop_str<'a>(props: Option<&'a Value>, key: &str) -> Option<&'a str> {
    match props {
        Some(Value::Compound(map)) => match map.get(key) {
            Some(Value::String(s)) => Some(s.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// Check if a string property equals a specific value.
pub(crate) fn prop_eq(props: Option<&Value>, key: &str, val: &str) -> bool {
    prop_str(props, key) == Some(val)
}

/// MC2MT `CONV_TRAPDOOR` equivalent.
///
/// Resolves facing × open × half properties into (node_name, facedir param2).
///
/// MC2MT expands CONV_TRAPDOOR(id, mcn, mtn) into 16 CONV_DP entries:
///   data 0–3   (closed, bottom) → mtn,       param2 = facedir
///   data 4–7   (open,   bottom) → mtn_open,  param2 = facedir
///   data 8–11  (closed, top)    → mtn,       param2 = facedir + 20
///   data 12–15 (open,   top)    → mtn_open,  param2 = facedir + 20
/// Door halves: the stored props decide, else the id (the *_UPPER ids are top).
fn conv_door(props: Option<&Value>, id: u16, species: &str) -> LuantiNode {
    let is_upper = match prop_str(props, "half") {
        Some(h) => h == "upper",
        None => matches!(id, 107 | 365 | 366),
    };
    let name: &'static str = match (species, is_upper) {
        ("dark_oak", false) => "mcl_doors:door_dark_oak_b_1",
        ("dark_oak", true) => "mcl_doors:door_dark_oak_t_1",
        ("spruce", false) => "mcl_doors:door_spruce_b_1",
        ("spruce", true) => "mcl_doors:door_spruce_t_1",
        ("birch", false) => "mcl_doors:door_birch_b_1",
        ("birch", true) => "mcl_doors:door_birch_t_1",
        ("iron", false) => "mcl_doors:iron_door_b_1",
        ("iron", true) => "mcl_doors:iron_door_t_1",
        (_, false) => "mcl_doors:door_oak_b_1",
        (_, true) => "mcl_doors:door_oak_t_1",
    };
    LuantiNode {
        name,
        param2: facing_to_facedir(prop_str(props, "facing").unwrap_or("north")),
    }
}

/// Beds: the foot is the bottom node and the head the top one, both turned towards
/// the head. The red bed ids carry their part and facing as default properties.
fn conv_bed(block: Block, props: Option<&Value>, colour: &str) -> LuantiNode {
    let defaults = block.properties();
    let props = props.or(defaults.as_ref());
    let head = prop_eq(props, "part", "head");
    let name = match (colour, head) {
        ("white", false) => "mcl_beds:bed_white_bottom",
        ("white", true) => "mcl_beds:bed_white_top",
        (_, false) => "mcl_beds:bed_red_bottom",
        (_, true) => "mcl_beds:bed_red_top",
    };
    LuantiNode {
        name,
        param2: facing_to_facedir(prop_str(props, "facing").unwrap_or("north")),
    }
}

fn conv_trapdoor(props: Option<&Value>, closed: &'static str, open: &'static str) -> LuantiNode {
    let facing = prop_str(props, "facing").unwrap_or("north");
    let is_open = prop_eq(props, "open", "true");
    let is_top = prop_eq(props, "half", "top");
    let base = facing_to_facedir(facing);
    let param2 = if is_top { base + 20 } else { base };
    let name = if is_open { open } else { closed };
    LuantiNode { name, param2 }
}

/// MC2MT `CONV_STAIR` equivalent.
///
/// MC2MT expands CONV_STAIR(id, mcn, mtn) into 8 CONV_DP entries:
///   data 0–3 (bottom) → mtn, param2 = facedir
///   data 4–7 (top)    → mtn, param2 = facedir + 20
fn conv_stair(props: Option<&Value>, name: &'static str) -> LuantiNode {
    let facing = prop_str(props, "facing").unwrap_or("north");
    let is_top = prop_eq(props, "half", "top");
    let base = facing_to_facedir(facing);
    let param2 = if is_top { base + 20 } else { base };
    LuantiNode { name, param2 }
}

/// MC2MT `CONV_SLAB` equivalent, for every slab at once.
///
/// Mineclonia registers each slab `mcl_stairs:slab_X` as three nodes:
///   bottom → `slab_X`, top → `slab_X_top`, double → `slab_X_double`.
/// The half comes from the stored `type`, else from the block's own default
/// (a few slab ids are the top half unless told otherwise).
fn slab_half(block: Block, props: Option<&Value>, name: &'static str) -> &'static str {
    if !name.starts_with("mcl_stairs:slab_") || name.ends_with("_double") {
        return name;
    }
    let half = prop_str(props, "type").or_else(|| {
        (block == crate::block_definitions::OAK_SLAB_TOP
            || block == crate::block_definitions::QUARTZ_SLAB_TOP)
            .then_some("top")
    });
    let suffix = match half {
        Some("top") => "_top",
        Some("double") => "_double",
        _ => return name,
    };
    // A few dozen slab names in all, each spelled out once.
    static NAMES: Lazy<Mutex<HashMap<(&'static str, &'static str), &'static str>>> =
        Lazy::new(Default::default);
    let mut names = NAMES.lock().unwrap_or_else(|p| p.into_inner());
    names
        .entry((name, suffix))
        .or_insert_with(|| Box::leak(format!("{name}{suffix}").into_boxed_str()))
}

/// Java `facing` of a block growing out of a surface (amethyst buds) → Luanti wallmounted
/// param2, which names the surface it hangs on: 0 = y+, 1 = y-, 2 = x+, 3 = x-, 4 = z+,
/// 5 = z-. The surface is opposite the facing, and MC's -Z (north) is Luanti's +Z.
pub(crate) fn facing_to_wallmounted(facing: &str) -> u8 {
    match facing {
        "down" => 0,
        "up" => 1,
        "west" => 2,
        "east" => 3,
        "south" => 4,
        "north" => 5,
        _ => 1,
    }
}

/// A flat pane or bar turned along the run its Java connections name: facedir 0 along x,
/// 1 along z.
fn conv_flat(props: Option<&Value>, name: &'static str) -> LuantiNode {
    let joined = |side: &str| prop_eq(props, side, "true");
    let along_z = (joined("north") || joined("south")) && !(joined("east") || joined("west"));
    LuantiNode {
        name,
        param2: u8::from(along_z),
    }
}

/// A multiface block on the first face it covers → wallmounted param2 (see above; here the
/// property already names the surface).
fn multiface_to_wallmounted(props: Option<&Value>) -> u8 {
    for (face, param2) in [
        ("down", 1),
        ("up", 0),
        ("east", 2),
        ("west", 3),
        ("north", 4),
        ("south", 5),
    ] {
        if prop_eq(props, face, "true") {
            return param2;
        }
    }
    1
}

/// Mineclonia registers one glow lichen node per face set, named by the covered faces in
/// n, w, s, e, u, d order (`mcl_core:glow_lichen_nu`). Indexed by those six bits.
static GLOW_LICHEN_NODES: Lazy<Vec<String>> = Lazy::new(|| {
    (0..64u8)
        .map(|bits| {
            let mut name = String::from("mcl_core:glow_lichen_");
            for (i, letter) in ['n', 'w', 's', 'e', 'u', 'd'].into_iter().enumerate() {
                if bits & (1 << i) != 0 {
                    name.push(letter);
                }
            }
            name
        })
        .collect()
});

fn conv_glow_lichen(props: Option<&Value>) -> LuantiNode {
    let mut bits = 0usize;
    for (i, face) in ["north", "west", "south", "east", "up", "down"]
        .into_iter()
        .enumerate()
    {
        if prop_eq(props, face, "true") {
            bits |= 1 << i;
        }
    }
    // No face set has no node; lie on the floor.
    if bits == 0 {
        bits = 1 << 5;
    }
    LuantiNode {
        name: GLOW_LICHEN_NODES[bits].as_str(),
        param2: 0,
    }
}

/// Pointed dripstone: Mineclonia's `top` nodes hang from the ceiling, `bottom` ones stand on
/// the floor, and its stage names are Java's `thickness` values.
fn conv_pointed_dripstone(props: Option<&Value>) -> LuantiNode {
    let hanging = prop_eq(props, "vertical_direction", "down");
    let name = match (hanging, prop_str(props, "thickness").unwrap_or("tip")) {
        (true, "tip_merge") => "mcl_dripstone:dripstone_top_tip_merge",
        (true, "frustum") => "mcl_dripstone:dripstone_top_frustum",
        (true, "middle") => "mcl_dripstone:dripstone_top_middle",
        (true, "base") => "mcl_dripstone:dripstone_top_base",
        (true, _) => "mcl_dripstone:dripstone_top_tip",
        (false, "tip_merge") => "mcl_dripstone:dripstone_bottom_tip_merge",
        (false, "frustum") => "mcl_dripstone:dripstone_bottom_frustum",
        (false, "middle") => "mcl_dripstone:dripstone_bottom_middle",
        (false, "base") => "mcl_dripstone:dripstone_bottom_base",
        (false, _) => "mcl_dripstone:dripstone_bottom_tip",
    };
    LuantiNode { name, param2: 0 }
}

/// Mineclonia chains are facedir nodes: 0 stands upright, 4 lies along z and 12 along x.
fn conv_chain(block: Block, props: Option<&Value>) -> LuantiNode {
    let defaults = block.properties();
    let param2 = match prop_str(props.or(defaults.as_ref()), "axis") {
        Some("x") => 12,
        Some("z") => 4,
        _ => 0,
    };
    LuantiNode {
        name: "mcl_lanterns:chain",
        param2,
    }
}

/// Maps an Arnis Block to a Luanti node for the given game pack.
///
/// Directional blocks (stairs, trapdoors, etc.) use the optional `props`
/// (Minecraft NBT block properties) to compute the correct `param2` value.
pub fn to_luanti_node(block: Block, game: LuantiGame, props: Option<&Value>) -> LuantiNode {
    match game {
        LuantiGame::Mineclonia => to_mineclonia_node(block, props),
        LuantiGame::MinetestGame => crate::minetest_game_map::to_node(block, props),
    }
}

fn to_mineclonia_node(block: Block, props: Option<&Value>) -> LuantiNode {
    let name = match block.id() {
        0 => "mcl_trees:tree_mangrove",
        1 => "air",
        2 => "mcl_core:andesite",
        3 => "mcl_trees:leaves_birch",
        4 => "mcl_trees:tree_birch",
        5 => "mcl_colorblocks:concrete_black",
        6 => "mcl_blackstone:blackstone",
        7 => "mcl_flowers:blue_orchid",
        8 => "mcl_colorblocks:hardened_clay_blue",
        9 => "mcl_core:brick_block",
        10 => "mcl_cauldrons:cauldron",
        11 => "mcl_core:stonebrickcarved",
        12 => "mcl_walls:cobble",
        13 => "mcl_core:cobble",
        14 => "mcl_blackstone:blackstone_brick_polished",
        15 => "mcl_core:stonebrickcracked",
        16 => "mcl_colorblocks:concrete_cyan",
        17 => return conv_stair(props, "mcl_stairs:stair_cobble"), // COBBLESTONE_STAIRS
        18 => "mcl_wool:grey",
        19 => "mcl_trees:wood_dark_oak",
        20 => "mcl_deepslate:deepslate_bricks",
        21 => "mcl_core:diorite",
        22 => "mcl_core:dirt",
        23 => "mcl_end:end_bricks",
        24 => "mcl_farming:soil_wet",
        25 => "mcl_core:glass",
        26 => "mcl_nether:glowstone",
        27 => "mcl_core:granite",
        28 => "mcl_core:dirt_with_grass",
        29 => "mcl_flowers:tallgrass",
        30 => "mcl_core:gravel",
        31 => "mcl_colorblocks:concrete_grey",
        32 => "mcl_colorblocks:hardened_clay_grey",
        33 => "mcl_colorblocks:hardened_clay_green",
        34 => "mcl_wool:green",
        35 => "mcl_farming:hay_block",
        36 => return conv_flat(props, "mcl_panes:bar_flat"),
        37 => "mcl_core:ironblock",
        38 => "mcl_amethyst:calcite",
        39 => "mcl_colorblocks:concrete_yellow",
        40 => "mcl_core:snow", // SNOW_LAYER
        41 => "mcl_colorblocks:hardened_clay_light_blue",
        42 => "mcl_colorblocks:concrete_silver",
        43 => "mcl_lush_caves:moss",
        44 => "mcl_core:mossycobble",
        45 => "mcl_mud:mud_bricks",
        46 => "mcl_nether:nether_brick",
        // No invisible light node in the Mineclonia family. Building interiors
        // use flush ceiling lamps for Luanti instead, so this is never placed.
        47 => "air",
        48 => "mcl_fences:oak_fence",
        49 => "mcl_trees:leaves_oak",
        50 => "mcl_trees:tree_oak",
        51 => "mcl_trees:wood_oak",
        52 => "mcl_stairs:slab_oak",
        53 => "mcl_colorblocks:hardened_clay_orange",
        54 => "mcl_core:podzol",
        55 => "mcl_core:andesite_smooth",
        56 => return conv_stair(props, "mcl_stairs:stair_stonebrickmossy"), // MOSSY_STONE_BRICK_STAIRS
        57 => "mcl_nether:quartz_block",
        58 => "mcl_blackstone:blackstone_polished",
        59 => "mcl_deepslate:deepslate_polished",
        60 => "mcl_core:diorite_smooth",
        61 => "mcl_core:granite_smooth",
        62 => return conv_stair(props, "mcl_stairs:stair_mossycobble"), // MOSSY_COBBLESTONE_STAIRS
        63 => return conv_stair(props, "mcl_stairs:stair_deepslate_bricks"), // DEEPSLATE_BRICK_STAIRS
        64 => return conv_stair(props, "mcl_stairs:stair_deepslate_polished"), // POLISHED_DEEPSLATE_STAIRS
        65 => "mcl_nether:quartz_block",
        66 => "mcl_core:water_source", // KELP
        67 => "mcl_flowers:poppy",
        68 => "mcl_nether:red_nether_brick",
        69 => "mcl_colorblocks:hardened_clay_red",
        70 => "mcl_core:water_source", // TALL_SEAGRASS_BOTTOM
        71 => "mcl_core:sand",
        72 => "mcl_core:sandstone",
        73 => "mcl_bamboo:scaffolding",
        74 => "mcl_nether:quartz_smooth",
        75 => return conv_stair(props, "mcl_stairs:stair_spruce"), // SPRUCE_STAIRS
        76 => "mcl_core:sandstonesmooth2",
        77 => "mcl_stairs:slab_stone_double",
        78 => "mcl_trees:wood_birch",
        79 => "mcl_trees:tree_spruce",
        80 => "mcl_trees:wood_spruce",
        81 => "mcl_stairs:slab_stone",
        82 => "mcl_stairs:slab_stonebrick",
        83 => "mcl_core:stonebrick",
        84 => "mcl_core:stone",
        85 => "mcl_colorblocks:hardened_clay",
        86 => return conv_stair(props, "mcl_stairs:stair_dark_oak"), // DARK_OAK_STAIRS
        87 => "mcl_core:water_source",
        88 => "mcl_colorblocks:concrete_white",
        89 => "mcl_flowers:azure_bluet",
        90 => "mcl_core:glass_white",
        91 => "mcl_colorblocks:hardened_clay_white",
        92 => "mcl_wool:white",
        93 => "mcl_core:water_source", // TALL_SEAGRASS_TOP
        94 => "mcl_flowers:dandelion",
        95 => "mcl_core:water_source", // SEA_PICKLE
        96 => "mcl_nether:soul_sand",  // SOUL_SAND
        97 => return conv_stair(props, "mcl_stairs:stair_deepslate_cobbled"), // COBBLED_DEEPSLATE_STAIRS
        98 => "mcl_walls:sandstone",
        99 => "mcl_stairs:slab_sandstonesmooth",
        100 => "mcl_colorblocks:concrete_red",
        101 => {
            return conv_trapdoor(
                props,
                "mcl_doors:iron_trapdoor",
                "mcl_doors:iron_trapdoor_open",
            )
        } // IRON_TRAPDOOR
        102 => return conv_stair(props, "mcl_stairs:stair_copper_oxidized_cut"), // WAXED_OXIDIZED_CUT_COPPER_STAIRS
        103 => "mcl_copper:block_oxidized", // WAXED_OXIDIZED_COPPER (waxed variant approximated as oxidized)
        104 => "mcl_colorblocks:hardened_clay_yellow",
        105 => "mcl_farming:carrot_7",
        106 | 107 => return conv_door(props, block.id(), "dark_oak"),
        108 => "mcl_farming:potato_4",
        109 => "mcl_farming:wheat_7",
        110 => "mcl_core:bedrock",
        111 => "mcl_core:snowblock",
        112 => "mcl_trees:wood_cherry_blossom",
        113 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_jungle",
                "mcl_doors:trapdoor_jungle_open",
            )
        } // JUNGLE_TRAPDOOR
        114 => "mcl_walls:andesite",
        115 => "mcl_walls:stonebrick",
        116..=125 => "mcl_minecarts:rail",
        126 => "mcl_core:coarse_dirt",
        127 => "mcl_core:stone_with_iron",
        128 => "mcl_core:stone_with_coal",
        129 => "mcl_core:stone_with_gold",
        130 => "mcl_copper:stone_with_copper",
        131 => "mcl_core:clay",
        132 => "mcl_core:grass_path",
        133 => return conv_stair(props, "mcl_stairs:stair_copper_exposed_cut"), // WAXED_EXPOSED_CUT_COPPER_STAIRS
        134 => "mcl_core:packed_ice",
        135 => "mcl_mud:mud",
        136 => "mcl_core:deadbush",
        137 => "mcl_flowers:double_grass",
        138 => "mcl_flowers:double_grass_top",
        139 => "mcl_crafting_table:crafting_table",
        140 => "mcl_furnaces:furnace",
        141 => "mcl_wool:white_carpet",
        142 => "mcl_books:bookshelf",
        143 => "mcl_stairs:slab_quartz_smooth",
        144 => return conv_stair(props, "mcl_stairs:stair_oak"),
        145 => "mcl_colorblocks:concrete_orange",
        146 => "mcl_colorblocks:concrete_purple",
        147 => "mcl_fences:birch_fence_gate",
        148 => "mcl_fences:dark_oak_fence_gate",
        149 => "mcl_colorblocks:concrete_light_blue",
        150 => "mcl_core:stonebrickmossy", // MOSSY_STONE_BRICKS
        151 => "mcl_deepslate:deepslate",  // DEEPSLATE
        152 => "mcl_deepslate:tuff",       // TUFF
        153 => "mcl_deepslate:deepslate_cobbled", // COBBLED_DEEPSLATE
        154 => "mcl_lanterns:lantern_floor",
        155 => "mcl_chests:chest",
        156 => "mcl_buttons:button_stone_off",
        157 => "mcl_anvils:anvil",
        158 => "mcl_wool:silver",
        159 => "mcl_deepslate:deepslatepolishedwall",
        160 => "mcl_brewing:stand_000",
        161 | 162 | 165..=168 | 294 | 295 => return conv_bed(block, props, "red"),
        163 => "mcl_core:glass_black",
        164 => "mcl_stairs:slab_andesite_smooth",
        169 => "mcl_core:glass_grey",
        170 => "mcl_core:glass_silver",
        171 => "mcl_core:glass_brown",
        172 => "mcl_colorblocks:concrete_powder_silver",
        173 => "mcl_colorblocks:concrete_magenta",
        174 => "mcl_colorblocks:concrete_brown",
        175 => "mcl_colorblocks:hardened_clay_black",
        176 => "mcl_colorblocks:hardened_clay_brown",
        177 => return conv_stair(props, "mcl_stairs:stair_stonebrick"),
        178 => return conv_stair(props, "mcl_stairs:stair_mud_brick"),
        179 => return conv_stair(props, "mcl_stairs:stair_blackstone_brick_polished"),
        180 => return conv_stair(props, "mcl_stairs:stair_brick_block"),
        181 => return conv_stair(props, "mcl_stairs:stair_granite_smooth"),
        182 => "mcl_mushrooms:brown_mushroom_block_stem_full",
        183 => return conv_stair(props, "mcl_stairs:stair_diorite_smooth"),
        184 => return conv_stair(props, "mcl_stairs:stair_sandstone"),
        185 => return conv_stair(props, "mcl_stairs:stair_quartzblock"),
        186 => return conv_stair(props, "mcl_stairs:stair_andesite_smooth"),
        187 => return conv_stair(props, "mcl_stairs:stair_nether_brick"),
        188 => "mcl_barrels:barrel_closed",
        189 => "mcl_flowers:fern",
        190 => "mcl_colorblocks:concrete_lime",
        191 => "mcl_colorblocks:concrete_blue",
        192 => return conv_flat(props, "mcl_panes:pane_grey_flat"),
        193 => "mcl_stairs:slab_granite_smooth",
        194 => "mcl_fences:spruce_fence_gate",
        195 => "mcl_copper:block", // WAXED_COPPER_BLOCK
        196 => return conv_flat(props, "mcl_panes:pane_natural_flat"),
        197 => "mcl_flowers:double_fern",
        198 => "mcl_flowers:double_fern_top",
        199 => "mcl_copper:block_exposed", // WAXED_EXPOSED_COPPER
        200 => return conv_stair(props, "mcl_stairs:stair_stone_rough"), // STONE_STAIRS
        201 => "mcl_lightning_rods:rod",
        202 => "mcl_flowerpots:flower_pot",
        203 => "mcl_ocean:sea_lantern",
        204 => "mcl_stairs:slab_diorite_smooth",
        205 => "mcl_farming:beetroot", // BEETROOTS
        206 => "mcl_farming:wheat_7",  // WHEAT_YOUNG, exported ripe
        207 => "mcl_colorblocks:concrete_green",
        208 => "mcl_walls:brick",
        209 => "mcl_farming:carrot_7", // CARROTS_YOUNG, exported ripe
        210 | 362 => return conv_chain(block, props),
        211 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_warped",
                "mcl_doors:trapdoor_warped_open",
            )
        } // WARPED_TRAPDOOR
        212 => "mcl_farming:potato_4", // POTATOES_YOUNG, exported ripe
        213 => "mcl_farming:beetroot", // BEETROOTS_YOUNG, exported ripe
        214 => "mcl_stairs:slab_stone",
        215 => "mcl_stairs:slab_deepslate_cobbled",
        216 => "mcl_colorblocks:hardened_clay_silver",
        217 => "mcl_stairs:slab_oak",
        218 => "mcl_redstone_lamp:lamp_on", // REDSTONE_LAMP (only placed lit)
        219 => "mcl_trees:tree_dark_oak",
        220 => "mcl_trees:leaves_dark_oak",
        221 => "mcl_trees:tree_jungle",
        222 => "mcl_trees:leaves_jungle",
        223 => "mcl_trees:tree_acacia",
        224 => "mcl_trees:leaves_acacia",
        225 => "mcl_trees:leaves_spruce",
        226 => "mcl_core:glass_cyan",
        227 => "mcl_core:glass_blue",
        228 => "mcl_core:glass_light_blue",
        229 => "mcl_daylight_detector:daylight_detector",
        230 => "mcl_trees:tree_cherry_blossom", // CHERRY_LOG (Mineclonia may not have cherry yet)
        231 => "mcl_trees:leaves_cherry_blossom", // CHERRY_LEAVES (fallback if cherry missing)
        232 => return conv_stair(props, "mcl_stairs:stair_granite"), // GRANITE_STAIRS
        233 => "mcl_trees:leaves_mangrove",
        234 => "mcl_trees:leaves_azalea",
        235 => "mcl_flowers:poppy",
        236 | 299 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_oak",
                "mcl_doors:trapdoor_oak_open",
            )
        }
        237 => "mcl_core:reeds",        // SUGAR_CANE
        238 => "mcl_core:water_source", // SEAGRASS
        239 => "mcl_core:water_source", // KELP_PLANT
        240 => "mcl_stairs:slab_quartzblock",
        241 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_dark_oak",
                "mcl_doors:trapdoor_dark_oak_open",
            )
        }
        242 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_spruce",
                "mcl_doors:trapdoor_spruce_open",
            )
        }
        243 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_birch",
                "mcl_doors:trapdoor_birch_open",
            )
        }
        244 => "mcl_stairs:slab_mud_brick",
        245 => "mcl_stairs:slab_brick_block",
        246 => "mcl_flowers:tulip_red",
        247 => "mcl_flowers:dandelion",
        248 => "mcl_flowers:blue_orchid",
        249 => "mcl_core:stone_with_diamond",
        250 => "mcl_core:stone_with_redstone",
        251 => "mcl_core:stone_with_lapis",
        252 => "mcl_colorblocks:concrete_powder_grey", // GRAY_CONCRETE_POWDER
        253 => "mcl_colorblocks:hardened_clay_cyan",   // CYAN_TERRACOTTA
        254 => "mcl_wool:black",                       // BLACK_WOOL
        255 => "mcl_banners:hanging_banner",           // LIGHT_GRAY_WALL_BANNER
        256 => "mcl_lever:lever_off",                  // LEVER
        257 => "mcl_grindstone:grindstone",
        258 => "mcl_minecarts:rail",
        259 => "mcl_wool:red",
        260 => {
            return LuantiNode {
                name: "mcl_core:ladder",
                param2: facing_to_wallmounted(prop_str(props, "facing").unwrap_or("north")),
            }
        }
        261 => "mcl_wool:yellow",
        265 => "mcl_stairs:slab_cobble",
        266 => "mcl_fences:nether_brick_fence",
        267 => "mcl_fences:birch_fence",
        268 => "mcl_trees:wood_oak",
        269 => return conv_stair(props, "mcl_stairs:stair_quartz_smooth"), // SMOOTH_QUARTZ_STAIRS
        270 => return conv_stair(props, "mcl_stairs:stair_blackstone"),    // BLACKSTONE_STAIRS
        271 => "mcl_blackstone:wall",
        272 => "mcl_walls:diorite",
        273 | 553 => "mcl_stairs:slab_deepslate_polished",
        274 => "mcl_signs:wall_sign_oak",
        275 => "mcl_banners:hanging_banner", // BLUE_WALL_BANNER
        276 => "mcl_fences:jungle_fence",
        277 => "mcl_banners:hanging_banner", // BLACK_WALL_BANNER
        278 => "mcl_banners:hanging_banner", // RED_WALL_BANNER
        279 => return conv_door(props, block.id(), "birch"),
        280 => "mcl_pressureplates:pressure_plate_birch_off",
        281 => "mcl_pressureplates:pressure_plate_stone_off",
        282 => "mcl_blast_furnace:blast_furnace",
        283 => "mcl_dispensers:dispenser",
        284 => "mcl_hoppers:hopper",
        285 => "mcl_banners:hanging_banner", // GREEN_WALL_BANNER
        286 => "mcl_cauldrons:cauldron_3",   // WATER_CAULDRON (filled)
        287 => "mcl_compass:lodestone",
        288 => "mcl_redstone_torch:redstone_torch_on",
        289 => "mcl_wool:red_carpet",
        290 => "mcl_blackstone:blackstone_chiseled_polished",
        291 => "mcl_walls:stonebrickmossy",
        292 => return conv_stair(props, "mcl_stairs:stair_bamboo"), // BAMBOO_STAIRS
        293 => return conv_door(props, block.id(), "oak"),
        296 => "mcl_walls:endbricks",
        297 => "mcl_stairs:slab_bamboo",
        298 => "mcl_deepslate:deepslate_chiseled",
        300 => "mcl_buttons:button_birch_off",
        301 => "mcl_core:cobweb",
        302 => "mcl_stairs:slab_dark_oak",
        303 => "mcl_stairs:slab_jungle",
        304 => return conv_stair(props, "mcl_stairs:stair_jungle"), // JUNGLE_STAIRS
        305 | 316 | 320 | 326 => "mcl_books:bookshelf",
        306 => "mcl_buttons:button_oak_off",
        307 => "mcl_minecarts:golden_rail",
        308 => "mcl_fences:spruce_fence",
        309 => "mcl_stairs:slab_spruce",
        310 => "mcl_stairs:slab_andesite",
        311 => "mcl_copper:block_exposed_cut", // WAXED_EXPOSED_CUT_COPPER
        312 => return conv_stair(props, "mcl_stairs:stair_red_nether_brick"), // RED_NETHER_BRICK_STAIRS
        313 => "mcl_fences:dark_oak_fence",
        314 => "mcl_pressureplates:pressure_plate_dark_oak_off",
        317 => "mcl_banners:hanging_banner",
        318 => "mcl_nether:magma", // MAGMA_BLOCK
        319 => "mcl_nether:nether_wart_block",
        321 => "mcl_blackstone:basalt_polished",
        322 => "mcl_buttons:button_polished_blackstone_off",
        323 => "mcl_pressureplates:pressure_plate_polished_blackstone_off",
        324 => "mcl_stairs:slab_red_nether_brick",
        325 => "mcl_buttons:button_spruce_off",
        327 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_acacia",
                "mcl_doors:trapdoor_acacia_open",
            )
        } // ACACIA_TRAPDOOR
        328 => "mcl_composters:composter",
        329 => "mcl_wool:cyan_carpet",
        330 => "mcl_buttons:button_dark_oak_off",
        331 => "mcl_stairs:slab_end_bricks",
        332 => "mcl_anvils:anvil_damage_2",
        333 => "mcl_wool:green_carpet",
        334 => "mcl_wool:light_blue_carpet",
        335 => "mcl_walls:netherbrick",
        336 => "mcl_smoker:smoker",
        337 => "mcl_core:redsandstonesmooth2",
        338 => "mcl_stairs:slab_redsandstonesmooth2",
        339 => return conv_flat(props, "mcl_panes:pane_blue_flat"),
        340 => "mcl_wool:cyan",
        341 => "mcl_wool:silver_carpet",
        342 => "mcl_stairs:slab_mossycobble",
        343 => "mcl_stairs:slab_stonebrickmossy",
        344 => "mcl_ocean:prismarine",
        345 => "mcl_end:end_rod",
        // Mineclonia has no tripwire hook; a button is as small and hangs on the same wall.
        346 => {
            return LuantiNode {
                name: "mcl_buttons:button_stone_off",
                param2: facing_to_wallmounted(prop_str(props, "facing").unwrap_or("north")),
            }
        }
        347 => "mcl_signs:wall_sign_spruce",
        348 => "mcl_colorblocks:concrete_powder_brown", // BROWN_CONCRETE_POWDER
        349 => return conv_stair(props, "mcl_stairs:stair_diorite"), // DIORITE_STAIRS
        350 => "mcl_deepslate:deepslate_tiles",
        351 => "mcl_stairs:slab_deepslate_tiles",
        352 => "mcl_deepslate:deepslatetileswall",
        353 => "mcl_stairs:slab_blackstone_polished",
        354 => "mcl_copper:block_exposed_chiseled", // WAXED_EXPOSED_CHISELED_COPPER
        355 => "mcl_lanterns:soul_lantern_floor",
        356 => "mcl_nether:quartz_chiseled",
        357 => "mcl_nether:quartz_pillar",
        358 => "mcl_redstone_torch:redstone_torch_on_wall",
        359 => "mcl_core:goldblock",
        360 => "mcl_wool:orange",
        361 => "mcl_wool:blue",
        363 => "mcl_banners:hanging_banner", // WHITE_WALL_BANNER
        364 | 365 => return conv_door(props, block.id(), "spruce"),
        366 => return conv_door(props, block.id(), "oak"),
        // Aeroplane livery + jetbridge blocks.
        368 => "mcl_end:purpur_block",
        369 => "mcl_stairs:slab_purpur_block",
        370 => return conv_stair(props, "mcl_stairs:stair_purpur_block"),
        // register_wood(name) gives mcl_trees:wood_<name> and mcl_stairs:{slab,stair}_<name>.
        371 => "mcl_trees:wood_crimson",
        372 => "mcl_stairs:slab_crimson",
        373 => return conv_stair(props, "mcl_stairs:stair_crimson"),
        374 => return conv_stair(props, "mcl_stairs:stair_andesite"), // ANDESITE_STAIRS
        375 => "mcl_stairs:slab_cherry_blossom",
        376 => return conv_stair(props, "mcl_stairs:stair_cherry_blossom"),
        377 => "mcl_ocean:prismarine_dark",
        378 => "mcl_stairs:slab_prismarine_dark",
        379 => return conv_stair(props, "mcl_stairs:stair_prismarine_dark"),
        380 => "mcl_stairs:slab_copper_exposed_cut",
        381 => {
            return conv_trapdoor(
                props,
                "mcl_doors:trapdoor_pale_oak",
                "mcl_doors:trapdoor_pale_oak_open",
            )
        }
        382 => "mcl_core:coalblock",
        383 => "mcl_stairs:slab_blackstone",
        384 => return conv_door(props, block.id(), "iron"),
        // Cave worldgen (--caves).
        385 => "mcl_core:lava_source",
        386 => "mcl_core:obsidian",
        387 => "mcl_core:ice",
        388 => "mcl_core:blue_ice",
        389 => "mcl_powder_snow:powder_snow",
        390 => return conv_stair(props, "mcl_stairs:stair_copper_cut"), // WAXED_CUT_COPPER_STAIRS
        391 => "mcl_amethyst:amethyst_block",
        392 => "mcl_amethyst:budding_amethyst_block",
        393..=396 => {
            let name = match block.id() {
                393 => "mcl_amethyst:amethyst_cluster",
                394 => "mcl_amethyst:small_amethyst_bud",
                395 => "mcl_amethyst:medium_amethyst_bud",
                _ => "mcl_amethyst:large_amethyst_bud",
            };
            let facing = prop_str(props, "facing").unwrap_or("up");
            return LuantiNode {
                name,
                param2: facing_to_wallmounted(facing),
            };
        }
        397 => "mcl_blackstone:basalt",
        398 => "mcl_blackstone:basalt_smooth",
        399 => "mcl_dripstone:dripstone_block",
        400 => return conv_pointed_dripstone(props),
        401 => "mcl_sculk:sculk",
        402 => {
            return LuantiNode {
                name: "mcl_sculk:vein",
                param2: multiface_to_wallmounted(props),
            }
        }
        403 => "mcl_sculk:catalyst",
        404 => "mcl_sculk:sensor",
        405 => "mcl_sculk:shrieker",
        406 => return conv_glow_lichen(props),
        407 => "mcl_lush_caves:moss_carpet",
        // Cave vines and their plant segments share one node, lit when they carry berries.
        408 | 409 => {
            if prop_eq(props, "berries", "true") {
                "mcl_lush_caves:cave_vines_lit"
            } else {
                "mcl_lush_caves:cave_vines"
            }
        }
        410 => "mcl_lush_caves:spore_blossom",
        411 => "mcl_lush_caves:azalea",
        412 => "mcl_lush_caves:azalea_flowering",
        413 => "mcl_lush_caves:dripleaf_big",
        414 => "mcl_lush_caves:dripleaf_big_stem",
        415 => "mcl_lush_caves:dripleaf_small_stem",
        416 => "mcl_lush_caves:dripleaf_small",
        417 => "mcl_core:mycelium",
        418 => "mcl_mushrooms:mushroom_red",
        419 => "mcl_mushrooms:mushroom_brown",
        420 => "mcl_mushrooms:red_mushroom_block_cap_111111",
        421 => "mcl_mushrooms:brown_mushroom_block_cap_111111",
        422 => return conv_stair(props, "mcl_stairs:stair_end_bricks"),
        423 => "mcl_crimson:shroomlight",
        424 => "mcl_ocean:tube_coral_block",
        425 => "mcl_ocean:brain_coral_block",
        426 => "mcl_ocean:bubble_coral_block",
        427 => "mcl_ocean:fire_coral_block",
        428 => "mcl_ocean:horn_coral_block",
        429 => "mcl_ocean:dead_tube_coral_block",
        430 => "mcl_ocean:dead_brain_coral_block",
        431 => "mcl_ocean:dead_bubble_coral_block",
        432 => "mcl_ocean:dead_fire_coral_block",
        433 => "mcl_ocean:dead_horn_coral_block",
        // Mineclonia corals and fans are rooted: a coral block with the plant drawn above it.
        434 => "mcl_ocean:tube_coral",
        435 => "mcl_ocean:brain_coral",
        436 => "mcl_ocean:bubble_coral",
        437 => "mcl_ocean:fire_coral",
        438 => "mcl_ocean:horn_coral",
        439 => "mcl_ocean:tube_coral_fan",
        440 => "mcl_ocean:brain_coral_fan",
        441 => "mcl_ocean:bubble_coral_fan",
        442 => "mcl_ocean:fire_coral_fan",
        443 => "mcl_ocean:horn_coral_fan",
        444 => "mcl_deepslate:deepslate_with_coal",
        445 => "mcl_deepslate:deepslate_with_iron",
        446 => "mcl_deepslate:deepslate_with_copper",
        447 => "mcl_deepslate:deepslate_with_gold",
        448 => "mcl_deepslate:deepslate_with_redstone",
        449 => "mcl_deepslate:deepslate_with_lapis",
        450 => "mcl_deepslate:deepslate_with_diamond",
        451 => "mcl_flowers:cornflower",
        452 => "mcl_flowers:oxeye_daisy",
        453 => "mcl_flowers:allium",
        454 => "mcl_flowers:lily_of_the_valley",
        455 => "mcl_flowers:tulip_red",
        456 => "mcl_flowers:tulip_orange",
        457 => "mcl_flowers:tulip_white",
        458 => "mcl_flowers:tulip_pink",
        459 => "mcl_flowers:sunflower",
        460 => "mcl_flowers:sunflower_top",
        461 => "mcl_flowers:lilac",
        462 => "mcl_flowers:lilac_top",
        463 => "mcl_flowers:rose_bush",
        464 => "mcl_flowers:rose_bush_top",
        465 => "mcl_flowers:peony",
        466 => "mcl_flowers:peony_top",
        467 => "mcl_farming:sweet_berry_bush_3",
        468 => "mcl_farming:pumpkin",
        469 => "mcl_flowers:waterlily",
        470 => "mcl_core:cactus",
        471 => "mcl_core:dirt_with_grass_snow",
        472 => "mcl_core:podzol",
        473 => "mcl_core:glass",
        474 => "mcl_core:snow_2",
        475 => "mcl_core:snow_3",
        476 => "mcl_core:snow_4",
        477 => "mcl_core:snow_5",
        478 => "mcl_core:snow_6",
        479 => "mcl_core:snow_7",
        480 => "mcl_trees:leaves_azalea",
        481 => return conv_bed(block, props, "white"),
        482 => "mcl_lectern:lectern",
        483 => "mcl_cake:cake",
        484 => "mcl_farming:melon",
        485 => "mcl_loom:loom",
        486 => "mcl_smithing_table:table",
        487 => "mcl_nether:netheriteblock",
        488 => "mcl_trees:wood_mangrove",
        489 => return conv_stair(props, "mcl_stairs:stair_mangrove"),
        490 => "mcl_stairs:slab_mangrove",
        491 => return conv_stair(props, "mcl_stairs:stair_deepslate_tiles"),
        492 => "mcl_stairs:slab_nether_brick",
        493 => "mcl_stairs:slab_copper_oxidized_cut",
        494 => {
            return LuantiNode {
                name: "mcl_fences:oak_fence_gate",
                param2: facing_to_facedir(prop_str(props, "facing").unwrap_or("north")),
            }
        }
        495 => "mcl_sponges:sponge",
        496 => "mcl_noteblock:noteblock",
        497 => "mcl_colorblocks:hardened_clay_pink",
        498 => "mcl_colorblocks:hardened_clay_lime",
        // Wallmounted toward the wall; MC north (-z) is Luanti +z.
        499..=502 => {
            return LuantiNode {
                name: "mcl_core:vine",
                param2: [4, 2, 5, 3][usize::from(block.id() - 499)],
            }
        }
        503 => "mcl_nether:netherrack",
        // On netherrack the game's own fire never goes out either.
        504 => "mcl_fire:eternal_fire",
        505 => "mcl_deepslate:deepslate_bricks_cracked",
        506 => "mcl_deepslate:deepslate_tiles_cracked",
        507 => "mcl_blackstone:blackstone_brick_polished_cracked",
        508 => "mcl_nether:cracked_nether_brick",
        509 => "mcl_walls:mossycobble",
        510 => return conv_chain(block, props),
        511 => "mcl_colorblocks:concrete_pink",
        512 => "mcl_core:glass_orange",
        513 => "mcl_core:glass_yellow",
        514 => "mcl_core:glass_red",
        515 => "mcl_core:glass_lime",
        516 => "mcl_core:sandstonecarved",
        517 => "mcl_core:sandstonesmooth",
        518 => "mcl_raw_ores:raw_gold_block",
        519 => "mcl_core:lapisblock",
        520 => "mcl_core:redsand",
        521 => "mcl_core:redsandstone",
        522 => "mcl_stairs:slab_warped",
        523 => return conv_stair(props, "mcl_stairs:stair_warped"), // WARPED_STAIRS
        524 => "mcl_redstone_torch:redstoneblock",
        525 => "mcl_trees:stripped_warped",
        526 => "mcl_trees:bark_stripped_warped",
        // Only Java worlds hold a hydrant's invisible cell; Luanti has no barrier node.
        527 => "air",
        528 => "mcl_wool:lime",
        529 => "mcl_colorblocks:concrete_powder_lime",
        // Copper door and grate as the nearest node.
        530 => "mcl_fences:pale_oak_fence",
        531 => "mcl_stairs:slab_sandstonesmooth2",
        532 => return conv_door(props, block.id(), "iron"),
        533 => "mcl_copper:block_exposed_cut",
        534 => "mcl_stairs:slab_copper_weathered_cut",
        // No crimson door in mcl_doors: the dark oak one.
        535 => return conv_door(props, block.id(), "dark_oak"),
        536 => return conv_flat(props, "mcl_panes:pane_orange_flat"),
        537 => return conv_flat(props, "mcl_panes:pane_yellow_flat"),
        538 => return conv_flat(props, "mcl_panes:pane_red_flat"),
        539 => return conv_flat(props, "mcl_panes:pane_black_flat"),
        540 => return conv_flat(props, "mcl_panes:pane_green_flat"),
        // No candles in Mineclonia: the small lantern, and embers for a campfire.
        541 | 542 => "mcl_lanterns:lantern_floor",
        543 => "mcl_nether:magma",
        544 => "mcl_trees:wood_pale_oak",
        545 => "mcl_core:bone_block",
        546 => "mcl_trees:bark_stripped_birch",
        547 => "mcl_trees:bark_mangrove",
        548 => "mcl_walls:mudbrick",
        549 => {
            return LuantiNode {
                name: "mcl_colorblocks:glazed_terracotta_brown",
                param2: facing_to_facedir(prop_str(props, "facing").unwrap_or("north")),
            }
        }
        550 => "mcl_flowers:allium",
        551 => return conv_flat(props, "mcl_panes:pane_silver_flat"),
        552 => return conv_flat(props, "mcl_panes:pane_brown_flat"),
        _ => "mcl_core:stone",
    };
    LuantiNode {
        name: slab_half(block, props, name),
        param2: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_definitions::{
        CHAIN_X, CHAIN_Y, CHAIN_Z, OAK_FENCE_GATE, RED_BED_EAST_FOOT, RED_BED_EAST_HEAD, STONE,
        VINES, WHITE_BED,
    };
    use std::collections::HashMap;

    #[test]
    fn a_world_format_names_its_game() {
        let game = LuantiGame::from_world_format;
        assert_eq!(game("luanti_mineclonia"), Some(LuantiGame::Mineclonia));
        assert_eq!(game("luanti_minetest"), Some(LuantiGame::MinetestGame));
        assert_eq!(game("luanti"), Some(LuantiGame::Mineclonia));
        assert_eq!(game("java"), None);
    }

    /// Blocks Mineclonia has no node for, so they can only fall back. Keep this
    /// list short: every entry is a block that exports as plain stone.
    const NO_MINECLONIA_NODE: &[&str] = &[];

    /// The fallback arm is silent -- an unmapped block turns into stone in the
    /// exported world rather than failing. Walk the whole palette so that adding
    /// a block without a Mineclonia node fails here instead of in someone's map.
    #[test]
    fn ladders_hang_on_their_wall_and_bars_follow_their_run() {
        use crate::block_definitions::{IRON_BARS, LADDER};
        let props = |pairs: &[(&str, &str)]| {
            Value::Compound(
                pairs
                    .iter()
                    .map(|&(k, v)| (k.to_string(), Value::String(v.to_string())))
                    .collect(),
            )
        };
        // A ladder facing north hangs on the wall to its south, Luanti's -z.
        let ladder = to_mineclonia_node(LADDER, Some(&props(&[("facing", "north")])));
        assert_eq!((ladder.name, ladder.param2), ("mcl_core:ladder", 5));
        let east = to_mineclonia_node(LADDER, Some(&props(&[("facing", "east")])));
        assert_eq!(east.param2, 3);
        let bar =
            |pairs: &[(&str, &str)]| to_mineclonia_node(IRON_BARS, Some(&props(pairs))).param2;
        assert_eq!(bar(&[("east", "true"), ("west", "true")]), 0);
        assert_eq!(bar(&[("north", "true"), ("south", "true")]), 1);
        assert_eq!(bar(&[("north", "true"), ("east", "true")]), 0);
        assert_eq!(to_mineclonia_node(IRON_BARS, None).param2, 0);
    }

    #[test]
    fn open_iron_trapdoors_stay_open() {
        use crate::block_definitions::IRON_TRAPDOOR;
        let open = Value::Compound(HashMap::from([
            ("open".to_string(), Value::String("true".to_string())),
            ("facing".to_string(), Value::String("east".to_string())),
        ]));
        assert_eq!(
            to_mineclonia_node(IRON_TRAPDOOR, Some(&open)).name,
            "mcl_doors:iron_trapdoor_open"
        );
        assert_eq!(
            to_mineclonia_node(IRON_TRAPDOOR, None).name,
            "mcl_doors:iron_trapdoor"
        );
    }

    #[test]
    fn slabs_export_their_half() {
        use crate::block_definitions::{
            POLISHED_GRANITE_SLAB, QUARTZ_SLAB_TOP, SMOOTH_STONE_SLAB, STONE_BRICK_SLAB,
        };
        let typed = |t: &str| {
            Value::Compound(HashMap::from([(
                "type".to_string(),
                Value::String(t.to_string()),
            )]))
        };
        let name = |block, props: Option<&Value>| to_mineclonia_node(block, props).name;
        assert_eq!(
            name(POLISHED_GRANITE_SLAB, None),
            "mcl_stairs:slab_granite_smooth"
        );
        assert_eq!(
            name(POLISHED_GRANITE_SLAB, Some(&typed("top"))),
            "mcl_stairs:slab_granite_smooth_top"
        );
        assert_eq!(
            name(STONE_BRICK_SLAB, Some(&typed("double"))),
            "mcl_stairs:slab_stonebrick_double"
        );
        assert_eq!(
            name(STONE_BRICK_SLAB, Some(&typed("bottom"))),
            "mcl_stairs:slab_stonebrick"
        );
        assert_eq!(name(SMOOTH_STONE_SLAB, None), "mcl_stairs:slab_stone");
        assert_eq!(
            name(SMOOTH_STONE_SLAB, Some(&typed("top"))),
            "mcl_stairs:slab_stone_top"
        );
        // A slab id that is the top half by default stays on top.
        assert_eq!(
            name(QUARTZ_SLAB_TOP, None),
            "mcl_stairs:slab_quartzblock_top"
        );
        assert_eq!(
            name(QUARTZ_SLAB_TOP, Some(&typed("bottom"))),
            "mcl_stairs:slab_quartzblock"
        );
    }

    #[test]
    fn beds_export_head_and_foot_facing_their_head() {
        let foot = to_mineclonia_node(RED_BED_EAST_FOOT, None);
        let head = to_mineclonia_node(RED_BED_EAST_HEAD, None);
        assert_eq!(foot.name, "mcl_beds:bed_red_bottom");
        assert_eq!(head.name, "mcl_beds:bed_red_top");
        assert_eq!((foot.param2, head.param2), (1, 1));
        let props = Value::Compound(HashMap::from([
            ("facing".to_string(), Value::String("south".to_string())),
            ("part".to_string(), Value::String("head".to_string())),
        ]));
        let white = to_mineclonia_node(WHITE_BED, Some(&props));
        assert_eq!((white.name, white.param2), ("mcl_beds:bed_white_top", 2));
    }

    #[test]
    fn chains_lie_along_their_axis() {
        let param2 = |b| to_mineclonia_node(b, None).param2;
        assert_eq!(
            (param2(CHAIN_X), param2(CHAIN_Z), param2(CHAIN_Y)),
            (12, 4, 0)
        );
    }

    #[test]
    fn vines_hang_on_their_wall() {
        // North, east, south, west, with the Z flip like the multiface blocks.
        assert_eq!(
            VINES.map(|v| to_mineclonia_node(v, None).param2),
            [4, 2, 5, 3]
        );
    }

    #[test]
    fn tripwire_hooks_become_buttons_on_their_wall() {
        use crate::block_definitions::TRIPWIRE_HOOK;
        let hook = |facing: &str| {
            let props = Value::Compound(HashMap::from([(
                "facing".to_string(),
                Value::String(facing.to_string()),
            )]));
            to_mineclonia_node(TRIPWIRE_HOOK, Some(&props))
        };
        assert_eq!(hook("east").name, "mcl_buttons:button_stone_off");
        assert_eq!((hook("east").param2, hook("south").param2), (3, 4));
    }

    #[test]
    fn fence_gates_keep_their_facing() {
        let props = Value::Compound(HashMap::from([(
            "facing".to_string(),
            Value::String("east".to_string()),
        )]));
        let gate = to_mineclonia_node(OAK_FENCE_GATE, Some(&props));
        assert_eq!((gate.name, gate.param2), ("mcl_fences:oak_fence_gate", 1));
        assert_eq!(to_mineclonia_node(OAK_FENCE_GATE, None).param2, 0);
    }

    #[test]
    fn every_block_maps_to_a_mineclonia_node() {
        let mut unmapped = Vec::new();
        for id in 0..crate::block_definitions::FIRST_DRAWN_ID {
            let block = Block::from_raw_id(id);
            let Some(name) = block.try_name() else {
                continue;
            };
            if block == STONE || NO_MINECLONIA_NODE.contains(&name) {
                continue;
            }
            if to_mineclonia_node(block, None).name == "mcl_core:stone" {
                unmapped.push(format!("{name} (id {id})"));
            }
        }
        assert!(
            unmapped.is_empty(),
            "these blocks fall through to the mcl_core:stone fallback and would \
             export as stone: {unmapped:?}. Add a Mineclonia node for each, or \
             list it in NO_MINECLONIA_NODE if Mineclonia genuinely has none.",
        );
    }
}
