//! Arnis blocks to Minetest Game nodes, by name. Only nodes the game itself registers, so a
//! world needs no other mod. Matches follow the color of the textures, then the material.

use crate::block_definitions::Block;
use crate::luanti_block_map::{
    facing_to_facedir, facing_to_wallmounted, prop_eq, prop_str, LuantiNode,
};
use fastnbt::Value;
use once_cell::sync::Lazy;

const AIR: LuantiNode = node("air");
const STONE: LuantiNode = node("default:stone");
const WATER: LuantiNode = node("default:water_source");
/// Post lamp, standing or hanging.
const LAMP: LuantiNode = node("default:mese_post_light");
/// Nothing greener comes in stairs, so this stands for verdigris in every shape but the full block.
const MOSSY: &str = "default:mossycobble";
const TEAL: &str = "wool:cyan";

const fn node(name: &'static str) -> LuantiNode {
    LuantiNode { name, param2: 0 }
}

const fn turned(name: &'static str, param2: u8) -> LuantiNode {
    LuantiNode { name, param2 }
}

/// What the stairs mod cuts a material into.
struct Cut {
    stair: &'static str,
    inner: &'static str,
    outer: &'static str,
    slab: &'static str,
}

macro_rules! cut {
    ($material:literal) => {
        &Cut {
            stair: concat!("stairs:stair_", $material),
            inner: concat!("stairs:stair_inner_", $material),
            outer: concat!("stairs:stair_outer_", $material),
            slab: concat!("stairs:slab_", $material),
        }
    };
}

/// A material's full block, its stairs and slabs, and its wall or fence.
struct Material {
    full: &'static str,
    cut: &'static Cut,
    wall: &'static str,
}

const GREY_WALL: &str = "walls:cobble";
const RED_WALL: &str = "walls:desertcobble";
const GREEN_WALL: &str = "walls:mossycobble";
/// The game has no pale wall.
const PALE_WALL: &str = "default:fence_aspen_wood";

/// A kind of wood in the shapes the game has it in.
struct Wood {
    material: Material,
    gate: [&'static str; 2],
}

macro_rules! wood {
    ($wood:literal) => {
        Wood {
            material: Material {
                full: concat!("default:", $wood),
                cut: cut!($wood),
                wall: concat!("default:fence_", $wood),
            },
            gate: [
                concat!("doors:gate_", $wood, "_closed"),
                concat!("doors:gate_", $wood, "_open"),
            ],
        }
    };
}

fn wood(stem: &str) -> Option<Wood> {
    Some(match stem {
        "oak" | "petrified_oak" | "spruce" | "jungle" => wood!("wood"),
        "dark_oak" => wood!("junglewood"),
        "birch" | "bamboo" | "bamboo_mosaic" => wood!("pine_wood"),
        "acacia" | "mangrove" | "crimson" => wood!("acacia_wood"),
        "cherry" | "pale_oak" | "warped" => wood!("aspen_wood"),
        _ => return None,
    })
}

/// The material behind a block's stem ("stone_brick", "oak", "polished_granite").
fn material(stem: &str) -> Option<Material> {
    let (full, cut, wall) = match stem {
        "stone" | "andesite" | "tuff" => ("default:stone", cut!("stone"), GREY_WALL),
        "polished_andesite" | "polished_tuff" | "chiseled_tuff" | "polished_basalt" => {
            ("default:stone_block", cut!("stone_block"), GREY_WALL)
        }
        "stone_brick"
        | "cracked_stone_brick"
        | "chiseled_stone_brick"
        | "tuff_brick"
        | "chiseled_tuff_brick"
        | "deepslate_brick"
        | "cracked_deepslate_brick" => ("default:stonebrick", cut!("stonebrick"), GREY_WALL),
        "cobblestone"
        | "deepslate"
        | "cobbled_deepslate"
        | "chiseled_deepslate"
        | "basalt"
        | "reinforced_deepslate" => ("default:cobble", cut!("cobble"), GREY_WALL),
        "polished_deepslate" => ("default:coalblock", cut!("cobble"), GREY_WALL),
        "mossy_cobblestone" | "mossy_stone_brick" => (MOSSY, cut!("mossycobble"), GREEN_WALL),
        "deepslate_tile"
        | "cracked_deepslate_tile"
        | "nether_brick"
        | "cracked_nether_brick"
        | "chiseled_nether_brick"
        | "polished_blackstone_brick"
        | "cracked_polished_blackstone_brick" => {
            ("default:obsidianbrick", cut!("obsidianbrick"), GREY_WALL)
        }
        "blackstone" | "gilded_blackstone" | "obsidian" | "crying_obsidian" => {
            ("default:obsidian", cut!("obsidian"), GREY_WALL)
        }
        "polished_blackstone" | "chiseled_polished_blackstone" | "netherite" => {
            ("default:obsidian_block", cut!("obsidian_block"), GREY_WALL)
        }

        "smooth_stone" | "polished_diorite" => (
            "default:silver_sandstone_block",
            cut!("silver_sandstone_block"),
            PALE_WALL,
        ),
        "diorite" => (
            "default:silver_sandstone",
            cut!("silver_sandstone"),
            PALE_WALL,
        ),
        // Coral skeleton is the one white stone, and it has no stairs.
        "quartz" | "smooth_quartz" | "quartz_pillar" | "chiseled_quartz" => (
            "default:coral_skeleton",
            cut!("silver_sandstone"),
            PALE_WALL,
        ),
        "quartz_brick" => (
            "default:silver_sandstone_brick",
            cut!("silver_sandstone_brick"),
            PALE_WALL,
        ),
        "purpur" | "purpur_pillar" => ("default:tinblock", cut!("tinblock"), PALE_WALL),

        "sandstone" | "end_stone" => ("default:sandstone", cut!("sandstone"), PALE_WALL),
        "smooth_sandstone" | "cut_sandstone" | "chiseled_sandstone" => (
            "default:sandstone_block",
            cut!("sandstone_block"),
            PALE_WALL,
        ),
        "end_stone_brick" => ("default:sandstonebrick", cut!("sandstonebrick"), PALE_WALL),
        "red_sandstone" => (
            "default:desert_sandstone",
            cut!("desert_sandstone"),
            RED_WALL,
        ),
        "smooth_red_sandstone" | "cut_red_sandstone" | "chiseled_red_sandstone" => (
            "default:desert_sandstone_block",
            cut!("desert_sandstone_block"),
            RED_WALL,
        ),

        "brick" => ("default:brick", cut!("brick"), RED_WALL),
        "granite" => ("default:desert_stone", cut!("desert_stone"), RED_WALL),
        "polished_granite" => (
            "default:desert_stone_block",
            cut!("desert_stone_block"),
            RED_WALL,
        ),
        "mud_brick" | "resin_brick" | "chiseled_resin_brick" => (
            "default:desert_stonebrick",
            cut!("desert_stonebrick"),
            RED_WALL,
        ),
        "red_nether_brick" => ("default:desert_cobble", cut!("desert_cobble"), RED_WALL),

        "copper"
        | "cut_copper"
        | "chiseled_copper"
        | "copper_grate"
        | "exposed_copper"
        | "exposed_cut_copper"
        | "exposed_chiseled_copper"
        | "exposed_copper_grate" => ("default:copperblock", cut!("copperblock"), RED_WALL),
        "weathered_copper"
        | "weathered_cut_copper"
        | "weathered_chiseled_copper"
        | "weathered_copper_grate"
        | "oxidized_copper"
        | "oxidized_cut_copper"
        | "oxidized_chiseled_copper"
        | "oxidized_copper_grate"
        | "prismarine"
        | "prismarine_brick"
        | "dark_prismarine"
        | "warped" => (TEAL, cut!("mossycobble"), GREEN_WALL),

        _ => return wood(stem).map(|w| w.material),
    };
    Some(Material { full, cut, wall })
}

const COLORS: [&str; 16] = [
    "white",
    "light_gray",
    "gray",
    "black",
    "red",
    "brown",
    "orange",
    "yellow",
    "lime",
    "green",
    "cyan",
    "light_blue",
    "blue",
    "purple",
    "magenta",
    "pink",
];

/// "light_blue_concrete" -> Some(("light_blue", "concrete")).
fn split_color(name: &str) -> Option<(&'static str, &str)> {
    COLORS.iter().find_map(|&c| {
        name.strip_prefix(c)
            .and_then(|rest| rest.strip_prefix('_'))
            .map(|rest| (c, rest))
    })
}

fn wool(color: &str) -> &'static str {
    match color {
        "light_gray" => "wool:grey",
        "gray" => "wool:dark_grey",
        "black" => "wool:black",
        "red" => "wool:red",
        "brown" => "wool:brown",
        "orange" => "wool:orange",
        "yellow" => "wool:yellow",
        "lime" => "wool:green",
        "green" => "wool:dark_green",
        "cyan" => "wool:cyan",
        "light_blue" | "blue" => "wool:blue",
        "purple" => "wool:violet",
        "magenta" => "wool:magenta",
        "pink" => "wool:pink",
        _ => "wool:white",
    }
}

