//! Processing of power infrastructure elements.
//!
//! This module handles power-related OSM elements including:
//! - `power=tower` - Large electricity pylons
//! - `power=pole` - Smaller wooden/concrete poles
//! - `power=line` - Power lines connecting towers/poles

use crate::block_definitions::*;
use crate::bresenham::bresenham_line;
use crate::element_processing::bridges::BridgeSurfaceMap;
use crate::element_processing::railways::join_wire;
use crate::floodfill_cache::{CoordinateBitmap, FloodFillCache};
use crate::osm_parser::{ProcessedElement, ProcessedNode, ProcessedWay};
use crate::world_editor::{min_y, world_max_y, WorldEditor};
use itertools::Itertools;
use std::collections::HashMap;
use std::time::Duration;

/// True for wind generators the freestanding turbine schematic misrepresents:
/// mounted on a structure or micro scale, like the rooftop units on the Eiffel Tower.
fn is_mounted_or_micro_turbine(tags: &HashMap<String, String>) -> bool {
    let positive_number = |key: &str| {
        tags.get(key)
            .and_then(|v| v.trim_end_matches('m').trim().parse::<f64>().ok())
            .is_some_and(|v| v > 0.0)
    };
    if positive_number("min_height") || positive_number("level") {
        return true;
    }
    if tags
        .get("location")
        .is_some_and(|l| l == "roof" || l == "rooftop")
    {
        return true;
    }
    // Vertical axis turbines are small urban units, not the classic three blade tower
    if tags
        .get("generator:type")
        .is_some_and(|t| t == "vertical_axis")
    {
        return true;
    }
    tags.get("rotor:diameter")
        .and_then(|v| v.trim_end_matches('m').trim().parse::<f64>().ok())
        .is_some_and(|d| d < 10.0)
}

/// Generate power infrastructure from way elements (power lines)
pub fn generate_power(
    editor: &mut WorldEditor,
    element: &ProcessedElement,
    building_footprints: &CoordinateBitmap,
    flood_fill_cache: &FloodFillCache,
    bridges: &BridgeSurfaceMap,
    timeout: Option<&Duration>,
) {
    // Skip if 'layer' or 'level' is negative in the tags
    if let Some(layer) = element.tags().get("layer") {
        if layer.parse::<i32>().unwrap_or(0) < 0 {
            return;
        }
    }

    if let Some(level) = element.tags().get("level") {
        if level.parse::<i32>().unwrap_or(0) < 0 {
            return;
        }
    }

    // Skip underground power infrastructure
    if element
        .tags()
        .get("location")
        .map(|v| v == "underground" || v == "underwater")
        .unwrap_or(false)
    {
        return;
    }
    if element
        .tags()
        .get("tunnel")
        .map(|v| v == "yes")
        .unwrap_or(false)
    {
        return;
    }

    if let Some(power_type) = element.tags().get("power") {
        match power_type.as_str() {
            "line" | "minor_line" => {
                if let ProcessedElement::Way(way) = element {
                    generate_power_line(editor, way, bridges);
                }
            }
            "tower" => generate_power_tower(editor, element),
            "pole" => generate_power_pole(editor, element),
            "generator" => generate_generator(
                editor,
                element,
                building_footprints,
                flood_fill_cache,
                timeout,
            ),
            _ => {}
        }
    }
}

/// Place a wind turbine or solar farm depending on generator:source.
fn generate_generator(
    editor: &mut WorldEditor,
    element: &ProcessedElement,
    building_footprints: &CoordinateBitmap,
    flood_fill_cache: &FloodFillCache,
    timeout: Option<&Duration>,
) {
    match element.tags().get("generator:source").map(|s| s.as_str()) {
        Some("wind") => {
            if is_mounted_or_micro_turbine(element.tags()) {
                return;
            }
            let (mut sx, mut sz, mut n) = (0i64, 0i64, 0i64);
            for node in element.nodes() {
                sx += node.x as i64;
                sz += node.z as i64;
                n += 1;
            }
            if n == 0 {
                return;
            }
            crate::structures::windturbine::place(editor, (sx / n) as i32, (sz / n) as i32);
        }
        Some("solar") => {
            if let ProcessedElement::Way(way) = element {
                generate_solar_farm(editor, way, building_footprints, flood_fill_cache, timeout);
            }
        }
        _ => {}
    }
}

/// Minimum filled cells before a solar way is rendered as a panel farm.
const SOLAR_FARM_MIN_CELLS: usize = 60;

fn on_roof(tags: &HashMap<String, String>) -> bool {
    matches!(
        tags.get("location").map(String::as_str),
        Some("roof" | "rooftop")
    )
}

/// Shared by the roof index and the power pass. Exclude solar thermal collectors.
pub(crate) fn rooftop_solar(tags: &HashMap<String, String>) -> bool {
    tags.get("power").is_some_and(|p| p == "generator")
        && tags.get("generator:source").is_some_and(|s| s == "solar")
        && on_roof(tags)
        && tags
            .get("generator:method")
            .is_none_or(|m| m == "photovoltaic")
        && !tags.contains_key("generator:output:heat")
}

/// Fit short rows to the mapped area, using passive slabs rather than adding
/// hundreds of ticking daylight detectors to a single roof.
fn place_rooftop_solar(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    footprints: &CoordinateBitmap,
    cells: &[(i32, i32)],
    (y, membrane): (i32, Block),
) {
    let ceiling = world_max_y();
    if cells.is_empty() || y < min_y() || y >= ceiling {
        return;
    }

    let (x0, x1) = cells.iter().map(|p| p.0).minmax().into_option().unwrap();
    let (z0, z1) = cells.iter().map(|p| p.1).minmax().into_option().unwrap();
    let (dx, dz) = (
        u64::from(x1.abs_diff(x0)) + 1,
        u64::from(z1.abs_diff(z0)) + 1,
    );
    let (width, depth) = (dx.max(dz), dx.min(dz));
    // Break runs after eight slabs and space the rows evenly with maintenance
    // gaps. At 1:1, cap the layout at one slab per mapped module. Clipping and
    // obstructions leave holes rather than moving panels outside the array.
    let modules = way
        .tags
        .get("generator:solar:modules")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|&n| n > 0)
        .map_or(u64::MAX, |n| {
            (f64::from(n) * editor.scale().max(1.0).powi(2)).round() as u64
        });
    let columns = width - width / 9;
    let rows = (depth - depth / 3).min(modules.div_ceil(columns));
    let row_at = |v| (v * rows + depth / 2) / depth;

    for &(x, z) in cells {
        let (u, v) = (u64::from(x.abs_diff(x0)), u64::from(z.abs_diff(z0)));
        let (u, v) = if dx >= dz { (u, v) } else { (v, u) };
        let row = row_at(v);
        if u % 9 == 8 || row == row_at(v + 1) || row * columns + (u - u / 9) >= modules {
            continue;
        }
        if footprints.contains(x, z)
            && editor.get_block_absolute(x, y, z) == Some(membrane)
            && editor.highest_block_between(x, z, y + 1, ceiling).is_none()
        {
            editor.set_block_absolute(POLISHED_BLACKSTONE_SLAB, x, y + 1, z, None, None);
        }
    }
}

