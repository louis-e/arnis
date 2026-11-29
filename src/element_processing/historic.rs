//! Processing of historic elements.
//!
//! This module handles historic OSM elements including:
//! - `historic=memorial` - Memorials, monuments, and commemorative structures

use crate::args::Args;
use crate::block_definitions::*;
use crate::element_processing::statues;
use crate::floodfill_cache::FloodFillCache;
use crate::osm_parser::{ProcessedNode, ProcessedWay};
use crate::world_editor::WorldEditor;

/// Generate historic structures from node elements
pub fn generate_historic(editor: &mut WorldEditor, node: &ProcessedNode) {
    // Skip if 'layer' or 'level' is negative in the tags
    if let Some(layer) = node.tags.get("layer") {
        if layer.parse::<i32>().unwrap_or(0) < 0 {
            return;
        }
    }

    if let Some(level) = node.tags.get("level") {
        if level.parse::<i32>().unwrap_or(0) < 0 {
            return;
        }
    }

    if let Some(historic_type) = node.tags.get("historic") {
        match historic_type.as_str() {
            "memorial" => generate_memorial(editor, node),
            "monument" => generate_monument(editor, node),
            "wayside_cross" => generate_wayside_cross(editor, node),
            _ => {}
        }
    }
}

/// Generate a memorial structure
///
/// Memorials come in many forms. We determine the type from the `memorial` tag:
/// - plaque: Simple wall-mounted or standing plaque
/// - statue: A statue on a pedestal
/// - sculpture: Artistic sculpture
/// - stone/stolperstein: Memorial stone
/// - bench: Memorial bench (already handled by amenity=bench typically)
/// - cross: Memorial cross
/// - obelisk: Tall pointed pillar
/// - stele: Upright stone slab
/// - bust: Bust on a pedestal
/// - Default: A general monument/pillar
fn generate_memorial(editor: &mut WorldEditor, node: &ProcessedNode) {
    let x = node.x;
    let z = node.z;

    // Get memorial subtype
    let memorial_type = node
        .tags
        .get("memorial")
        .map(|s| s.as_str())
        .unwrap_or("yes");

    match memorial_type {
        "plaque" => {
            // Engraved plaque on a nearby wall where one exists, else a small stand carrying it.
            if crate::element_processing::signage::generate_plaque(editor, node) {
                return;
            }
            editor.set_block(STONE_BRICKS, x, 1, z, None, None);
            editor.set_block(STONE_BRICK_SLAB, x, 2, z, None, None);
            if let Some(key) = crate::element_processing::signage::plaque_key(&node.tags) {
                let abs_y = editor.get_absolute_y(x, 1, z);
                for facing in [2i8, 3, 4, 5] {
                    editor.place_decal(x, abs_y, z, facing, &key);
                }
            }
        }
        "statue" | "sculpture" | "bust" => {
            if let Some(form) = statues::form(&node.tags) {
                statues::place(editor, node, form);
            }
        }
        "stone" | "stolperstein" => {
            // Simple memorial stone embedded in ground
            let stone_block = if memorial_type == "stolperstein" {
                GOLD_BLOCK // Stolpersteine are brass/gold colored
            } else {
                STONE
            };
            editor.set_block(stone_block, x, 0, z, None, None);
        }
        "cross" | "war_memorial" => {
            // Memorial cross
            generate_cross(editor, x, z, 5);
        }
        "obelisk" => {
            // Tall pointed pillar with fixed height
            // Base layer at Y=1
            for dx in -1..=1 {
                for dz in -1..=1 {
                    editor.set_block(STONE_BRICKS, x + dx, 1, z + dz, None, None);
                }
            }

            // Second base layer at Y=2
            for dx in -1..=1 {
                for dz in -1..=1 {
                    editor.set_block(STONE_BRICKS, x + dx, 2, z + dz, None, None);
                }
            }
            // Stone brick slabs on the 4 corners at Y=3 (on top of corner blocks)
            editor.set_block(STONE_BRICK_SLAB, x - 1, 3, z - 1, None, None);
            editor.set_block(STONE_BRICK_SLAB, x + 1, 3, z - 1, None, None);
            editor.set_block(STONE_BRICK_SLAB, x - 1, 3, z + 1, None, None);
            editor.set_block(STONE_BRICK_SLAB, x + 1, 3, z + 1, None, None);

            // Main shaft, fixed height of 4 blocks (Y=3 to Y=6)
            for y in 3..=6 {
                editor.set_block(SMOOTH_QUARTZ, x, y, z, None, None);
            }

            editor.set_block(STONE_BRICK_SLAB, x, 7, z, None, None);
        }
        "stele" => {
            // Upright stone slab
            // Base
            editor.set_block(STONE_BRICKS, x, 1, z, None, None);

            // Upright slab (using wall blocks for thin appearance)
            for y in 2..=4 {
                editor.set_block(STONE_BRICK_WALL, x, y, z, None, None);
            }
            editor.set_block(STONE_BRICK_SLAB, x, 5, z, None, None);
        }
        _ => {
            // Default: simple stone pillar monument
            editor.set_block(STONE_BRICKS, x, 1, z, None, None);
            editor.set_block(STONE_BRICKS, x, 2, z, None, None);
            editor.set_block(CHISELED_STONE_BRICKS, x, 3, z, None, None);
            editor.set_block(STONE_BRICK_SLAB, x, 4, z, None, None);
        }
    }
}