/// Concrete is flat, so its vivid colors take wool; the greys and browns are stone, which
/// does not burn.
fn concrete(color: &str) -> &'static str {
    match color {
        "white" => "default:coral_skeleton",
        "light_gray" => "default:tinblock",
        "gray" => "default:coalblock",
        "black" => "default:obsidian",
        "brown" => "default:desert_cobble",
        _ => wool(color),
    }
}

fn concrete_powder(color: &str) -> &'static str {
    match color {
        "light_gray" => "default:clay",
        "gray" => "default:stone",
        "brown" => "default:desert_stone",
        _ => concrete(color),
    }
}

fn terracotta(color: &str) -> &'static str {
    match color {
        "white" => "default:silver_sandstone",
        "light_gray" | "cyan" => "default:stone",
        "light_blue" => "default:tinblock",
        "gray" | "blue" => "default:coalblock",
        "black" => "default:obsidian",
        "brown" | "purple" => "default:desert_cobble",
        "yellow" => "default:desert_sandstone",
        "lime" | "green" => MOSSY,
        _ => "default:desert_stone",
    }
}

/// Glass comes in a white frame and a black one.
fn is_dark(color: &str) -> bool {
    matches!(color, "gray" | "black" | "brown" | "tinted")
}

fn glass(dark: bool) -> LuantiNode {
    node(if dark {
        "default:obsidian_glass"
    } else {
        "default:glass"
    })
}

/// None for a name that only looks dyed, like red_sand.
fn dyed(color: &'static str, kind: &str, props: Option<&Value>) -> Option<LuantiNode> {
    Some(match kind {
        "concrete" => node(concrete(color)),
        "concrete_powder" => node(concrete_powder(color)),
        "terracotta" | "glazed_terracotta" => node(terracotta(color)),
        "wool" | "shulker_box" => node(wool(color)),
        "stained_glass" => glass(is_dark(color)),
        "stained_glass_pane" => pane(is_dark(color), props),
        "bed" => bed(color, props),
        "candle" => candle(props),
        "carpet" | "banner" | "wall_banner" | "candle_cake" => AIR,
        _ => return None,
    })
}

fn facing(props: Option<&Value>) -> &str {
    prop_str(props, "facing").unwrap_or("north")
}

/// Towards the `facing` property, as stairs, doors and beds stand in both games.
fn dir(props: Option<&Value>) -> u8 {
    facing_to_facedir(facing(props))
}

/// A Java front looks towards its facing, a Luanti one away from its facedir.
fn front(name: &'static str, props: Option<&Value>) -> LuantiNode {
    turned(name, (dir(props) + 2) % 4)
}

/// The facedir of a node turned upside down. Rolling it over swaps east and west.
fn upside_down(dir: u8) -> u8 {
    [20, 23, 22, 21][usize::from(dir % 4)]
}

