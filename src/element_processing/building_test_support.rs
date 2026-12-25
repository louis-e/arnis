//! Shared helpers for building-related unit tests: an in-memory editor that is
//! never saved, synthetic closed building rings, and prefilled coordinate bitmaps.
//! Only compiled for tests (`#[cfg(test)]` at the module declaration).
// Consumed incrementally by the building-overhaul test modules; helpers may be
// briefly unused between stages.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;

use crate::coordinate_system::cartesian::XZBBox;
use crate::coordinate_system::geographic::LLBBox;
use crate::floodfill_cache::CoordinateBitmap;
use crate::osm_parser::{ProcessedNode, ProcessedWay};
use crate::world_editor::WorldEditor;

/// In-memory editor (never saved) over the given bounds at ground Y=0.
/// The geographic bbox is Arnis-adjacent, i.e. `Climate::Temperate`.
pub fn test_editor(xzbbox: &XZBBox) -> WorldEditor<'_> {
    test_editor_at(xzbbox, LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap())
}

/// In-memory editor over a caller-chosen geographic bbox (for climate-dependent tests).
pub fn test_editor_at(xzbbox: &XZBBox, llbbox: LLBBox) -> WorldEditor<'_> {
    WorldEditor::new(PathBuf::from("/dev/null/unused"), xzbbox, llbbox)
}