/// A monument: a column on a stepped base, ten blocks tall unless mapped otherwise. A
/// figure stands on it only where the tags say it is a statue or a column.
fn generate_monument(editor: &mut WorldEditor, node: &ProcessedNode) {
    let height = statues::height(&node.tags).unwrap_or(10.0);
    let figure = matches!(
        node.tags.get("memorial").map(String::as_str),
        Some("statue" | "column")
    );
    statues::column(editor, node, height.clamp(5.0, 20.0), figure);
}

/// Generate a wayside cross
fn generate_wayside_cross(editor: &mut WorldEditor, node: &ProcessedNode) {
    let x = node.x;
    let z = node.z;

    // Simple roadside cross
    generate_cross(editor, x, z, 4);
}

/// Helper function to generate a cross structure
fn generate_cross(editor: &mut WorldEditor, x: i32, z: i32, height: i32) {
    // Base
    editor.set_block(STONE_BRICKS, x, 1, z, None, None);

    // Vertical beam
    for y in 2..=height {
        editor.set_block(STONE_BRICK_WALL, x, y, z, None, None);
    }

    // Horizontal beam (cross arm) at approximately 2/3 height, but at least 2 and at most height-1
    let arm_y = ((height * 2 + 2) / 3).clamp(2, height - 1);
    // Only place horizontal arms if height allows for them (height >= 3)
    if height >= 3 {
        editor.set_block(STONE_BRICK_WALL, x - 1, arm_y, z, None, None);
        editor.set_block(STONE_BRICK_WALL, x + 1, arm_y, z, None, None);
    }
}

// ============================================================================
// Pyramid Generation (tomb=pyramid)
// ============================================================================

/// Ground a pyramid may build over.
const PYRAMID_GROUND: &[Block] = &[
    GRASS_BLOCK,
    DIRT,
    STONE,
    SAND,
    RED_SAND,
    GRAVEL,
    COARSE_DIRT,
    PODZOL,
    DIRT_PATH,
    SANDSTONE,
    SMOOTH_SANDSTONE,
    CUT_SANDSTONE,
];

/// A known pyramid's slope as rise:run and its features.
#[derive(Clone, Copy, PartialEq, Debug)]
enum PyramidKind {
    Plain,
    /// Khufu: flat top with Gill's mast, the north entrance under its chevrons, the robbers' tunnel.
    Khufu,
    /// Khafre: the smooth casing still on its top third.
    Khafre,
    /// Menkaure: granite casing on its lowest courses and the breach in its north face.
    Menkaure,
    /// A step pyramid of this many platforms.
    Stepped(u8),
}

fn pyramid_kind(tags: &std::collections::HashMap<String, String>) -> (PyramidKind, Option<f64>) {
    match tags.get("wikidata").map(|q| q.trim()) {
        Some("Q37200") => (PyramidKind::Khufu, Some(14.0 / 11.0)),
        Some("Q208358") => (PyramidKind::Khafre, Some(4.0 / 3.0)),
        Some("Q238623") => (PyramidKind::Menkaure, Some(5.0 / 4.0)),
        Some("Q25389690") | Some("Q25389709") => (PyramidKind::Stepped(4), None),
        _ => (PyramidKind::Plain, None),
    }
}