/// Solar farm: panel rows along the longer axis with gravel paths; rooftop cells are skipped.
fn generate_solar_farm(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    building_footprints: &CoordinateBitmap,
    flood_fill_cache: &FloodFillCache,
    timeout: Option<&Duration>,
) {
    if on_roof(&way.tags) {
        // Never fall back to a ground farm if the roof is absent or pitched.
        if !rooftop_solar(&way.tags) {
            return;
        }
        if let Some(roof) = editor.mapped_roofs.solar_surface(way.id) {
            let cells = flood_fill_cache.get_or_compute(way, timeout);
            place_rooftop_solar(editor, way, building_footprints, &cells, roof);
        }
        return;
    }
    let cells = flood_fill_cache.get_or_compute(way, timeout);
    if cells.len() < SOLAR_FARM_MIN_CELLS {
        return;
    }

    let (min_x, max_x) = cells
        .iter()
        .fold((i32::MAX, i32::MIN), |(lo, hi), &(x, _)| {
            (lo.min(x), hi.max(x))
        });
    let (min_z, max_z) = cells
        .iter()
        .fold((i32::MAX, i32::MIN), |(lo, hi), &(_, z)| {
            (lo.min(z), hi.max(z))
        });
    let rows_along_x = (max_x - min_x) >= (max_z - min_z);

    for &(x, z) in cells.iter() {
        if building_footprints.contains(x, z) || editor.is_lc_water(x, z) {
            continue;
        }
        let lane = if rows_along_x {
            (z - min_z).rem_euclid(4)
        } else {
            (x - min_x).rem_euclid(4)
        };
        if lane < 3 {
            editor.set_block(DAYLIGHT_DETECTOR, x, 1, z, None, None);
        } else {
            editor.set_block(GRAVEL, x, 0, z, None, None);
        }
    }
}

/// Generate power infrastructure from node elements
pub fn generate_power_nodes(editor: &mut WorldEditor, node: &ProcessedNode) {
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

    // Skip underground power infrastructure
    if node
        .tags
        .get("location")
        .map(|v| v == "underground" || v == "underwater")
        .unwrap_or(false)
    {
        return;
    }
    if node.tags.get("tunnel").map(|v| v == "yes").unwrap_or(false) {
        return;
    }

    if let Some(power_type) = node.tags.get("power") {
        match power_type.as_str() {
            "tower" => generate_power_tower_from_node(editor, node),
            "pole" => generate_power_pole_from_node(editor, node),
            "generator"
                if node.tags.get("generator:source").map(|s| s.as_str()) == Some("wind")
                    && !is_mounted_or_micro_turbine(&node.tags) =>
            {
                crate::structures::windturbine::place(editor, node.x, node.z);
            }
            _ => {}
        }
    }
}

/// How far a tower's arms reach out from its centre, and how far under its top they run.
const TOWER_ARM: i32 = 5;
const TOWER_ARM_DROP: i32 = 4;

/// A tower's height above its foot, from its tags.
fn tower_height(tags: &HashMap<String, String>) -> i32 {
    tags.get("height")
        .and_then(|h| h.parse::<i32>().ok())
        .unwrap_or(25)
        .clamp(15, 40)
}

/// A pole's height above its foot, from its tags; its crossarm sits on top.
fn pole_height(tags: &HashMap<String, String>) -> i32 {
    tags.get("height")
        .and_then(|h| h.parse::<i32>().ok())
        .unwrap_or(10)
        .clamp(6, 15)
}

/// How far a pole's crossarm reaches either side of it, to the insulators at its ends.
const POLE_ARM: i32 = 2;

/// Where a line's wires meet a support: how high over its foot, how far either side of
/// the middle wire the outer two of a 3-phase bundle hang, and whether it is a tower,
/// which always carries the bundle.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mount {
    height: i32,
    spread: i32,
    tower: bool,
}

/// The mount of a pole (on its crossarm) or a tower (just under the insulators hanging
/// from its arms), or None for a node that is neither.
fn support_mount(tags: &HashMap<String, String>) -> Option<Mount> {
    match tags.get("power").map(String::as_str) {
        Some("pole") => Some(Mount {
            height: pole_height(tags),
            spread: POLE_ARM,
            tower: false,
        }),
        Some("tower") => Some(Mount {
            height: tower_height(tags) - TOWER_ARM_DROP - 2,
            spread: TOWER_ARM,
            tower: true,
        }),
        _ => None,
    }
}

/// Generate a high-voltage transmission tower (pylon) from a ProcessedElement
fn generate_power_tower(editor: &mut WorldEditor, element: &ProcessedElement) {
    let Some(first_node) = element.nodes().next() else {
        return;
    };
    let height = tower_height(element.tags());
    generate_power_tower_impl(editor, first_node.x, first_node.z, height);
}

/// Generate a high-voltage transmission tower (pylon) from a ProcessedNode
fn generate_power_tower_from_node(editor: &mut WorldEditor, node: &ProcessedNode) {
    generate_power_tower_impl(editor, node.x, node.z, tower_height(&node.tags));
}