/// Builds a tag map from string pairs.
pub fn tag_map(tags: &[(&str, &str)]) -> HashMap<String, String> {
    tags.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Closed rectangular ring (corners inclusive, first node repeated as the last),
/// the shape `generate_buildings` expects for a simple building footprint.
pub fn rect_way(
    id: u64,
    x0: i32,
    z0: i32,
    x1: i32,
    z1: i32,
    tags: &[(&str, &str)],
) -> ProcessedWay {
    let corners = [(x0, z0), (x1, z0), (x1, z1), (x0, z1), (x0, z0)];
    let nodes = corners
        .iter()
        .enumerate()
        .map(|(i, &(x, z))| ProcessedNode {
            id: id * 100 + i as u64,
            tags: Default::default(),
            x,
            z,
        })
        .collect();
    ProcessedWay {
        id,
        nodes,
        tags: tag_map(tags),
    }
}

/// Bitmap over `xzbbox` with exactly the given cells set.
pub fn bitmap_with(xzbbox: &XZBBox, cells: &[(i32, i32)]) -> CoordinateBitmap {
    let mut bitmap = CoordinateBitmap::new(xzbbox);
    for &(x, z) in cells {
        bitmap.set(x, z);
    }
    bitmap
}

/// Bitmap over `xzbbox` with a filled rectangle (corners inclusive) set.
pub fn bitmap_with_rect(xzbbox: &XZBBox, x0: i32, z0: i32, x1: i32, z1: i32) -> CoordinateBitmap {
    let mut bitmap = CoordinateBitmap::new(xzbbox);
    for x in x0.min(x1)..=x0.max(x1) {
        for z in z0.min(z1)..=z0.max(z1) {
            bitmap.set(x, z);
        }
    }
    bitmap
}

/// Args for a flat world with its ground at Y=0.
pub fn flat_ground_args() -> crate::args::Args {
    use clap::Parser as _;
    crate::args::Args::parse_from([
        "arnis",
        "--bbox",
        "1,2,3,4",
        "--mode",
        "geo-only",
        "--ground-level",
        "0",
    ])
}

/// A bridge surface map with no bridges in it.
pub fn no_bridges(editor: &WorldEditor) -> crate::element_processing::bridges::BridgeSurfaceMap {
    use crate::element_processing::bridge_styles::BridgeOutlineIndex;
    use crate::element_processing::bridges::{BridgeStructureMap, BridgeSurfaceMap};
    use crate::element_processing::highways::HighwayConnectivityMap;
    let outlines = BridgeOutlineIndex::build(&[]);
    let structures =
        BridgeStructureMap::build(&[], editor, &HighwayConnectivityMap::new(), &outlines, 1.0);
    BridgeSurfaceMap::build(&[], &structures, 1.0)
}

/// Counts the columns of `x`/`z` ranges whose block at `y` above ground is one of `blocks`.
pub fn count_blocks(
    editor: &WorldEditor,
    xs: std::ops::Range<i32>,
    zs: std::ops::Range<i32>,
    y: i32,
    blocks: &[crate::block_definitions::Block],
) -> usize {
    let mut n = 0;
    for x in xs {
        for z in zs.clone() {
            n += editor.check_for_block(x, y, z, Some(blocks)) as usize;
        }
    }
    n
}

/// Lightness of a wall or slab texture's mean colour, 0 to 255.
pub fn lightness(block: crate::block_definitions::Block) -> i32 {
    use crate::block_definitions::*;
    match block {
        QUARTZ_BLOCK | QUARTZ_BRICKS | SMOOTH_QUARTZ | SMOOTH_QUARTZ_SLAB | QUARTZ_SLAB_TOP => 231,
        CALCITE => 224,
        PALE_OAK_PLANKS | IRON_BLOCK => 220,
        END_STONE_BRICKS => 215,
        SMOOTH_SANDSTONE | SMOOTH_SANDSTONE_SLAB => 212,
        WHITE_CONCRETE => 211,
        CUT_SANDSTONE_SLAB => 205,
        SANDSTONE => 202,
        MUSHROOM_STEM => 197,
        POLISHED_DIORITE | POLISHED_DIORITE_SLAB => 193,
        CHERRY_PLANKS | CHERRY_SLAB => 192,
        DIORITE => 189,
        WHITE_TERRACOTTA => 186,
        BIRCH_PLANKS => 174,
        CLAY => 166,
        SMOOTH_STONE | SMOOTH_STONE_SLAB => 159,
        LIGHT_GRAY_CONCRETE_POWDER => 154,
        YELLOW_TERRACOTTA => 138,
        ANDESITE => 136,
        POLISHED_ANDESITE | POLISHED_ANDESITE_SLAB | OAK_PLANKS | OAK_SLAB => 134,
        COBBLESTONE => 127,
        STONE => 126,
        LIGHT_GRAY_CONCRETE => 124,
        STONE_BRICKS | CHISELED_STONE_BRICKS | CRACKED_STONE_BRICKS | STONE_BRICK_SLAB => 122,
        POLISHED_GRANITE | POLISHED_GRANITE_SLAB => 119,
        MOSSY_STONE_BRICKS | MOSSY_STONE_BRICK_SLAB => 118,
        GRANITE => 115,
        LIGHT_GRAY_TERRACOTTA | LIGHT_BLUE_CONCRETE => 114,
        MOSSY_COBBLESTONE | LIGHT_BLUE_TERRACOTTA => 113,
        BRICK | BRICK_SLAB => 112,
        MUD_BRICKS | MUD_BRICK_SLAB => 111,
        TERRACOTTA | TUFF => 108,
        LIME_TERRACOTTA => 106,
        PINK_TERRACOTTA => 103,
        ORANGE_TERRACOTTA => 102,
        CYAN_TERRACOTTA | SPRUCE_PLANKS | SPRUCE_SLAB => 90,
        CYAN_CONCRETE => 92,
        OAK_LOG => 88,
        RED_TERRACOTTA => 84,
        DEEPSLATE | GREEN_CONCRETE => 80,
        COBBLED_DEEPSLATE | COBBLED_DEEPSLATE_SLAB => 78,
        DARK_PRISMARINE | DARK_PRISMARINE_SLAB => 77,
        GREEN_STAINED_HARDENED_CLAY => 76,
        POLISHED_DEEPSLATE | POLISHED_DEEPSLATE_SLAB | MANGROVE_PLANKS | MANGROVE_SLAB => 73,
        DEEPSLATE_BRICKS => 71,
        BLUE_TERRACOTTA => 68,
        RED_CONCRETE => 66,
        NETHERITE_BLOCK => 63,
        BROWN_CONCRETE | CRIMSON_PLANKS | CRIMSON_SLAB => 67,
        GRAY_CONCRETE | BROWN_TERRACOTTA | BLUE_CONCRETE => 57,
        DEEPSLATE_TILES | DEEPSLATE_TILE_SLAB => 55,
        POLISHED_BLACKSTONE | POLISHED_BLACKSTONE_SLAB => 51,
        DARK_OAK_PLANKS | DARK_OAK_SLAB | DARK_OAK_LOG => 48,
        SPRUCE_LOG => 42,
        GRAY_TERRACOTTA => 46,
        POLISHED_BLACKSTONE_BRICKS => 45,
        BLACKSTONE | BLACKSTONE_SLAB => 38,
        NETHER_BRICK | NETHER_BRICK_SLAB => 29,
        BLACK_TERRACOTTA | RED_NETHER_BRICKS | RED_NETHER_BRICK_SLAB => 26,
        BLACK_CONCRETE => 10,
        other => panic!("no lightness for {}", other.name()),
    }
}