/// Distance from a cell centre to the outline, and the outward normal of the nearest edge.
fn edge_distance(ring: &[(f64, f64)], x: i32, z: i32) -> (f64, (f64, f64)) {
    let (px, pz) = (x as f64 + 0.5, z as f64 + 0.5);
    let area2: f64 = ring
        .windows(2)
        .map(|w| w[0].0 * w[1].1 - w[1].0 * w[0].1)
        .sum();
    let mut best = (f64::MAX, (0.0, 0.0));
    for w in ring.windows(2) {
        let ((ax, az), (bx, bz)) = (w[0], w[1]);
        let (ex, ez) = (bx - ax, bz - az);
        let len2 = ex * ex + ez * ez;
        if len2 <= 0.0 {
            continue;
        }
        let t = (((px - ax) * ex + (pz - az) * ez) / len2).clamp(0.0, 1.0);
        let d = (px - ax - t * ex).hypot(pz - az - t * ez);
        if d < best.0 {
            let len = len2.sqrt();
            // Outward is to the right of a counter-clockwise ring in x/z.
            let n = if area2 > 0.0 {
                (ez / len, -ex / len)
            } else {
                (-ez / len, ex / len)
            };
            best = (d, n);
        }
    }
    best
}

/// A footprint cell, its distance to the outline and the outward normal of the nearest edge.
type PyramidCell = ((i32, i32), f64, (f64, f64));