/// Generate a high-voltage transmission tower (pylon)
///
/// Creates a realistic lattice tower structure using iron bars and iron blocks.
/// The design is a tapered lattice tower with cross-bracing and insulators.
fn generate_power_tower_impl(editor: &mut WorldEditor, x: i32, z: i32, height: i32) {
    // Tower design constants
    let base_width = 3; // Half-width at base (so 7x7 footprint)
    let top_width = 1; // Half-width at top (so 3x3)
    let arm_height = height - TOWER_ARM_DROP; // Height where arms extend
    let arm_length = TOWER_ARM; // How far arms extend horizontally
                                // The whole frame stands on the ground at its centre, so arms and insulators stay level
                                // with the wires on a slope.
    let base = editor.get_ground_level(x, z);

    // Build the four corner legs with tapering
    for y in 1..=height {
        // Calculate taper: legs get closer together as we go up
        let progress = y as f32 / height as f32;
        let current_width = base_width - ((base_width - top_width) as f32 * progress) as i32;

        // Four corner positions
        let corners = [
            (x - current_width, z - current_width),
            (x + current_width, z - current_width),
            (x - current_width, z + current_width),
            (x + current_width, z + current_width),
        ];

        for (cx, cz) in corners {
            editor.set_block_absolute(IRON_BLOCK, cx, base + y, cz, None, None);
        }

        // Add horizontal cross-bracing every 5 blocks
        if y % 5 == 0 && y < height - 2 {
            // Connect corners horizontally
            for dx in -current_width..=current_width {
                editor.set_block_absolute(
                    IRON_BLOCK,
                    x + dx,
                    base + y,
                    z - current_width,
                    None,
                    None,
                );
                editor.set_block_absolute(
                    IRON_BLOCK,
                    x + dx,
                    base + y,
                    z + current_width,
                    None,
                    None,
                );
            }
            for dz in -current_width..=current_width {
                editor.set_block_absolute(
                    IRON_BLOCK,
                    x - current_width,
                    base + y,
                    z + dz,
                    None,
                    None,
                );
                editor.set_block_absolute(
                    IRON_BLOCK,
                    x + current_width,
                    base + y,
                    z + dz,
                    None,
                    None,
                );
            }
        }

        // Add diagonal bracing between cross-brace levels
        if y % 5 >= 1 && y % 5 <= 4 && y > 1 && y < height - 2 {
            let prev_width = base_width
                - ((base_width - top_width) as f32 * ((y - 1) as f32 / height as f32)) as i32;

            // Only add center vertical support if the width changed
            if current_width != prev_width || y % 5 == 2 {
                editor.set_block_absolute(IRON_BARS, x, base + y, z, None, None);
            }
        }
    }

    // Create the cross-arms at arm_height for holding power lines
    // These extend outward in two directions (perpendicular to typical line direction)
    for arm_offset in [-arm_length, arm_length] {
        // Main arm beam (iron blocks for strength)
        for dx in 0..=arm_length {
            let arm_x = if arm_offset < 0 { x - dx } else { x + dx };
            editor.set_block_absolute(IRON_BLOCK, arm_x, base + arm_height, z, None, None);
            // Add second arm perpendicular
            editor.set_block_absolute(
                IRON_BLOCK,
                x,
                base + arm_height,
                z + if arm_offset < 0 { -dx } else { dx },
                None,
                None,
            );
        }

        // Insulators hanging from arm ends (end rods to simulate ceramic insulators)
        let end_x = if arm_offset < 0 {
            x - arm_length
        } else {
            x + arm_length
        };
        editor.set_block_absolute(END_ROD, end_x, base + arm_height - 1, z, None, None);
        editor.set_block_absolute(
            END_ROD,
            x,
            base + arm_height - 1,
            z + arm_offset,
            None,
            None,
        );
    }

    // Add a second, smaller arm set lower for additional circuits
    let lower_arm_height = arm_height - 6;
    if lower_arm_height > 5 {
        let lower_arm_length = arm_length - 1;
        for arm_offset in [-lower_arm_length, lower_arm_length] {
            for dx in 0..=lower_arm_length {
                let arm_x = if arm_offset < 0 { x - dx } else { x + dx };
                editor.set_block_absolute(
                    IRON_BLOCK,
                    arm_x,
                    base + lower_arm_height,
                    z,
                    None,
                    None,
                );
            }
            let end_x = if arm_offset < 0 {
                x - lower_arm_length
            } else {
                x + lower_arm_length
            };
            editor.set_block_absolute(END_ROD, end_x, base + lower_arm_height - 1, z, None, None);
        }
    }

    // Top finial/lightning rod
    editor.set_block_absolute(IRON_BLOCK, x, base + height, z, None, None);
    editor.set_block_absolute(LIGHTNING_ROD, x, base + height + 1, z, None, None);

    // Legs reach down to ground lower than the centre's.
    for (cx, cz) in [
        (x - base_width, z - base_width),
        (x + base_width, z - base_width),
        (x - base_width, z + base_width),
        (x + base_width, z + base_width),
    ] {
        for y in editor.get_ground_level(cx, cz) + 1..=base {
            editor.set_block_absolute(IRON_BLOCK, cx, y, cz, None, None);
        }
    }

    // Concrete foundation at base
    for dx in -3..=3 {
        for dz in -3..=3 {
            editor.set_block(GRAY_CONCRETE, x + dx, 0, z + dz, None, None);
        }
    }
}

/// Generate a wooden/concrete power pole from a ProcessedElement
fn generate_power_pole(editor: &mut WorldEditor, element: &ProcessedElement) {
    let Some(first_node) = element.nodes().next() else {
        return;
    };
    let height = pole_height(element.tags());
    let pole_material = element
        .tags()
        .get("material")
        .map(|m| m.as_str())
        .unwrap_or("wood");
    generate_power_pole_impl(editor, first_node.x, first_node.z, height, pole_material);
}

/// Generate a wooden/concrete power pole from a ProcessedNode
fn generate_power_pole_from_node(editor: &mut WorldEditor, node: &ProcessedNode) {
    let height = pole_height(&node.tags);
    let pole_material = node
        .tags
        .get("material")
        .map(|m| m.as_str())
        .unwrap_or("wood");
    generate_power_pole_impl(editor, node.x, node.z, height, pole_material);
}

/// Generate a wooden/concrete power pole
///
/// Creates a simpler single-pole structure for lower voltage distribution lines.
fn generate_power_pole_impl(
    editor: &mut WorldEditor,
    x: i32,
    z: i32,
    height: i32,
    pole_material: &str,
) {
    let pole_block = match pole_material {
        "concrete" => LIGHT_GRAY_CONCRETE,
        "steel" | "metal" => IRON_BLOCK,
        _ => OAK_LOG, // Default to wood
    };

    // Build the main pole
    for y in 1..=height {
        editor.set_block(pole_block, x, y, z, None, None);
    }

    // Cross-arm at top (perpendicular beam for wires), level with the pole's top however
    // the ground under its ends falls.
    let top = editor.get_ground_level(x, z) + height;
    place_crossarm(editor, x, top, z, (1, 0));
    editor.set_block_absolute(END_ROD, x, top + 1, z, None, None); // Center insulator
}

/// A crossarm through a pole's top block at (x, top, z), its fences joined into one bar with
/// the pole, and an insulator on each end; `(ux, uz)` is the way it runs.
fn place_crossarm(editor: &mut WorldEditor, x: i32, top: i32, z: i32, (ux, uz): (i32, i32)) {
    for side in [-1, 1] {
        for step in 1..=POLE_ARM {
            let (ax, az) = (x + ux * side * step, z + uz * side * step);
            crate::element_processing::connected_blocks::place_connected(
                editor, OAK_FENCE, ax, top, az,
            );
        }
        let (ex, ez) = (x + ux * side * POLE_ARM, z + uz * side * POLE_ARM);
        editor.set_block_absolute(END_ROD, ex, top + 1, ez, None, None);
    }
}

/// Lowest a wire hangs over the ground or a bridge deck, in blocks: on poles, and in a high
/// voltage bundle. Lower supports hold their wires as high as they can.
const POLE_CLEARANCE: i32 = 6;
const TOWER_CLEARANCE: i32 = 8;
/// How far under a bridge deck a line has to run to pass below it.
const DECK_ROOM: i32 = 4;