fn stairs(cut: &Cut, props: Option<&Value>) -> LuantiNode {
    let shape = prop_str(props, "shape").unwrap_or("straight");
    let name = match shape {
        "inner_left" | "inner_right" => cut.inner,
        "outer_left" | "outer_right" => cut.outer,
        _ => cut.stair,
    };
    // A corner is drawn for one hand, so the other is a quarter turn away.
    let dir = dir(props);
    if prop_eq(props, "half", "top") {
        let left = shape.ends_with("_left");
        turned(name, upside_down(dir + if left { 3 } else { 0 }))
    } else {
        let right = shape.ends_with("_right");
        turned(name, (dir + u8::from(right)) % 4)
    }
}

fn slab(material: &Material, props: Option<&Value>) -> LuantiNode {
    match prop_str(props, "type") {
        Some("double") => node(material.full),
        Some("top") => turned(material.cut.slab, 20),
        _ => node(material.cut.slab),
    }
}

/// The lower half is the whole door, the upper one an invisible node over it.
fn door(steel: bool, props: Option<&Value>) -> LuantiNode {
    let right = prop_eq(props, "hinge", "right");
    // An open door is written as the closed one that looks the same: whether a door is open
    // is kept in node metadata, and without it the first click would turn it the wrong way.
    let open = prop_eq(props, "open", "true");
    let mirrored = right != open;
    let dir = match (open, right) {
        (false, _) => dir(props),
        (true, false) => (dir(props) + 1) % 4,
        (true, true) => (dir(props) + 3) % 4,
    };
    if prop_eq(props, "half", "upper") {
        return turned("doors:hidden", (dir + if mirrored { 3 } else { 0 }) % 4);
    }
    let name = match (steel, mirrored) {
        (false, false) => "doors:door_wood_a",
        (false, true) => "doors:door_wood_b",
        (true, false) => "doors:door_steel_a",
        (true, true) => "doors:door_steel_b",
    };
    turned(name, dir)
}

fn trapdoor(steel: bool, props: Option<&Value>) -> LuantiNode {
    let open = prop_eq(props, "open", "true");
    let name = match (steel, open) {
        (false, false) => "doors:trapdoor",
        (false, true) => "doors:trapdoor_open",
        (true, false) => "doors:trapdoor_steel",
        (true, true) => "doors:trapdoor_steel_open",
    };
    // Open, both hang on the side they are hinged to: Java's is behind its facing.
    let dir = (dir(props) + 2) % 4;
    if prop_eq(props, "half", "top") {
        turned(name, upside_down(dir))
    } else {
        turned(name, dir)
    }
}

/// What stands in for a door whose upper half is missing. Digging a door takes the node above
/// with it, whatever that is, and an open trapdoor looks like the lower half.
pub fn half_door(door: LuantiNode) -> Option<LuantiNode> {
    let name = match door.name {
        "doors:door_wood_a" | "doors:door_wood_b" => "doors:trapdoor_open",
        "doors:door_steel_a" | "doors:door_steel_b" => "doors:trapdoor_steel_open",
        _ => return None,
    };
    Some(turned(name, (door.param2 + 2) % 4))
}

/// A jar with a small light, for a candle that burns.
fn candle(props: Option<&Value>) -> LuantiNode {
    if prop_eq(props, "lit", "true") {
        node("fireflies:firefly_bottle")
    } else {
        AIR
    }
}

fn bed(color: &str, props: Option<&Value>) -> LuantiNode {
    let head = prop_eq(props, "part", "head");
    let name = match (color == "white", head) {
        (true, false) => "beds:fancy_bed_bottom",
        (true, true) => "beds:fancy_bed_top",
        (false, false) => "beds:bed_bottom",
        (false, true) => "beds:bed_top",
    };
    turned(name, dir(props))
}

/// A pane or bar in a straight run is the flat node, which also meets walls the game's
/// connected one ignores; corners and posts take the connected one.
fn thin(connected: &'static str, flat: &'static str, props: Option<&Value>) -> LuantiNode {
    let joined = |side: &str| prop_eq(props, side, "true");
    match (
        joined("east") || joined("west"),
        joined("north") || joined("south"),
    ) {
        (true, false) => node(flat),
        (false, true) => turned(flat, 1),
        _ => node(connected),
    }
}

fn pane(dark: bool, props: Option<&Value>) -> LuantiNode {
    if dark {
        thin("xpanes:obsidian_pane", "xpanes:obsidian_pane_flat", props)
    } else {
        thin("xpanes:pane", "xpanes:pane_flat", props)
    }
}

/// Logs lie along their axis.
fn log(name: &'static str, props: Option<&Value>) -> LuantiNode {
    turned(
        name,
        match prop_str(props, "axis") {
            Some("x") => 12,
            Some("z") => 4,
            _ => 0,
        },
    )
}

fn log_name(stem: &str) -> Option<&'static str> {
    Some(match stem {
        "oak" | "dark_oak" | "cherry" | "mangrove" | "crimson" | "warped" => "default:tree",
        "spruce" => "default:pine_tree",
        "birch" | "pale_oak" => "default:aspen_tree",
        "jungle" => "default:jungletree",
        "acacia" => "default:acacia_tree",
        _ => return None,
    })
}

/// param2 1 marks leaves a player placed, which do not decay.
fn leaves(stem: &str) -> LuantiNode {
    let name = match stem {
        "spruce" => "default:pine_needles",
        "birch" | "cherry" | "pale_oak" => "default:aspen_leaves",
        "jungle" => "default:jungleleaves",
        "acacia" => "default:acacia_leaves",
        "azalea" => "default:bush_leaves",
        "flowering_azalea" => "default:blueberry_bush_leaves_with_berries",
        _ => "default:leaves",
    };
    turned(name, 1)
}

/// The cell above a two-block plant stays empty: the lower node is as tall as it gets.
fn lower_half(name: &'static str, props: Option<&Value>) -> LuantiNode {
    if prop_eq(props, "half", "upper") {
        AIR
    } else {
        node(name)
    }
}