fn pyramid_hash(x: i32, y: i32, z: i32) -> u64 {
    let h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (z as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
    (h ^ (h >> 31)).wrapping_mul(0x94D0_49BB_1331_11EB) >> 33
}

/// The exposed core: courses of sandstone and cut sandstone, a smoothed block here and there.
fn core_block(x: i32, y: i32, z: i32) -> Block {
    if pyramid_hash(x, y, z) % 100 < 8 {
        SMOOTH_SANDSTONE
    } else if pyramid_hash(0, y, 0) % 100 < 35 {
        CUT_SANDSTONE
    } else {
        SANDSTONE
    }
}

/// Generates a pyramid from its outline: each column rises with its distance from the outline
/// at the pyramid's slope (from its `height`, else 52°), up to a flat top where the tag is lower
/// than the apex, as on Khufu. The stone shows its stepped courses; a ruin is a low platform. The
/// Giza pyramids, by wikidata id, take their true slopes and what is left of their casing.
pub fn generate_pyramid(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    args: &Args,
    flood_fill_cache: &FloodFillCache,
) {
    if element.nodes.len() < 4 {
        return;
    }
    let footprint = flood_fill_cache.get_or_compute(element, args.timeout.as_ref());
    if footprint.is_empty() {
        return;
    }
    let ring: Vec<(f64, f64)> = element
        .nodes
        .iter()
        .map(|n| (n.x as f64 + 0.5, n.z as f64 + 0.5))
        .collect();
    let cells: Vec<PyramidCell> = footprint
        .iter()
        .map(|&(x, z)| {
            let (d, n) = edge_distance(&ring, x, z);
            ((x, z), d, n)
        })
        .collect();
    let half = cells.iter().map(|c| c.1).fold(0.0, f64::max);
    if half < 1.0 {
        return;
    }
    let tags = &element.tags;
    let metres = |k: &str| {
        tags.get(k)
            .and_then(|v| v.trim_end_matches('m').trim().parse::<f64>().ok())
            .filter(|m| m.is_finite() && *m > 0.0)
    };
    let tag_top = metres("height")
        .or_else(|| metres("roof:height"))
        .map(|m| m * args.scale);
    let (kind, known_slope) = pyramid_kind(tags);
    let ruined = tags.get("building").map(String::as_str) == Some("ruins")
        || tags.get("ruins").map(String::as_str) == Some("yes");
    let tan = known_slope.unwrap_or_else(|| {
        tag_top.map_or(1.28, |t| {
            (t / half).clamp(40f64.to_radians().tan(), 75f64.to_radians().tan())
        })
    });
    let top = if ruined {
        2.0
    } else {
        tag_top.map_or(half * tan, |t| t.min(half * tan))
    };
    let top_i = top.round().max(1.0) as i32;

    // The median ground along the outline: a pyramid on a slope is neither buried nor afloat.
    let base_y = if args.terrain() {
        let mut edge: Vec<i32> = cells
            .iter()
            .filter(|c| c.1 < 1.5)
            .map(|c| editor.get_ground_level(c.0 .0, c.0 .1))
            .collect();
        edge.sort_unstable();
        edge.get(edge.len() / 2)
            .copied()
            .unwrap_or(args.ground_level)
    } else {
        args.ground_level
    };

    let column = |d: f64| -> i32 {
        match kind {
            PyramidKind::Stepped(tiers) if !ruined => {
                let t = tiers as f64;
                let tier = ((d / (half / t)).floor() + 1.0).min(t);
                (tier * top / t).round() as i32
            }
            _ => (((d + 0.5) * tan).floor() as i32).min(top_i),
        }
    };
    let heights: std::collections::HashMap<(i32, i32), i32> =
        cells.iter().map(|c| (c.0, column(c.1))).collect();
    let height_at = |x: i32, z: i32| heights.get(&(x, z)).copied().unwrap_or(0);
    // Khafre's casing: the top third, its lower edge ragged where stones were stripped.
    let cased = |x: i32, z: i32, y: i32| {
        kind == PyramidKind::Khafre
            && y - base_y >= (0.70 * top) as i32 + (pyramid_hash(x, 0, z) % 7) as i32 - 3
    };

    for &((x, z), _, (_, nz)) in &cells {
        let h = height_at(x, z);
        if h <= 0 {
            continue;
        }
        let ground = if args.terrain() {
            editor.get_ground_level(x, z).min(base_y)
        } else {
            base_y
        };
        for y in ground + 1..=base_y + h {
            let rel = y - base_y;
            let block = if ruined {
                if pyramid_hash(x, y, z).is_multiple_of(4) {
                    CUT_SANDSTONE
                } else {
                    SANDSTONE
                }
            } else if cased(x, z, y) {
                SMOOTH_SANDSTONE
            } else if kind == PyramidKind::Menkaure
                && rel <= 8
                && (nz < -0.7 || pyramid_hash(x / 4, 0, z / 4) % 5 < 2)
            {
                GRANITE
            } else {
                core_block(x, y, z)
            };
            editor.set_block_absolute(block, x, y, z, Some(PYRAMID_GROUND), None);
        }
        // Weathered step edges: the odd block gone where a step is exposed.
        let exposed = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|&(dx, dz)| height_at(x + dx, z + dz) < h);
        if exposed
            && !ruined
            && !cased(x, z, base_y + h)
            && h < top_i
            && pyramid_hash(x, h, z) % 100 < 3
        {
            editor.set_block_absolute(AIR, x, base_y + h, z, None, Some(&[]));
        }
    }

    // Khafre's cap reads smooth: a stair on each step against the riser above it.
    if kind == PyramidKind::Khafre && !ruined {
        for &((x, z), _, _) in &cells {
            let h = height_at(x, z);
            let y = base_y + h + 1;
            if !cased(x, z, y) {
                continue;
            }
            let up = [
                ((0, -1), StairFacing::North),
                ((0, 1), StairFacing::South),
                ((1, 0), StairFacing::East),
                ((-1, 0), StairFacing::West),
            ]
            .into_iter()
            .filter(|&((dx, dz), _)| height_at(x + dx, z + dz) > h)
            .max_by_key(|&((dx, dz), _)| height_at(x + dx, z + dz));
            if let Some((_, facing)) = up {
                editor.set_block_with_properties_absolute(
                    create_stair_with_properties(
                        SMOOTH_SANDSTONE_STAIRS,
                        facing,
                        StairShape::Straight,
                    ),
                    x,
                    y,
                    z,
                    Some(&[AIR]),
                    None,
                );
            }
        }
    }

    if ruined {
        return;
    }
    // The north face's features, by the cell of the outline's middle on that side.
    let cx = (cells.iter().map(|c| c.0 .0).min().unwrap()
        + cells.iter().map(|c| c.0 .0).max().unwrap())
        / 2;
    let north_face = |x: i32, rel: i32| -> Option<i32> {
        // The northmost cell of column x that reaches row `rel`: the face there.
        cells
            .iter()
            .filter(|c| c.0 .0 == x && height_at(c.0 .0, c.0 .1) >= rel)
            .map(|c| c.0 .1)
            .min()
    };
    let carve = |editor: &mut WorldEditor, x0: i32, rel: i32, w: i32, hgt: i32, depth: i32| {
        for x in x0..x0 + w {
            let Some(z0) = north_face(x, rel) else {
                continue;
            };
            for z in z0..z0 + depth {
                for y in rel..rel + hgt {
                    editor.set_block_absolute(AIR, x, base_y + y, z, None, Some(&[]));
                }
            }
        }
    };
    let s = args.scale;
    let m = |v: f64| (v * s).round() as i32;
    match kind {
        PyramidKind::Khufu => {
            // The entrance, east of the axis and high up.
            carve(editor, cx + m(8.0), m(17.0), 2, 2, 6);
            // The robbers' tunnel, lower and nearer the axis.
            carve(editor, cx - 1, m(7.0), 2, 2, 8);
            // Gill's mast marks the lost apex over the platform.
            let rise = (m(146.6) - top_i).clamp(3, 12);
            let cz = (cells.iter().map(|c| c.0 .1).min().unwrap()
                + cells.iter().map(|c| c.0 .1).max().unwrap())
                / 2;
            for y in 1..=rise {
                editor.set_block_absolute(
                    SPRUCE_FENCE,
                    cx,
                    base_y + top_i + y,
                    cz,
                    Some(&[AIR]),
                    None,
                );
            }
            // The last casing stones along the north foot.
            for c in cells.iter().filter(|c| c.1 < 1.0 && c.2 .1 < -0.7) {
                editor.set_block_absolute(
                    SMOOTH_SANDSTONE,
                    c.0 .0,
                    base_y + 1,
                    c.0 .1,
                    None,
                    Some(&[]),
                );
            }
        }
        PyramidKind::Khafre => {
            carve(editor, cx + m(12.0), m(11.5), 2, 2, 6);
            carve(editor, cx + m(12.0), 1, 2, 2, 6);
        }
        PyramidKind::Menkaure => {
            let ey = m(4.0);
            for x in cx - 3..cx + 5 {
                for y in 1..=ey + 4 {
                    if let Some(z) = north_face(x, y) {
                        editor.set_block_absolute(
                            POLISHED_GRANITE,
                            x,
                            base_y + y,
                            z,
                            Some(&[GRANITE]),
                            None,
                        );
                    }
                }
            }
            carve(editor, cx, ey, 2, 2, 6);
            // The breach of 1196, a gash up the north face.
            for x in cx - 3..cx + 3 {
                for y in m(20.0)..m(40.0).min(top_i - 2) {
                    if let Some(z) = north_face(x, y) {
                        for z in z..z + 2 {
                            editor.set_block_absolute(AIR, x, base_y + y, z, None, Some(&[]));
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod pyramid_tests {
    use super::*;

    #[test]
    fn the_outline_distance_points_outward() {
        let ring = [
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0),
            (0.0, 0.0),
        ];
        let (d, n) = edge_distance(&ring, 5, 0);
        assert!((d - 0.5).abs() < 1e-9);
        assert!(n.1 < -0.9, "north edge faces -z: {n:?}");
        let (d, n) = edge_distance(&ring, 9, 5);
        assert!((d - 0.5).abs() < 1e-9 && n.0 > 0.9);
    }

    #[test]
    fn giza_takes_its_true_slopes() {
        let tags =
            |q: &str| std::collections::HashMap::from([("wikidata".to_string(), q.to_string())]);
        let (k, s) = pyramid_kind(&tags("Q37200"));
        assert_eq!(k, PyramidKind::Khufu);
        // 115 m half-side at 14:11 reaches about 146 m, the original height.
        assert!((115.0 * s.unwrap() - 146.4).abs() < 1.0);
        assert_eq!(pyramid_kind(&tags("Q25389709")).0, PyramidKind::Stepped(4));
        assert_eq!(pyramid_kind(&tags("Q1")).0, PyramidKind::Plain);
    }
}