/// The height of a wire at each step between two supports, sagging by up to `max_sag` but
/// nowhere under `need` between them. A span with less room is strung tighter; where even a
/// straight one would touch, it runs taut over what is in its way.
fn wire_heights(start_y: i32, end_y: i32, max_sag: i32, need: &[i32]) -> Vec<i32> {
    let last = need.len().saturating_sub(1).max(1);
    let rise = f64::from(end_y - start_y);
    let hung = |sag: i32| -> Vec<i32> {
        (0..need.len())
            .map(|i| {
                let t = i as f64 / last as f64;
                let line = (f64::from(start_y) + rise * t).round() as i32;
                line - (4.0 * f64::from(sag) * t * (1.0 - t)) as i32
            })
            .collect()
    };
    let between = 1..last;
    for sag in (0..=max_sag).rev() {
        let wire = hung(sag);
        if between.clone().all(|i| wire[i] >= need[i]) {
            return wire;
        }
    }
    // The upper hull of the supports and of all that stands over the line between them.
    let mut hull: Vec<(i64, i64)> = vec![(0, i64::from(start_y))];
    let straight = hung(0);
    let over = between.filter(|&i| need[i] > straight[i]);
    let points = over.map(|i| (i as i64, i64::from(need[i])));
    for p in points.chain([(last as i64, i64::from(end_y))]) {
        while let [.., a, b] = hull[..] {
            if (b.0 - a.0) * (p.1 - a.1) < (b.1 - a.1) * (p.0 - a.0) {
                break;
            }
            hull.pop();
        }
        hull.push(p);
    }
    let mut wire = Vec::with_capacity(need.len());
    for pair in hull.windows(2) {
        let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
        let slope = (y1 - y0) as f64 / (x1 - x0) as f64;
        // Rounded up, to stay clear of what it runs over.
        wire.extend((x0..x1).map(|x| (y0 as f64 + slope * (x - x0) as f64 - 1e-9).ceil() as i32));
    }
    wire.push(end_y);
    wire
}

/// [`wire_heights`] among the bridge decks over each step: under a deck with `DECK_ROOM` to
/// spare or else `clearance` over it, the same way all across it.
fn string_wire(
    start_y: i32,
    end_y: i32,
    max_sag: i32,
    mut need: Vec<i32>,
    decks: &[Vec<i32>],
    clearance: i32,
) -> Vec<i32> {
    loop {
        let wire = wire_heights(start_y, end_y, max_sag, &need);
        let last = wire.len() - 1;
        let hit = (1..last).find_map(|i| {
            let near = |d: &&i32| wire[i] > **d - DECK_ROOM && wire[i] < **d + clearance;
            decks[i].iter().find(near).map(|&d| (i, d))
        });
        let Some((at, deck)) = hit else {
            return wire;
        };
        // Over this deck from here to both its edges, however it slopes.
        need[at] = need[at].max(deck + clearance);
        for step in [-1, 1] {
            let (mut i, mut y) = (at as i32 + step, deck);
            while let Some(&d) = usize::try_from(i)
                .ok()
                .and_then(|i| decks.get(i))
                .and_then(|all| all.iter().find(|d| (**d - y).abs() <= 2))
            {
                need[i as usize] = need[i as usize].max(d + clearance);
                (i, y) = (i + step, d);
            }
        }
    }
}

/// Generate power lines connecting towers/poles
///
/// Creates a catenary-like curve (simplified) between nodes to simulate
/// the natural sag of power cables.
fn generate_power_line(editor: &mut WorldEditor, way: &ProcessedWay, bridges: &BridgeSurfaceMap) {
    if way.nodes.len() < 2 {
        return;
    }

    // Determine line height based on voltage (higher voltage = taller structures)
    let base_height = way
        .tags
        .get("voltage")
        .and_then(|v| v.parse::<i32>().ok())
        .map(|voltage| {
            if voltage >= 220000 {
                22 // High voltage transmission
            } else if voltage >= 110000 {
                18
            } else if voltage >= 33000 {
                14
            } else {
                10 // Distribution lines
            }
        })
        .unwrap_or(15);

    // Wires meet each pole or tower where it holds them; a node that is neither takes the
    // line's first support, or the height its voltage suggests.
    let line_mount = way
        .nodes
        .iter()
        .find_map(|n| support_mount(&n.tags))
        .unwrap_or(Mount {
            height: base_height,
            spread: 1,
            tower: false,
        });
    let mount = |n: &ProcessedNode| support_mount(&n.tags).unwrap_or(line_mount);

    for i in 1..way.nodes.len() {
        let start = &way.nodes[i - 1];
        let end = &way.nodes[i];
        let (start_mount, end_mount) = (mount(start), mount(end));
        // The 3-phase bundle: high voltage, or a span to or from a tower.
        let three_phase = base_height >= 18 || start_mount.tower || end_mount.tower;

        let dx = (end.x - start.x) as f64;
        let dz = (end.z - start.z) as f64;
        let distance = (dx * dx + dz * dz).sqrt();
        let max_sag = (distance / 15.0).clamp(1.0, 6.0) as i32;
        let chain_block = if dx.abs() >= dz.abs() {
            CHAIN_X
        } else {
            CHAIN_Z
        };

        // Absolute wire height at each support, so the span hangs straight between
        // them instead of following the ground under it.
        let start_y = editor.get_ground_level(start.x, start.z) + start_mount.height;
        let end_y = editor.get_ground_level(end.x, end.z) + end_mount.height;

        // Perpendicular unit of the bundle's outer wires.
        let side: (i32, i32) = if dx.abs() >= dz.abs() { (0, 1) } else { (1, 0) };
        // A pole's crossarm runs along x: a bundle running along x gets an arm across it, on
        // a pole that was built, poles coming before their lines.
        if three_phase && side == (0, 1) {
            for (node, m) in [(start, start_mount), (end, end_mount)] {
                let top = editor.get_ground_level(node.x, node.z) + m.height;
                let is_pole = support_mount(&node.tags).is_some_and(|s| !s.tower)
                    && editor.check_for_block_absolute(
                        node.x,
                        top,
                        node.z,
                        Some(&[OAK_LOG, LIGHT_GRAY_CONCRETE, IRON_BLOCK]),
                        None,
                    );
                if is_pole {
                    place_crossarm(editor, node.x, top, node.z, (0, 1));
                }
            }
        }

        let line_points = bresenham_line(start.x, 0, start.z, end.x, 0, end.z);
        let denom = (line_points.len().saturating_sub(1)).max(1) as f64;
        // The cells of the wires at each step: the middle one, and the outer two of a bundle.
        let cells: Vec<Vec<(i32, i32)>> = line_points
            .iter()
            .enumerate()
            .map(|(idx, &(lx, _, lz))| {
                if !three_phase {
                    return vec![(lx, lz)];
                }
                let t = idx as f64 / denom;
                let spread = (f64::from(start_mount.spread)
                    + f64::from(end_mount.spread - start_mount.spread) * t)
                    .round() as i32;
                let (ox, oz) = (side.0 * spread, side.1 * spread);
                vec![(lx, lz), (lx + ox, lz + oz), (lx - ox, lz - oz)]
            })
            .collect();
        let clearance = if three_phase {
            TOWER_CLEARANCE
        } else {
            POLE_CLEARANCE
        }
        .min(start_mount.height.min(end_mount.height) - 1);
        // Clear the highest ground under the whole coplanar bundle. The terrain's own level: a
        // road's is known only to the tiles that draw it, and all of them string this span.
        let level = |x: i32, z: i32| {
            editor
                .terrain_level(x, z)
                .unwrap_or_else(|| editor.get_ground_level(x, z))
        };
        let need: Vec<i32> = cells
            .iter()
            .map(|b| b.iter().map(|&(x, z)| level(x, z)).max().unwrap_or(start_y) + clearance)
            .collect();
        let decks: Vec<Vec<i32>> = cells
            .iter()
            .map(|bundle| {
                let over = |&(x, z): &(i32, i32)| {
                    let (low, high) = bridges.lane_span_at(x, z).unzip();
                    [
                        low,
                        high,
                        bridges.deck_y_at(x, z),
                        bridges.rail_deck_at(x, z),
                    ]
                };
                let mut all: Vec<i32> = bundle.iter().flat_map(over).flatten().collect();
                all.sort_unstable();
                all.dedup();
                all
            })
            .collect();
        let wire = string_wire(start_y, end_y, max_sag, need, &decks, clearance);
        // Each conductor's last cell, so it stays one piece over a step or a corner.
        let mut prev: [Option<(i32, i32, i32)>; 3] = [None; 3];
        for (bundle, y) in cells.iter().zip(wire) {
            for (&(x, z), prev) in bundle.iter().zip(&mut prev) {
                editor.set_block_absolute(chain_block, x, y, z, None, None);
                if let Some(p) = *prev {
                    join_wire(editor, p, (x, y, z));
                }
                *prev = Some((x, y, z));
            }
        }
    }
}