/// Only fountains come with a level here. River water spreads two blocks instead of seven, so
/// they run without flooding the paving.
fn water(props: Option<&Value>) -> LuantiNode {
    match prop_str(props, "level") {
        Some(_) => node("default:river_water_source"),
        None => WATER,
    }
}

/// Sea pickles and coral also stand on dry land, in models above all.
fn water_around(props: Option<&Value>) -> LuantiNode {
    if prop_eq(props, "waterlogged", "false") {
        AIR
    } else {
        WATER
    }
}

/// A plant of one cell.
fn flower(name: &str) -> Option<&'static str> {
    Some(match name {
        "poppy" | "red_tulip" | "pink_tulip" => "flowers:rose",
        "dandelion" => "flowers:dandelion_yellow",
        "blue_orchid" | "cornflower" => "flowers:geranium",
        "azure_bluet" | "lily_of_the_valley" | "oxeye_daisy" | "white_tulip" => {
            "flowers:dandelion_white"
        }
        "allium" => "flowers:viola",
        "orange_tulip" | "torchflower" | "open_eyeblossom" => "flowers:tulip",
        "wither_rose" | "closed_eyeblossom" => "flowers:tulip_black",
        "red_mushroom" | "crimson_fungus" => "flowers:mushroom_red",
        "brown_mushroom" | "warped_fungus" => "flowers:mushroom_brown",
        "fern" | "crimson_roots" | "warped_roots" | "nether_sprouts" => "default:fern_1",
        "dead_bush" => "default:dry_shrub",
        _ => return None,
    })
}

/// The material stem of a full block's name ("stone_bricks" -> "stone_brick").
fn full_stem(name: &str) -> &str {
    for suffix in ["_planks", "_block"] {
        if let Some(stem) = name.strip_suffix(suffix) {
            return stem;
        }
    }
    if name == "bricks" || name.ends_with("_bricks") || name.ends_with("_tiles") {
        return &name[..name.len() - 1];
    }
    name
}

/// Maps an Arnis block to a Minetest Game node. `props` are its Java block states.
pub fn to_node(block: Block, props: Option<&Value>) -> LuantiNode {
    match (props, TABLE.get(usize::from(block.id()))) {
        (None, Some(&node)) => node,
        _ => mapped(block.try_name().unwrap_or("stone"), props).unwrap_or(STONE),
    }
}

/// Every block id's node with its default states, so plain cells skip the name parsing.
static TABLE: Lazy<Vec<LuantiNode>> = Lazy::new(|| {
    (0..1024u16)
        .map(|id| {
            let block = Block::from_raw_id(id);
            block
                .try_name()
                .and_then(|name| mapped(name, block.properties().as_ref()))
                .unwrap_or(STONE)
        })
        .collect()
});