#[cfg(test)]
mod solar_tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_test_support::{
        bitmap_with_rect, count_blocks, rect_way, test_editor,
    };
    use crate::element_processing::rooftops::{mapped_center, MappedRoofs, RoofMembrane};

    const ARRAY: &[(&str, &str)] = &[
        ("power", "generator"),
        ("generator:source", "solar"),
        ("location", "roof"),
    ];

    fn generate(
        editor: &mut WorldEditor,
        way: ProcessedWay,
        footprints: &CoordinateBitmap,
        deck: bool,
    ) {
        let center = mapped_center(&way).unwrap();
        let element = ProcessedElement::Way(way);
        editor.mapped_roofs = MappedRoofs::collect(std::slice::from_ref(&element));
        if deck {
            editor
                .mapped_roofs
                .record(&[center], 8, RoofMembrane::uniform(STONE));
        }
        generate_power(
            editor,
            &element,
            footprints,
            &FloodFillCache::new(),
            &BridgeSurfaceMap::empty(),
            None,
        );
    }

    // Swindon supermarket, way 1278117709. The mapped area has room for
    // 216 modules with maintenance gaps in both directions.
    #[test]
    fn mapped_rows_honor_the_count_and_rotate_with_the_footprint() {
        let bounds = XZBBox::rect_from_xz_lengths(48.0, 48.0).unwrap();
        let footprints = bitmap_with_rect(&bounds, 6, 6, 42, 42);
        for (x1, z1) in [(37, 25), (25, 37)] {
            let mut editor = test_editor(&bounds);
            for x in 6..=42 {
                for z in 6..=42 {
                    editor.set_block_absolute(STONE, x, 8, z, None, None);
                }
            }
            let mut way = rect_way(1, 10, 10, x1, z1, ARRAY);
            way.tags
                .insert("generator:solar:modules".into(), "216".into());
            generate(&mut editor, way, &footprints, true);
            let panels = &[POLISHED_BLACKSTONE_SLAB];
            assert_eq!(count_blocks(&editor, 11..x1, 11..z1, 9, panels), 216);
            assert_eq!(count_blocks(&editor, 6..43, 6..43, 9, panels), 216);
            let (xs, zs) = if x1 > z1 {
                (19..20, 11..z1)
            } else {
                (11..x1, 19..20)
            };
            assert_eq!(count_blocks(&editor, xs, zs, 9, panels), 0);
            assert_eq!(
                count_blocks(&editor, 6..43, 6..43, 9, &[DAYLIGHT_DETECTOR]),
                0
            );
        }
    }

    #[test]
    fn even_a_small_array_respects_skylights_plant_and_the_deck_boundary() {
        let bounds = XZBBox::rect_from_xz_lengths(32.0, 32.0).unwrap();
        let mut editor = test_editor(&bounds);
        let footprints = bitmap_with_rect(&bounds, 6, 6, 15, 20);
        for x in 11..=16 {
            let block = if x == 12 { GLASS } else { STONE };
            editor.set_block_absolute(block, x, 8, 11, None, None);
        }
        editor.set_block_absolute(IRON_BLOCK, 13, 9, 11, None, None);
        editor.set_block_absolute(STONE, 14, 14, 11, None, None);
        let way = rect_way(1, 10, 10, 17, 12, ARRAY);
        generate(&mut editor, way, &footprints, true);
        for x in 11..=16 {
            let expected = match x {
                11 | 15 => Some(POLISHED_BLACKSTONE_SLAB),
                13 => Some(IRON_BLOCK),
                _ => None,
            };
            assert_eq!(editor.get_block_absolute(x, 9, 11), expected, "x={x}");
        }
    }

    #[test]
    fn malformed_arrays_never_register_a_deck_or_require_a_fill() {
        let mut open = rect_way(1, -3, -3, 3, 3, ARRAY);
        open.nodes.pop();
        let line = rect_way(2, 0, -3, 0, 3, ARRAY);
        let side = crate::tile::DEFAULT_TILE_SIZE;
        let huge = rect_way(3, -side, -side, side, side, ARRAY);
        for way in [open, line, huge] {
            assert_eq!(mapped_center(&way), None);
            let id = way.id;
            let mut roofs = MappedRoofs::collect(&[ProcessedElement::Way(way)]);
            roofs.record(&[(0, 0)], 8, RoofMembrane::uniform(STONE));
            assert_eq!(roofs.solar_surface(id), None);
        }
    }

    #[test]
    fn missing_and_thermal_roofs_never_become_ground_farms() {
        let bounds = XZBBox::rect_from_xz_lengths(32.0, 32.0).unwrap();
        let mut editor = test_editor(&bounds);
        let empty = CoordinateBitmap::new_empty();
        let mut way = rect_way(1, 6, 6, 22, 22, ARRAY);
        generate(&mut editor, way.clone(), &empty, false);
        way.tags.insert("location".into(), "rooftop".into());
        assert!(rooftop_solar(&way.tags));
        way.tags.insert("generator:method".into(), "thermal".into());
        assert!(!rooftop_solar(&way.tags));
        generate(&mut editor, way.clone(), &empty, true);
        assert_eq!(
            count_blocks(&editor, 6..23, 6..23, 1, &[DAYLIGHT_DETECTOR]),
            0
        );
        assert_eq!(count_blocks(&editor, 6..23, 6..23, 0, &[GRAVEL]), 0);

        way.tags.remove("location");
        way.tags.remove("generator:method");
        generate(&mut editor, way, &empty, false);
        assert!(count_blocks(&editor, 6..23, 6..23, 1, &[DAYLIGHT_DETECTOR]) > 0);
        assert!(count_blocks(&editor, 6..23, 6..23, 0, &[GRAVEL]) > 0);
    }
}

#[cfg(test)]
mod turbine_tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    // The two 3.2m rotors mounted at level 2 of the Eiffel Tower
    #[test]
    fn eiffel_tower_micro_turbines_are_skipped() {
        let t = tags(&[
            ("power", "generator"),
            ("generator:source", "wind"),
            ("generator:type", "vertical_axis"),
            ("min_height", "127"),
            ("level", "2"),
            ("rotor:diameter", "3.2"),
        ]);
        assert!(is_mounted_or_micro_turbine(&t));
    }

    #[test]
    fn freestanding_turbine_is_kept() {
        let t = tags(&[
            ("power", "generator"),
            ("generator:source", "wind"),
            ("height", "150"),
            ("rotor:diameter", "112"),
        ]);
        assert!(!is_mounted_or_micro_turbine(&t));
        assert!(!is_mounted_or_micro_turbine(&tags(&[(
            "generator:source",
            "wind"
        )])));
    }
}

#[cfg(test)]
mod line_tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use std::path::PathBuf;

    fn node(id: u64, x: i32, z: i32, tags: &[(&str, &str)]) -> ProcessedNode {
        ProcessedNode {
            id,
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            x,
            z,
        }
    }

    fn line(nodes: Vec<ProcessedNode>, tags: &[(&str, &str)]) -> ProcessedWay {
        ProcessedWay {
            id: 100,
            nodes,
            tags: tags
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn wire(editor: &WorldEditor, x: i32, y: i32, z: i32) -> bool {
        editor.check_for_block_absolute(x, y, z, Some(&[CHAIN_X, CHAIN_Z]), None)
    }

    // A minor line mapped without a voltage hung four blocks over its poles.
    #[test]
    fn wires_meet_the_crossarm_of_every_pole() {
        let xzbbox = XZBBox::rect_from_xz_lengths(120.0, 100.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        let poles = [
            node(1, 10, 50, &[("power", "pole")]),
            node(2, 50, 50, &[("power", "pole"), ("height", "12")]),
            node(3, 90, 50, &[("power", "pole")]),
        ];
        for p in &poles {
            generate_power_pole_from_node(&mut editor, p);
        }
        generate_power_line(
            &mut editor,
            &line(poles.to_vec(), &[("power", "minor_line")]),
            &BridgeSurfaceMap::empty(),
        );
        for (x, top) in [(10, 10), (50, 12), (90, 10)] {
            assert!(
                editor.check_for_block_absolute(x + 1, top, 50, Some(&[OAK_FENCE]), None),
                "crossarm at x={x}"
            );
            let beside = [x - 3, x + 3].iter().any(|&wx| wire(&editor, wx, top, 50));
            assert!(beside, "no wire at the crossarm of the pole at x={x}");
        }
        assert!(
            !(0..120).any(|x| wire(&editor, x, 15, 50)),
            "wire at the old height"
        );
    }

    // A wire on a diagonal line is one piece: chain blocks that only share an edge do not touch.
    #[test]
    fn a_diagonal_power_line_is_one_piece_of_wire() {
        let xzbbox = XZBBox::rect_from_xz_lengths(120.0, 120.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        generate_power_line(
            &mut editor,
            &line(
                vec![node(1, 10, 10, &[]), node(2, 70, 70, &[])],
                &[("power", "minor_line")],
            ),
            &BridgeSurfaceMap::empty(),
        );
        let mut all: Vec<(i32, i32, i32)> = Vec::new();
        for x in 0..120 {
            for z in 0..120 {
                let chain = |&y: &i32| {
                    let links: &[Block] = &[CHAIN_X, CHAIN_Y, CHAIN_Z];
                    editor.check_for_block_absolute(x, y, z, Some(links), None)
                };
                all.extend((-64..80).filter(chain).map(|y| (x, y, z)));
            }
        }
        assert!(all.len() >= 60, "no wire");
        let mut seen = vec![all[0]];
        let mut next = 0;
        while let Some(&(x, y, z)) = seen.get(next) {
            next += 1;
            for &(a, b, c) in &all {
                if (a - x).abs() + (b - y).abs() + (c - z).abs() == 1 && !seen.contains(&(a, b, c))
                {
                    seen.push((a, b, c));
                }
            }
        }
        assert_eq!(seen.len(), all.len(), "the wire is in pieces");
    }

    // Towers hold the outer wires at their arm ends, just under the insulators.
    #[test]
    fn wires_hang_from_the_insulators_of_every_tower() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 100.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        let towers = [
            node(1, 20, 50, &[("power", "tower")]),
            node(2, 120, 50, &[("power", "tower")]),
        ];
        for t in &towers {
            generate_power_tower_from_node(&mut editor, t);
        }
        generate_power_line(
            &mut editor,
            &line(towers.to_vec(), &[("power", "line"), ("voltage", "110000")]),
            &BridgeSurfaceMap::empty(),
        );
        let wire_y = 25 - TOWER_ARM_DROP - 2;
        for x in [20, 120] {
            for z in [50 - TOWER_ARM, 50 + TOWER_ARM] {
                assert!(
                    editor.check_for_block_absolute(x, wire_y + 1, z, Some(&[END_ROD]), None),
                    "insulator over ({x}, {z})"
                );
                let beside = [x - 1, x + 1]
                    .iter()
                    .any(|&wx| wire(&editor, wx, wire_y, z));
                assert!(beside, "no wire under the insulator at ({x}, {z})");
            }
        }
    }

    // A 3-phase line on poles hangs its outer wires from the crossarm's end insulators,
    // whichever way it runs; a line that moves onto towers keeps its bundle there.
    #[test]
    fn a_three_phase_bundle_meets_every_insulator() {
        let xzbbox = XZBBox::rect_from_xz_lengths(200.0, 200.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        // Along x, then along z.
        let poles = [
            node(1, 20, 30, &[("power", "pole")]),
            node(2, 80, 30, &[("power", "pole")]),
            node(3, 80, 90, &[("power", "pole")]),
        ];
        for p in &poles {
            generate_power_pole_from_node(&mut editor, p);
        }
        generate_power_line(
            &mut editor,
            &line(poles.to_vec(), &[("power", "line"), ("voltage", "110000")]),
            &BridgeSurfaceMap::empty(),
        );
        let near = |x: i32, y: i32, z: i32| {
            (-1..=1).any(|dx| (-1..=1).any(|dz| wire(&editor, x + dx, y, z + dz)))
        };
        // Both arms are one bar with the pole: every fence joins its neighbours along it.
        let joined = |x: i32, z: i32, sides: [&str; 2]| {
            let props = editor.block_properties_absolute(x, 10, z);
            sides.iter().all(|s| {
                matches!(&props, Some(fastnbt::Value::Compound(c))
                    if c.get(*s) == Some(&fastnbt::Value::String("true".into())))
            })
        };
        assert!(joined(19, 30, ["east", "west"]) && joined(21, 30, ["east", "west"]));
        assert!(joined(20, 29, ["north", "south"]) && joined(20, 31, ["north", "south"]));
        // The span along x leaves the first pole from insulators across the line.
        for dz in [-POLE_ARM, POLE_ARM] {
            assert!(editor.check_for_block_absolute(20, 11, 30 + dz, Some(&[END_ROD]), None));
            assert!(
                near(20, 10, 30 + dz),
                "no wire at the insulator at z={}",
                30 + dz
            );
        }
        // The span along z leaves the corner pole from the crossarm's own insulators.
        for dx in [-POLE_ARM, POLE_ARM] {
            assert!(
                near(80 + dx, 10, 31),
                "no wire at the insulator at x={}",
                80 + dx
            );
        }

        // From a pole onto towers, no voltage: the tower spans carry the bundle.
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        let nodes = [
            node(4, 20, 100, &[("power", "pole")]),
            node(5, 80, 100, &[("power", "tower")]),
            node(6, 160, 100, &[("power", "tower")]),
        ];
        generate_power_tower_from_node(&mut editor, &nodes[1]);
        generate_power_tower_from_node(&mut editor, &nodes[2]);
        generate_power_line(
            &mut editor,
            &line(nodes.to_vec(), &[("power", "line")]),
            &BridgeSurfaceMap::empty(),
        );
        let wire_y = 25 - TOWER_ARM_DROP - 2;
        for z in [100 - TOWER_ARM, 100 + TOWER_ARM] {
            assert!(
                [159, 161].iter().any(|&x| wire(&editor, x, wire_y, z)),
                "no wire under the insulator at z={z}"
            );
        }
    }

    // A node tagged as a pole but built as something else, a street lamp say, gets no arm.
    #[test]
    fn no_arm_hangs_where_no_pole_was_built() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        let nodes = [
            node(1, 20, 50, &[("power", "pole"), ("highway", "street_lamp")]),
            node(2, 80, 50, &[("power", "pole")]),
        ];
        generate_power_pole_from_node(&mut editor, &nodes[1]);
        generate_power_line(
            &mut editor,
            &line(nodes.to_vec(), &[("power", "line"), ("voltage", "110000")]),
            &BridgeSurfaceMap::empty(),
        );
        let fence =
            |x: i32, z: i32| editor.check_for_block_absolute(x, 10, z, Some(&[OAK_FENCE]), None);
        assert!(!fence(20, 49) && !fence(20, 52), "an arm with no pole");
        assert!(
            fence(80, 49) && fence(80, 52),
            "the built pole keeps its arm"
        );
    }

    // On a slope the crossarm and the tower's arms stayed on the ground under each block,
    // so their ends stood off the pole and out of the wires' way.
    #[test]
    fn arms_stay_level_on_a_slope() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        // Rising a block every two along x.
        let heights: Vec<Vec<f32>> = (0..101)
            .map(|_| (0..101).map(|x| (x / 2) as f32).collect())
            .collect();
        editor.set_ground(std::sync::Arc::new(
            crate::ground::Ground::new_elevation_test(heights, 101, 101),
        ));
        let foot = editor.get_ground_level(30, 30);
        generate_power_pole_from_node(&mut editor, &node(1, 30, 30, &[("power", "pole")]));
        for dx in -2..=2 {
            assert!(
                editor.check_for_block_absolute(
                    30 + dx,
                    foot + 10,
                    30,
                    Some(&[OAK_FENCE, OAK_LOG]),
                    None
                ),
                "crossarm out of line at dx={dx}"
            );
        }
        for dx in [-2, 0, 2] {
            assert!(editor.check_for_block_absolute(
                30 + dx,
                foot + 11,
                30,
                Some(&[END_ROD]),
                None
            ));
        }

        let foot = editor.get_ground_level(70, 50);
        generate_power_tower_from_node(&mut editor, &node(2, 70, 50, &[("power", "tower")]));
        let arm = foot + 25 - TOWER_ARM_DROP;
        for d in [-TOWER_ARM, TOWER_ARM] {
            assert!(editor.check_for_block_absolute(70 + d, arm - 1, 50, Some(&[END_ROD]), None));
            assert!(editor.check_for_block_absolute(70, arm - 1, 50 + d, Some(&[END_ROD]), None));
        }
        // The downhill legs still reach the ground.
        let low = editor.get_ground_level(67, 47);
        assert!(low < foot);
        assert!(editor.check_for_block_absolute(67, low + 1, 47, Some(&[IRON_BLOCK]), None));
    }

    #[test]
    fn a_long_span_is_strung_tighter_to_stay_off_the_ground() {
        // Poles of 10, 100 apart: the full sag of 6 would bring the wire down to 4.
        let wire = wire_heights(10, 10, 6, &[POLE_CLEARANCE; 101]);
        assert_eq!((wire[0], wire[50], wire[100]), (10, 6, 10));
        // With room it sags as before, and down a slope it follows the line of the supports.
        let wire = wire_heights(19, 19, 6, &[8; 101]);
        assert_eq!(wire[50], 13);
        let slope: Vec<i32> = (0..=60).map(|i| 6 + i / 2).collect();
        let wire = wire_heights(10, 40, 4, &slope);
        assert!((1..60).all(|i| wire[i] >= slope[i]), "{wire:?}");
        assert!(wire[30] < 25);
        // Supports on one block.
        assert_eq!(wire_heights(10, 10, 1, &[6]), vec![10]);
    }

    #[test]
    fn a_wire_runs_taut_over_a_hill_between_its_supports() {
        // A hill 14 high between two poles of 10.
        let need: Vec<i32> = (0..=80i32)
            .map(|i| (14 - (i - 30).abs() / 2).max(0) + POLE_CLEARANCE)
            .collect();
        let wire = wire_heights(10, 10, 5, &need);
        assert_eq!(wire.len(), need.len());
        assert_eq!((wire[0], wire[30], wire[80]), (10, 20, 10));
        assert!((1..80).all(|i| wire[i] >= need[i]), "{wire:?}");
        // Up to the hill and down again, never along the ground in between.
        assert!(wire[..=30].windows(2).all(|w| w[0] <= w[1]));
        assert!(wire[30..].windows(2).all(|w| w[0] >= w[1]));
    }

    #[test]
    fn wires_clear_the_ground_and_the_bridges_under_them() {
        let xzbbox = XZBBox::rect_from_xz_lengths(130.0, 60.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let power = |kind| [("power", kind)];
        for (kind, clearance) in [("pole", POLE_CLEARANCE), ("tower", TOWER_CLEARANCE)] {
            let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
            // A ridge across the line at x = 40.
            let heights: Vec<Vec<f32>> = (0..61)
                .map(|_| {
                    (0..131)
                        .map(|x: i32| (24 - (x - 40).abs()).max(0) as f32)
                        .collect()
                })
                .collect();
            editor.set_ground(std::sync::Arc::new(
                crate::ground::Ground::new_elevation_test(heights, 131, 61),
            ));
            // And a deck over the valley behind it.
            let mut bridges = BridgeSurfaceMap::empty();
            let deck = editor.get_ground_level(90, 30) + 12;
            for x in 86..=94 {
                for z in 0..60 {
                    bridges.insert_deck(x, z, deck);
                }
            }
            let nodes = vec![node(1, 5, 30, &power(kind)), node(2, 120, 30, &power(kind))];
            generate_power_line(&mut editor, &line(nodes, &power("line")), &bridges);
            let rows: &[i32] = if kind == "tower" {
                &[25, 30, 35]
            } else {
                &[30]
            };
            for x in 6..120 {
                for &z in rows {
                    let ground = editor.get_ground_level(x, z);
                    let under = if (86..=94).contains(&x) {
                        ground.max(deck)
                    } else {
                        ground
                    };
                    let at = (ground..ground + 60).find(|&y| wire(&editor, x, y, z));
                    let y = at.unwrap_or_else(|| panic!("no wire at {x},{z}"));
                    assert!(y - under >= clearance, "{kind} at {x},{z}: {}", y - under);
                }
            }
        }
    }

    #[test]
    fn a_wire_crosses_a_deck_wholly_over_or_under_it() {
        let clear = |wire: &[i32], decks: &[Vec<i32>]| {
            (1..wire.len() - 1).all(|i| {
                let off = |d: &i32| wire[i] <= d - DECK_ROOM || wire[i] >= d + 6;
                decks[i].iter().all(off)
            })
        };
        let deck = |at: std::ops::Range<usize>, y: i32| -> Vec<Vec<i32>> {
            let over = |i: usize| if at.contains(&i) { vec![y] } else { Vec::new() };
            (0..81).map(over).collect()
        };
        // On a slope the line would come through a deck it starts under.
        let decks = deck(30..50, 22);
        let wire = string_wire(10, 40, 4, vec![6; 81], &decks, 6);
        assert!(clear(&wire, &decks), "{wire:?}");
        assert!((30..50).all(|i| wire[i] >= 28), "{wire:?}");
        // A hill beside a deck lifts the wire up to it, though it would have passed below.
        let decks = deck(45..55, 18);
        let need: Vec<i32> = (0..81i32)
            .map(|i| (14 - (i - 35).abs()).max(0) + 6)
            .collect();
        let wire = string_wire(10, 10, 4, need.clone(), &decks, 6);
        assert!(clear(&wire, &decks), "{wire:?}");
        assert!((1..80).all(|i| wire[i] >= need[i]), "{wire:?}");
        // Of two decks one over the other, it clears the lower and stays under the upper.
        let mut decks = deck(35..45, 8);
        for d in &mut decks[35..45] {
            d.push(40);
        }
        let wire = string_wire(10, 10, 4, vec![6; 81], &decks, 6);
        assert!(clear(&wire, &decks), "{wire:?}");
        assert!((35..45).all(|i| (14..=36).contains(&wire[i])), "{wire:?}");
    }

    // A road levelled over the terrain is known only to the tile that draws it, so it must not
    // change how another tile strings the same span.
    #[test]
    fn every_tile_strings_a_span_the_same() {
        let xzbbox = XZBBox::rect_from_xz_lengths(120.0, 60.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let pole = [("power", "pole")];
        let strung = |road: bool| {
            let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
            editor.set_ground(std::sync::Arc::new(
                crate::ground::Ground::new_elevation_test(vec![vec![0.0; 121]; 61], 121, 61),
            ));
            let foot = editor.get_ground_level(60, 30);
            if road {
                for z in 0..60 {
                    editor.register_road_surface_y(60, z, foot + 3);
                }
            }
            let nodes = vec![node(1, 10, 30, &pole), node(2, 110, 30, &pole)];
            let way = line(nodes, &[("power", "line")]);
            generate_power_line(&mut editor, &way, &BridgeSurfaceMap::empty());
            (11..110)
                .map(|x| (foot..foot + 30).find(|&y| wire(&editor, x, y, 30)))
                .collect::<Vec<_>>()
        };
        let plain = strung(false);
        assert!(plain.iter().all(Option::is_some));
        assert_eq!(plain, strung(true));
    }

    #[test]
    fn a_line_under_a_tall_viaduct_stays_under_it() {
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 60.0).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(PathBuf::from("/dev/null/unused"), &xzbbox, llbbox);
        let pole = [("power", "pole")];
        let nodes = vec![node(1, 10, 30, &pole), node(2, 70, 30, &pole)];
        let mut bridges = BridgeSurfaceMap::empty();
        for x in 36..=44 {
            for z in 0..60 {
                bridges.insert_deck(x, z, editor.get_ground_level(x, z) + 40);
            }
        }
        generate_power_line(&mut editor, &line(nodes, &[("power", "line")]), &bridges);
        for x in 11..70 {
            let ground = editor.get_ground_level(x, 30);
            let y = (ground..ground + 60).find(|&y| wire(&editor, x, y, 30));
            assert!(
                y.is_some_and(|y| (6..=10).contains(&(y - ground))),
                "{x}: {y:?}"
            );
        }
    }

    #[test]
    fn supports_say_where_wires_go() {
        let tags = |kv: &[(&str, &str)]| -> HashMap<String, String> {
            kv.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(
            support_mount(&tags(&[("power", "pole")])),
            Some(Mount {
                height: 10,
                spread: POLE_ARM,
                tower: false
            })
        );
        assert_eq!(
            support_mount(&tags(&[("power", "tower"), ("height", "35")])).map(|m| m.height),
            Some(35 - TOWER_ARM_DROP - 2)
        );
        assert_eq!(support_mount(&tags(&[("power", "portal")])), None);
    }
}