/// None for a name the map does not know; the tests hold every Java block to Some.
fn mapped(name: &str, props: Option<&Value>) -> Option<LuantiNode> {
    // Neither changes what the block looks like.
    let name = name
        .strip_prefix("waxed_")
        .or_else(|| name.strip_prefix("infested_"))
        .unwrap_or(name);

    if let Some(stem) = name.strip_suffix("_stairs") {
        return material(stem).map(|m| stairs(m.cut, props));
    }
    if let Some(stem) = name.strip_suffix("_slab") {
        return material(stem).map(|m| slab(&m, props));
    }
    if let Some(stem) = name.strip_suffix("_fence_gate") {
        // An open gate swings towards its facing in Java, the other way here.
        return wood(stem).map(|w| match prop_eq(props, "open", "true") {
            false => turned(w.gate[0], dir(props)),
            true => turned(w.gate[1], (dir(props) + 2) % 4),
        });
    }
    if name == "nether_brick_fence" {
        return Some(node("default:fence_junglewood"));
    }
    if let Some(stem) = name.strip_suffix("_fence") {
        return wood(stem).map(|w| node(w.material.wall));
    }
    if let Some(stem) = name.strip_suffix("_wall") {
        return material(stem).map(|m| node(m.wall));
    }
    if let Some(stem) = name.strip_suffix("_trapdoor") {
        return Some(trapdoor(wood(stem).is_none(), props));
    }
    if let Some(stem) = name.strip_suffix("_door") {
        return Some(door(wood(stem).is_none(), props));
    }
    if let Some(stem) = name.strip_suffix("_leaves") {
        return Some(leaves(stem));
    }
    if let Some((color, kind)) = split_color(name) {
        if let Some(node) = dyed(color, kind, props) {
            return Some(node);
        }
    }
    if let Some(stem) = name.strip_prefix("stripped_") {
        let stem = ["_log", "_wood", "_stem", "_hyphae", "_block"]
            .iter()
            .find_map(|suffix| stem.strip_suffix(suffix))?;
        return material(stem).map(|m| node(m.full));
    }
    if let Some(bark) = ["_log", "_wood", "_stem", "_hyphae"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .and_then(log_name)
    {
        return Some(log(bark, props));
    }
    if let Some(plant) = flower(name) {
        return Some(node(plant));
    }
    if let Some(plant) = name.strip_prefix("potted_") {
        return Some(node(flower(plant).unwrap_or("default:fern_1")));
    }
    special(name, props).or_else(|| material(full_stem(name)).map(|m| node(m.full)))
}

/// Everything that is not a plain material in a shape.
fn special(name: &str, props: Option<&Value>) -> Option<LuantiNode> {
    Some(match name {
        "air" | "cave_air" | "void_air" | "light" | "barrier" | "structure_void"
        | "moving_piston" => AIR,
        "lava" => node("default:lava_source"),
        "water" => water(props),
        // Plants under water leave the water they stand in.
        "bubble_column" | "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass" => WATER,
        "sea_pickle" => water_around(props),

        // Ground.
        "grass_block" | "podzol" | "mycelium" | "moss_block" | "pale_moss_block"
            if prop_eq(props, "snowy", "true") =>
        {
            node("default:dirt_with_snow")
        }
        "grass_block" | "moss_block" => node("default:dirt_with_grass"),
        "podzol" => node("default:dirt_with_coniferous_litter"),
        "mycelium" | "pale_moss_block" => node("default:dirt_with_rainforest_litter"),
        "dirt" => node("default:dirt"),
        // Grass spreads over dirt but leaves dry dirt alone.
        "coarse_dirt" | "rooted_dirt" | "dirt_path" | "packed_mud" => node("default:dry_dirt"),
        "farmland" => node("farming:soil_wet"),
        "mud" | "muddy_mangrove_roots" | "soul_sand" | "soul_soil" => node("default:permafrost"),
        "clay" => node("default:clay"),
        "gravel" | "suspicious_gravel" => node("default:gravel"),
        "sand" | "suspicious_sand" => node("default:sand"),
        "red_sand" => node("default:desert_sand"),
        "snow_block" | "powder_snow" => node("default:snowblock"),
        "snow" => match prop_str(props, "layers").and_then(|l| l.parse().ok()) {
            Some(8u8) => node("default:snowblock"),
            Some(4..=7) => node("stairs:slab_snowblock"),
            _ => node("default:snow"),
        },
        "ice" | "packed_ice" | "blue_ice" | "frosted_ice" => node("default:ice"),
        "bedrock" => STONE,
        "terracotta" => node("default:desert_stone"),
        "calcite" | "bone_block" => node("default:coral_skeleton"),
        "smooth_basalt" => node("default:coalblock"),
        "dripstone_block" | "netherrack" | "ancient_debris" | "magma_block" => {
            node("default:desert_cobble")
        }
        "crimson_nylium" => node("default:desert_stone"),
        "warped_nylium" | "warped_wart_block" => node(TEAL),
        "nether_wart_block" | "red_mushroom_block" | "redstone_block" | "tnt" | "target" => {
            node("wool:red")
        }
        "brown_mushroom_block" => node("default:coral_brown"),
        "mushroom_stem" => node("default:silver_sandstone"),
        "sponge" | "wet_sponge" => node("default:sandstone"),
        "sculk"
        | "sculk_catalyst"
        | "sculk_sensor"
        | "calibrated_sculk_sensor"
        | "sculk_shrieker" => node("default:obsidian"),

        // Ores, metals and gems.
        "coal_ore" | "deepslate_coal_ore" => node("default:stone_with_coal"),
        "iron_ore" | "deepslate_iron_ore" => node("default:stone_with_iron"),
        "gold_ore" | "deepslate_gold_ore" | "nether_gold_ore" => node("default:stone_with_gold"),
        "copper_ore" | "deepslate_copper_ore" => node("default:stone_with_copper"),
        "redstone_ore" | "deepslate_redstone_ore" => node("default:stone_with_mese"),
        "diamond_ore"
        | "deepslate_diamond_ore"
        | "emerald_ore"
        | "deepslate_emerald_ore"
        | "lapis_ore"
        | "deepslate_lapis_ore"
        | "nether_quartz_ore" => node("default:stone_with_diamond"),
        "coal_block" => node("default:coalblock"),
        "iron_block" => node("default:steelblock"),
        "gold_block" | "raw_gold_block" => node("default:goldblock"),
        "raw_copper_block" | "honey_block" | "honeycomb_block" | "resin_block" => {
            node("default:bronzeblock")
        }
        "raw_iron_block" => node("default:desert_sandstone"),
        "diamond_block" => node("default:diamondblock"),
        "emerald_block" | "slime_block" => node("wool:green"),
        "lapis_block" => node("wool:blue"),
        "amethyst_block" | "budding_amethyst" | "shulker_box" | "chorus_plant"
        | "chorus_flower" => node("wool:violet"),

        // Glass, light and metalwork. Nothing burns here, or it would spread to the houses.
        "glass" => glass(false),
        "tinted_glass" => glass(true),
        "glass_pane" => pane(false, props),
        "iron_bars" => thin("xpanes:bar", "xpanes:bar_flat", props),
        // Two thin lines along a wire, one upright bar for a hanging chain.
        "chain" => match prop_str(props, "axis") {
            Some("x" | "z") => node("default:fence_rail_junglewood"),
            _ => node("xpanes:bar"),
        },
        "lightning_rod" => match prop_str(props, "facing") {
            Some("north" | "south" | "east" | "west") => node("default:fence_rail_junglewood"),
            _ => node("xpanes:bar"),
        },
        "lantern" | "soul_lantern" | "end_rod" => LAMP,
        "candle" => candle(props),
        "redstone_lamp" if prop_eq(props, "lit", "false") => node("default:desert_stone_block"),
        "glowstone"
        | "sea_lantern"
        | "redstone_lamp"
        | "shroomlight"
        | "beacon"
        | "jack_o_lantern"
        | "ochre_froglight"
        | "verdant_froglight"
        | "pearlescent_froglight"
        | "copper_bulb"
        | "exposed_copper_bulb"
        | "weathered_copper_bulb"
        | "oxidized_copper_bulb" => node("default:meselamp"),
        "campfire" | "soul_campfire" if prop_eq(props, "lit", "false") => {
            node("stairs:slab_junglewood")
        }
        "torch" | "soul_torch" | "redstone_torch" | "fire" | "soul_fire" | "campfire"
        | "soul_campfire" => turned("default:torch", 1),
        "wall_torch" | "soul_wall_torch" | "redstone_wall_torch" => {
            turned("default:torch_wall", facing_to_wallmounted(facing(props)))
        }

        // Furniture.
        "bookshelf" | "chiseled_bookshelf" => front("default:bookshelf", props),
        "chest" | "trapped_chest" | "ender_chest" | "barrel" => front("default:chest", props),
        "furnace" | "blast_furnace" | "smoker" => front("default:furnace", props),
        "ladder" => turned("default:ladder_wood", facing_to_wallmounted(facing(props))),
        "scaffolding" => node("default:fence_pine_wood"),
        "crafting_table" | "loom" | "smithing_table" | "cartography_table" | "fletching_table"
        | "composter" | "note_block" | "jukebox" => node("default:wood"),
        "bee_nest" | "beehive" => node("default:pine_wood"),
        "lectern" => front("stairs:stair_wood", props),
        "cauldron"
        | "water_cauldron"
        | "lava_cauldron"
        | "powder_snow_cauldron"
        | "hopper"
        | "stonecutter"
        | "heavy_core" => node("stairs:slab_steelblock"),
        // Solar panels, for the most part.
        "daylight_detector" | "anvil" | "chipped_anvil" | "damaged_anvil" | "enchanting_table" => {
            node("stairs:slab_obsidian_block")
        }
        "brewing_stand" => node("vessels:glass_bottle"),
        "dispenser" | "dropper" | "observer" | "crafter" | "piston" | "sticky_piston"
        | "piston_head" | "lodestone" => node("default:stone_block"),
        // Grindstones are the sheaves of cranes and cable cars.
        "grindstone"
        | "spawner"
        | "trial_spawner"
        | "vault"
        | "command_block"
        | "chain_command_block"
        | "repeating_command_block"
        | "structure_block"
        | "jigsaw" => node("default:steelblock"),
        "respawn_anchor" | "end_portal_frame" | "creaking_heart" => node("default:obsidian_block"),
        "rail" | "detector_rail" | "activator_rail" => node("carts:rail"),
        "powered_rail" if prop_eq(props, "powered", "true") => node("carts:powerrail"),
        "powered_rail" => node("carts:brakerail"),

        // Plants.
        "short_grass" => node("default:grass_3"),
        "tall_grass" => lower_half("default:grass_5", props),
        "large_fern" => lower_half("default:fern_3", props),
        "sunflower" => lower_half("flowers:dandelion_yellow", props),
        "lilac" => lower_half("flowers:viola", props),
        "rose_bush" | "peony" | "pink_petals" => lower_half("flowers:rose", props),
        "pitcher_plant" => lower_half("flowers:geranium", props),
        "small_dripleaf" => lower_half("default:fern_2", props),
        "big_dripleaf" => node("default:junglegrass"),
        "azalea" => leaves("azalea"),
        "flowering_azalea" | "sweet_berry_bush" => leaves("flowering_azalea"),
        // 3 is the mesh the game's own seeds grow with.
        "wheat" => turned(
            match prop_str(props, "age").and_then(|age| age.parse().ok()) {
                Some(0u8) => "farming:wheat_1",
                Some(1) => "farming:wheat_2",
                Some(2) => "farming:wheat_3",
                Some(3) => "farming:wheat_4",
                Some(4) => "farming:wheat_5",
                Some(5) => "farming:wheat_6",
                Some(6) => "farming:wheat_7",
                _ => "farming:wheat_8",
            },
            3,
        ),
        // Later stages of cotton are brown and bare.
        "carrots" | "potatoes" | "beetroots" => {
            let ripe = if name == "beetroots" { 3 } else { 7 };
            let age = prop_str(props, "age").and_then(|age| age.parse().ok());
            node(match age.unwrap_or(ripe).min(ripe) * 3 / ripe {
                0u8 => "farming:cotton_1",
                1 | 2 => "farming:cotton_2",
                _ => "farming:cotton_3",
            })
        }
        "torchflower_crop"
        | "pitcher_crop"
        | "nether_wart"
        | "melon_stem"
        | "pumpkin_stem"
        | "attached_melon_stem"
        | "attached_pumpkin_stem" => node("farming:cotton_3"),
        "pumpkin" | "carved_pumpkin" => node("wool:orange"),
        "melon" | "dried_kelp_block" => node("wool:dark_green"),
        "hay_block" => node("farming:straw"),
        "sugar_cane" | "bamboo" | "big_dripleaf_stem" => node("default:papyrus"),
        "cactus" => node("default:cactus"),
        "lily_pad" => node("flowers:waterlily"),
        "mangrove_roots" => node("default:fence_wood"),

        // Coral.
        "fire_coral_block" | "brain_coral_block" => node("default:coral_orange"),
        "tube_coral_block" | "bubble_coral_block" | "horn_coral_block" => {
            node("default:coral_brown")
        }
        _ if name.starts_with("dead_") && name.ends_with("_coral_block") => {
            node("default:coral_skeleton")
        }
        _ if name.contains("_coral") => water_around(props),

        "oak_sign" | "spruce_sign" | "birch_sign" | "jungle_sign" | "acacia_sign"
        | "dark_oak_sign" | "mangrove_sign" | "cherry_sign" | "pale_oak_sign" | "bamboo_sign"
        | "crimson_sign" | "warped_sign" => turned("default:sign_wall_wood", 1),
        _ if name.ends_with("_wall_sign") => turned(
            "default:sign_wall_wood",
            facing_to_wallmounted(facing(props)),
        ),

        // Fittings the game has nothing small enough for.
        "bell"
        | "cake"
        | "candle_cake"
        | "cave_vines"
        | "cave_vines_plant"
        | "cobweb"
        | "cocoa"
        | "comparator"
        | "conduit"
        | "decorated_pot"
        | "dragon_egg"
        | "end_gateway"
        | "end_portal"
        | "flower_pot"
        | "frogspawn"
        | "glow_lichen"
        | "hanging_roots"
        | "lever"
        | "moss_carpet"
        | "nether_portal"
        | "pale_hanging_moss"
        | "pale_moss_carpet"
        | "pointed_dripstone"
        | "redstone_wire"
        | "repeater"
        | "resin_clump"
        | "sculk_vein"
        | "sniffer_egg"
        | "spore_blossom"
        | "tripwire"
        | "tripwire_hook"
        | "turtle_egg"
        | "twisting_vines"
        | "twisting_vines_plant"
        | "vine"
        | "weeping_vines"
        | "weeping_vines_plant" => AIR,
        _ if [
            "_button",
            "_pressure_plate",
            "_hanging_sign",
            "_sapling",
            "_propagule",
            "_head",
            "_skull",
            "amethyst_bud",
            "amethyst_cluster",
        ]
        .iter()
        .any(|end| name.ends_with(end)) =>
        {
            AIR
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_definitions as b;
    use std::collections::{BTreeSet, HashMap};

    /// Every node of Minetest Game 5.5 and later, one a line: the keys of
    /// minetest.registered_nodes that 5.5.1 and master share.
    const NODES: &str = include_str!("../tests/fixtures/minetest_game_nodes.txt");
    const JAVA_BLOCKS: &str = include_str!("../assets/minecraft/blocks_1_21_4.txt");

    fn props(pairs: &[(&str, &str)]) -> Value {
        Value::Compound(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), Value::String(v.to_string())))
                .collect::<HashMap<_, _>>(),
        )
    }

    fn with(block: Block, pairs: &[(&str, &str)]) -> (&'static str, u8) {
        let node = to_node(block, Some(&props(pairs)));
        (node.name, node.param2)
    }

    fn all_blocks() -> impl Iterator<Item = Block> {
        (0..b::FIRST_DRAWN_ID)
            .map(Block::from_raw_id)
            .filter(|b| b.try_name().is_some())
    }

    /// Each state that picks another node, alone and with the others that matter to it.
    fn states() -> Vec<Value> {
        let mut out = vec![props(&[])];
        for (key, values) in [
            ("type", &["top", "bottom", "double"][..]),
            ("half", &["top", "bottom", "upper", "lower"]),
            ("axis", &["x", "y", "z"]),
            ("part", &["head", "foot"]),
            ("snowy", &["true"]),
            ("facing", &["north", "east", "south", "west", "up", "down"]),
            ("layers", &["1", "4", "8"]),
            ("age", &["0", "1", "2", "3", "4", "5", "6", "7"]),
            ("north", &["true"]),
            ("east", &["true"]),
            ("open", &["true"]),
            ("hinge", &["right"]),
            ("shape", &["inner_left", "outer_right"]),
        ] {
            out.extend(values.iter().map(|v| props(&[(key, v)])));
        }
        out.push(props(&[("open", "true"), ("hinge", "right")]));
        out
    }

    #[test]
    fn every_block_has_a_node_the_game_registers() {
        let nodes: BTreeSet<&str> = NODES.lines().collect();
        let names = all_blocks()
            .map(|b| b.name().to_string())
            .chain(JAVA_BLOCKS.lines().map(String::from));
        let states = states();
        let (mut unmapped, mut unknown) = (BTreeSet::new(), BTreeSet::new());
        for name in names {
            for state in std::iter::once(None).chain(states.iter().map(Some)) {
                match mapped(&name, state) {
                    Some(node) if nodes.contains(node.name) => {}
                    Some(node) => {
                        unknown.insert(node.name);
                    }
                    None => {
                        unmapped.insert(name.clone());
                    }
                }
            }
        }
        assert!(unmapped.is_empty(), "no node for: {unmapped:?}");
        assert!(
            unknown.is_empty(),
            "not nodes of Minetest Game: {unknown:?}"
        );
    }

    #[test]
    fn the_table_covers_every_block_id() {
        assert!(all_blocks().all(|b| usize::from(b.id()) < TABLE.len()));
        assert_eq!(to_node(b::AIR, None), AIR);
        assert_eq!(to_node(b::WATER, None), WATER);
    }

    #[test]
    fn a_block_beyond_the_table_is_mapped_by_name() {
        let stairs = Block::drawn("waxed_cut_copper_stairs").unwrap();
        assert_eq!(
            with(stairs, &[("facing", "east")]),
            ("stairs:stair_copperblock", 1)
        );
        let froglight = Block::drawn("ochre_froglight").unwrap();
        assert_eq!(to_node(froglight, None).name, "default:meselamp");
    }

    /// Fire spreads over wool and wood, and a lava or flame node would start it.
    #[test]
    fn no_block_but_lava_sets_a_world_on_fire() {
        for name in JAVA_BLOCKS.lines() {
            let node = mapped(name, None).unwrap().name;
            assert!(!node.starts_with("fire:"), "{name} -> {node}");
            if node.starts_with("default:lava") {
                assert!(name.starts_with("lava"), "{name} -> {node}");
            }
        }
    }

    #[test]
    fn stairs_turn_to_their_facing_and_corner() {
        let stair = |facing, half, shape| {
            with(
                b::STONE_BRICK_STAIRS,
                &[("facing", facing), ("half", half), ("shape", shape)],
            )
        };
        assert_eq!(
            stair("west", "bottom", "straight"),
            ("stairs:stair_stonebrick", 3)
        );
        assert_eq!(
            ["north", "east", "south", "west"].map(|f| stair(f, "top", "straight").1),
            [20, 23, 22, 21]
        );
        assert_eq!(
            stair("north", "bottom", "inner_left"),
            ("stairs:stair_inner_stonebrick", 0)
        );
        assert_eq!(stair("north", "bottom", "inner_right").1, 1);
        assert_eq!(
            stair("west", "bottom", "outer_right"),
            ("stairs:stair_outer_stonebrick", 0)
        );
        assert_eq!(stair("north", "top", "inner_right").1, 20);
        assert_eq!(stair("north", "top", "inner_left").1, 21);
    }

    #[test]
    fn slabs_lie_low_high_or_fill_the_cell() {
        assert_eq!(
            to_node(b::OAK_SLAB, None),
            LuantiNode {
                name: "stairs:slab_wood",
                param2: 0
            }
        );
        assert_eq!(
            with(b::OAK_SLAB, &[("type", "top")]),
            ("stairs:slab_wood", 20)
        );
        assert_eq!(
            with(b::OAK_SLAB, &[("type", "double")]),
            ("default:wood", 0)
        );
    }

    #[test]
    fn doors_keep_their_hinge_and_look() {
        let door = |half, hinge, open| {
            with(
                b::DARK_OAK_DOOR_LOWER,
                &[
                    ("facing", "east"),
                    ("half", half),
                    ("hinge", hinge),
                    ("open", open),
                ],
            )
        };
        assert_eq!(door("lower", "left", "false"), ("doors:door_wood_a", 1));
        assert_eq!(door("lower", "right", "false"), ("doors:door_wood_b", 1));
        assert_eq!(door("lower", "left", "true"), ("doors:door_wood_b", 2));
        assert_eq!(door("lower", "right", "true"), ("doors:door_wood_a", 0));
        assert_eq!(door("upper", "left", "false"), ("doors:hidden", 1));
        assert_eq!(door("upper", "right", "false"), ("doors:hidden", 0));
    }

    #[test]
    fn open_trapdoors_hang_on_the_side_behind_their_facing() {
        let hatch = |facing, half, open| {
            with(
                b::IRON_TRAPDOOR,
                &[("facing", facing), ("half", half), ("open", open)],
            )
        };
        assert_eq!(
            hatch("north", "bottom", "true"),
            ("doors:trapdoor_steel_open", 2)
        );
        assert_eq!(
            hatch("east", "top", "true"),
            ("doors:trapdoor_steel_open", 21)
        );
        assert_eq!(hatch("south", "top", "false"), ("doors:trapdoor_steel", 20));
    }

    #[test]
    fn states_that_change_what_a_block_is() {
        for (name, state, value, node) in [
            ("water", "level", "1", "default:river_water_source"),
            ("water", "level", "8", "default:river_water_source"),
            ("water", "level", "0", "default:river_water_source"),
            (
                "redstone_lamp",
                "lit",
                "false",
                "default:desert_stone_block",
            ),
            ("redstone_lamp", "lit", "true", "default:meselamp"),
            ("campfire", "lit", "false", "stairs:slab_junglewood"),
            ("campfire", "lit", "true", "default:torch"),
            ("red_candle", "lit", "true", "fireflies:firefly_bottle"),
            ("candle", "lit", "false", "air"),
            ("powered_rail", "powered", "false", "carts:brakerail"),
            ("powered_rail", "powered", "true", "carts:powerrail"),
            ("carrots", "age", "2", "farming:cotton_1"),
            ("beetroots", "age", "1", "farming:cotton_2"),
            ("beetroots", "age", "3", "farming:cotton_3"),
            ("potatoes", "age", "7", "farming:cotton_3"),
        ] {
            let mapped = mapped(name, Some(&props(&[(state, value)]))).unwrap();
            assert_eq!(mapped.name, node, "{name}[{state}={value}]");
        }
        assert_eq!(mapped("water", None), Some(WATER));
    }

    #[test]
    fn only_what_stands_in_water_leaves_water() {
        for name in ["sea_pickle", "tube_coral", "dead_fire_coral_fan"] {
            let node = |wet: &str| mapped(name, Some(&props(&[("waterlogged", wet)])));
            assert_eq!(node("false"), Some(AIR), "{name}");
            assert_eq!(node("true"), Some(WATER), "{name}");
            assert_eq!(mapped(name, None), Some(WATER), "{name}");
        }
    }

    #[test]
    fn an_open_gate_swings_towards_its_facing() {
        let gate = |open| with(b::OAK_FENCE_GATE, &[("facing", "east"), ("open", open)]);
        assert_eq!(gate("false"), ("doors:gate_wood_closed", 1));
        assert_eq!(gate("true"), ("doors:gate_wood_open", 3));
    }

    #[test]
    fn panes_and_bars_follow_their_run() {
        let bar = |pairs: &[(&str, &str)]| with(b::IRON_BARS, pairs);
        assert_eq!(
            bar(&[("east", "true"), ("west", "true")]),
            ("xpanes:bar_flat", 0)
        );
        assert_eq!(bar(&[("south", "true")]), ("xpanes:bar_flat", 1));
        assert_eq!(
            bar(&[("north", "true"), ("east", "true")]),
            ("xpanes:bar", 0)
        );
        assert_eq!(to_node(b::IRON_BARS, None).name, "xpanes:bar");
        assert_eq!(
            to_node(b::GRAY_STAINED_GLASS_PANE, None).name,
            "xpanes:obsidian_pane"
        );
    }

    #[test]
    fn fronts_ladders_beds_and_logs_face_right() {
        // The front of a chest facing north is seen from the north.
        assert_eq!(with(b::CHEST, &[("facing", "north")]), ("default:chest", 2));
        assert_eq!(
            with(b::LADDER, &[("facing", "north")]),
            ("default:ladder_wood", 5)
        );
        assert_eq!(
            to_node(b::RED_BED_EAST_HEAD, None),
            LuantiNode {
                name: "beds:bed_top",
                param2: 1
            }
        );
        assert_eq!(with(b::OAK_LOG, &[("axis", "x")]), ("default:tree", 12));
        assert_eq!(to_node(b::OAK_LEAVES, None).param2, 1);
    }

    #[test]
    fn colors_split_off_the_kind() {
        assert_eq!(
            split_color("light_blue_concrete"),
            Some(("light_blue", "concrete"))
        );
        assert_eq!(to_node(b::RED_SAND, None).name, "default:desert_sand");
        assert_eq!(to_node(b::RED_WOOL, None).name, "wool:red");
        assert_eq!(
            to_node(b::RED_NETHER_BRICK_STAIRS, None).name,
            "stairs:stair_desert_cobble"
        );
    }

    /// Asphalt, its darker patches and the sidewalk beside it must not read as one surface.
    #[test]
    fn a_road_stands_out_from_its_sidewalk() {
        let name = |block| to_node(block, None).name;
        for road in [
            b::GRAY_CONCRETE,
            b::GRAY_CONCRETE_POWDER,
            b::CYAN_TERRACOTTA,
        ] {
            assert_ne!(name(road), name(b::SMOOTH_STONE));
            assert_ne!(name(road), name(b::WHITE_CONCRETE));
        }
    }
}
