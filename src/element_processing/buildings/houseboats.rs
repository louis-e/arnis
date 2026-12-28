//! Long, low floating homes. The outline includes the decks at both ends.

use super::*;
use crate::element_processing::area_layout::Frame;
use crate::element_processing::connected_blocks::connected_fence;

struct Hull {
    frame: Frame,
    deck: f64,
    cells: CellSet,
    cabin: CellSet,
    door: (i32, i32),
    inward: (i32, i32),
}

fn edge(cells: &CellSet, x: i32, z: i32) -> bool {
    ROOF_SIDES
        .iter()
        .any(|&(dx, dz)| !cells.contains(&(x + dx, z + dz)))
}

impl Hull {
    /// Rail the stern, including the inside corners of a diagonal. Leave
    /// the boarding deck by the door open. Compute both sides of a tile
    /// seam from the complete hull, before looking at any placed blocks.
    fn rail(&self, x: i32, z: i32) -> bool {
        self.cells.contains(&(x, z))
            && !self.cabin.contains(&(x, z))
            && self.frame.local(x, z).0 > self.frame.length() * 0.5
            && (edge(&self.cells, x, z)
                || ROOF_QUARTERS
                    .iter()
                    .any(|&(u, v)| !self.cells.contains(&(x + u, z + v))))
    }

    /// Leave boxy floating houses and complex outlines to the building renderer.
    fn fit(element: &ProcessedWay, fill: &[(i32, i32)], scale: f64) -> Option<Self> {
        let frame = Frame::of(&element.nodes)?;
        let (length, width) = (frame.length(), frame.width());
        if length < 9.0
            || width < 2.5
            || length < 1.8 * width
            || length > 50.0 * scale
            || width > 10.0 * scale
            || outline_area(&element.nodes) < 0.65 * length * width
        {
            return None;
        }
        let mut cells: CellSet = thin_ring_cells(&element.nodes).into_iter().collect();
        if cells.is_empty() {
            return None;
        }
        cells.extend(fill);
        let deck = (length * 0.12).min(3.0 * scale).max(1.5);
        // A deep notch can pass the area check yet split the cabin.
        // Its centreline must stay inside the hull between both decks.
        for t in deck.ceil() as i32..=(length - deck).floor() as i32 {
            if !cells.contains(&frame.column(f64::from(t), width * 0.5)) {
                return None;
            }
        }
        let cabin: CellSet = cells
            .iter()
            .copied()
            .filter(|&(x, z)| {
                let (along, _) = frame.local(x, z);
                along >= deck && along <= length - deck
            })
            .collect();
        // A door in the end wall, centred across the beam. Even on a diagonal
        // it must lead from a real deck cell to a clear cell in the cabin.
        let inward @ (dx, dz) = frame.along_axis();
        let door = cabin
            .iter()
            .copied()
            .filter(|&(x, z)| {
                let landing = (x - dx, z - dz);
                cells.contains(&landing)
                    && !cabin.contains(&landing)
                    && cabin.contains(&(x + dx, z + dz))
                    && !edge(&cabin, x + dx, z + dz)
            })
            .min_by_key(|&(x, z)| {
                let (along, across) = frame.local(x, z);
                let offset = (across - width * 0.5).abs() + along - deck;
                ((offset * 100.0).round() as i32, x, z)
            })?;
        Some(Self {
            frame,
            deck,
            cells,
            cabin,
            door,
            inward,
        })
    }
}

/// A custom cabin would move an explicit entrance or hide a roof shape.
/// Keep the usual walls and roof whenever those details are known.
fn simple(way: &ProcessedWay) -> bool {
    let tags = &way.tags;
    tags.get("building").is_some_and(|k| k == "houseboat")
        && !tags.contains_key("building:part")
        && !tags.contains_key("height")
        && !tags.contains_key("roof:height")
        && !tags.contains_key("roof:angle")
        && read_roof_shape(tags).is_none_or(|v| v.trim() == "flat")
        && tags
            .get("building:levels")
            .is_none_or(|v| v.trim().parse::<f64>() == Ok(1.0))
        && tags
            .get("roof:levels")
            .is_none_or(|v| v.trim().parse::<f64>() == Ok(0.0))
        && BuildingCondition::from_tags(tags) == BuildingCondition::Normal
        && !outline_has_mapped_entrance(way)
        && !crate::mapillary::facades::has_building(way.id)
}

pub(super) fn generate(
    editor: &mut WorldEditor,
    way: &ProcessedWay,
    fill: &[(i32, i32)],
    base: i32,
    args: &Args,
    ctx: &BuildingContext<'_>,
) -> Option<FacadeAnchor> {
    if !simple(way) {
        return None;
    }
    let scale = args.scale;
    let hull = Hull::fit(way, fill, scale)?;
    // Sample the whole outline and fill, including the part in a neighbouring
    // tile. A one-block DEM step gets a deeper hull on the low side. A larger
    // drop needs the regular building's foundations rather than a floating deck.
    let (mut keel, mut waterline) = (base, base);
    for &(x, z) in &hull.cells {
        if ctx.building_passages.contains(x, z) {
            return None;
        }
        if args.terrain() {
            let ground = editor.terrain_level(x, z).unwrap_or(base);
            let surface = if editor.water_at(x, z) {
                editor.get_water_level(x, z)
            } else {
                ground
            };
            keel = keel.min(surface);
            waterline = waterline.max(ground);
            if waterline.saturating_sub(keel) > 1 {
                return None;
            }
        }
    }

    let mut rng = element_rng(way.id);
    let siding = [
        WHITE_CONCRETE,
        BIRCH_PLANKS,
        SPRUCE_PLANKS,
        LIGHT_GRAY_CONCRETE,
        MANGROVE_PLANKS,
    ];
    let wall = determine_wall_block_from_tags(way, BuildingCategory::Default, &mut rng)
        .unwrap_or_else(|| siding[rng.random_range(0..siding.len())]);
    let mapped_roof = mapped_roof_block(&way.tags, way.id);
    let roof = mapped_roof.unwrap_or_else(|| {
        if is_timber(wall) {
            SMOOTH_QUARTZ_SLAB
        } else {
            SMOOTH_STONE_SLAB
        }
    });
    let trim = if rng.random_bool(0.5) {
        DARK_OAK_PLANKS
    } else {
        DEEPSLATE_TILES
    };
    let floor = waterline + multiply_scale(1, scale).max(1);
    let top = floor + multiply_scale(3, scale).max(3);
    if top > crate::world_editor::world_max_y() {
        return None;
    }
    let glass_from = floor + multiply_scale(1, scale).max(1) + 1;
    let pane = multiply_scale(rng.random_range(2..=3), scale).max(2);
    let period = pane + multiply_scale(1, scale).max(1);
    let (dx, dz) = hull.inward;
    let (door_x, door_z) = hull.door;
    // Both halves share the same column. A quay or another building can
    // already occupy one of them where the outlines touch.
    let has_door = (1..=2).all(|h| {
        editor
            .get_block_absolute(door_x, floor + h, door_z)
            .is_none()
    });
    if has_door {
        editor.fix_step(door_x, door_z);
        editor.keep_door_way(door_x - dx, door_z - dz);
        editor.keep_door_way(door_x + dx, door_z + dz);
    }
    let rooflight = mapped_roof.is_none() && hull.frame.length() >= 14.0 && rng.random_bool(0.65);
    for &(x, z) in &hull.cells {
        let (along, across) = hull.frame.local(x, z);
        let rim = edge(&hull.cells, x, z);
        // A dark waterline and a timber deck. No walks or roof overhangs
        // outside the outline, even where two boats are moored side by side.
        for y in keel..floor {
            editor.set_block_absolute(trim, x, y, z, Some(&[WATER]), None);
        }
        editor.set_block_absolute(if rim { trim } else { OAK_PLANKS }, x, floor, z, None, None);
        if !hull.cabin.contains(&(x, z)) {
            if hull.rail(x, z) {
                let join = |u, v| hull.rail(u, v) || hull.cabin.contains(&(u, v));
                let rail = connected_fence(
                    IRON_BARS,
                    join(x, z - 1),
                    join(x, z + 1),
                    join(x + 1, z),
                    join(x - 1, z),
                );
                editor.set_block_with_properties_absolute(rail, x, floor + 1, z, None, None);
            }
            continue;
        }
        let inside = !edge(&hull.cabin, x, z);
        let glazed = inside
            && rooflight
            && (across - 0.5 * hull.frame.width()).abs() <= 0.75
            && (along - 0.6 * hull.frame.length()).abs() <= 1.5;
        editor.set_block_absolute(
            if glazed { GRAY_STAINED_GLASS } else { roof },
            x,
            top,
            z,
            None,
            None,
        );
        if inside {
            // As in the regular renderer, furnished rooms light themselves.
            if !args.interior && !editor.format().is_sandbox() && (x + 2 * z).rem_euclid(5) == 0 {
                editor.set_block_absolute(LIGHT, x, top - 1, z, None, None);
            }
            continue;
        }
        // Test in the boat's frame. On a diagonal every step in the side
        // wall has an exposed face towards the bow or stern.
        let end = along.min(hull.frame.length() - along) < hull.deck + 1.0;
        let window = if end {
            across >= 1.0 && across <= hull.frame.width() - 1.0
        } else {
            (along.round() as i32).rem_euclid(period) < pane
        };
        for y in floor + 1..top {
            if has_door && (x, z) == hull.door && y <= floor + 2 {
                let half = if y == floor + 1 { "lower" } else { "upper" };
                let door = cached_prop_block(
                    OAK_DOOR,
                    &[
                        ("half", half),
                        ("facing", facing_for_normal(-dx, -dz)),
                        ("hinge", "left"),
                    ],
                );
                editor.set_block_with_properties_absolute(door, x, y, z, None, None);
            } else {
                let block = if window && y >= glass_from {
                    LIGHT_GRAY_STAINED_GLASS
                } else {
                    wall
                };
                editor.set_block_absolute(block, x, y, z, None, None);
            }
        }
    }

    // A small light or planter beside the door. Keep the approach clear
    // and only use a solid deck cell backed by the cabin, even at a taper.
    let side = if rng.random_bool(0.5) { -1 } else { 1 };
    let (x, z) = (door_x - dx + side * dz, door_z - dz - side * dx);
    if has_door
        && hull.frame.width() >= 4.0
        && hull.cells.contains(&(x, z))
        && !hull.cabin.contains(&(x, z))
        && hull.cabin.contains(&(x + dx, z + dz))
        && editor
            .get_block_absolute(x, floor, z)
            .is_some_and(|b| b == trim || b == OAK_PLANKS)
        && editor.try_set_block_with_properties_absolute(
            BlockWithProperties::simple(SPRUCE_LOG),
            x,
            floor + 1,
            z,
            None,
            None,
        )
    {
        let light = way
            .tags
            .get("lit")
            .map_or_else(|| rng.random_bool(0.5), |v| v == "yes");
        let detail = if light {
            LANTERN
        } else {
            POTTED_PLANT_OPTIONS[rng.random_range(0..POTTED_PLANT_OPTIONS.len())]
        };
        editor.set_block_absolute(detail, x, floor + 2, z, None, None);
    }

    if args.interior && hull.cabin.len() >= MIN_INTERIOR_CELLS {
        // Only the enclosed footprint may be furnished.
        let mut cabin: Vec<_> = hull.cabin.into_iter().collect();
        cabin.sort_unstable();
        let b = BuildingBounds::from_nodes(&way.nodes);
        let plan = plan_interior(&PlanInputs {
            tags: &way.tags,
            building_type: "houseboat",
            floors: 1,
            min_level: 0,
            elevated: false,
            footprint: cabin.len(),
            center: ((b.min_x + b.max_x) / 2, (b.min_z + b.max_z) / 2),
            tenants: ctx.interior_uses.tenants(way.id),
            area: ctx.interior_uses.area(way.id),
        });
        let entry = has_door.then_some(Entry {
            cell: (door_x + dx, door_z + dz),
            inward: hull.inward,
        });
        generate_building_interior(
            editor,
            &InteriorRequest {
                footprint: &cabin,
                floor_levels: &[floor],
                start_y_offset: floor,
                // The interior's top row is the last air block under the slab.
                building_height: top - floor - 1,
                abs_terrain_offset: 0,
                wall_block: wall,
                plan: &plan,
                abandoned: false,
                passages: ctx.building_passages,
                passage_height: 0,
                entrances: entry.as_slice(),
                bounds: ((b.min_x, b.min_z), (b.max_x, b.max_z)),
                claims: ctx.interior_uses.claims(way.id),
                scale,
                floor_block: OAK_PLANKS,
                seed: way.id,
                outdoor: &[],
                outdoor_from: 0,
                keep_out: &[],
                flats: Some(false),
                ground_level: true,
                walls_on_outline: true,
                single_house: true,
            },
        );
    }
    Some(FacadeAnchor {
        x: door_x,
        z: door_z,
        normal: (-dx, -dz),
        fascia_y: floor + 3,
        number_y: floor + 2,
        door: has_door.then_some(hull.door),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element_processing::building_test_support::rect_way;

    #[test]
    fn a_mapped_entrance_roof_or_height_keeps_the_regular_renderer() {
        let way = rect_way(36652, 4, 4, 10, 25, &[("building", "houseboat")]);
        assert!(simple(&way));
        for (k, v) in [
            ("building", "boathouse"),
            ("building:part", "yes"),
            ("roof:shape", "gabled"),
            ("roof:levels", "1"),
            ("building:levels", "2"),
            ("height", "8"),
        ] {
            let mut mapped = way.clone();
            mapped.tags.insert(k.into(), v.into());
            assert!(!simple(&mapped), "{k}={v}");
        }
        let mut mapped = way;
        mapped.nodes[1].tags.insert("entrance".into(), "yes".into());
        assert!(!simple(&mapped));
    }

    #[test]
    fn a_deep_notch_through_the_cabin_keeps_the_regular_renderer() {
        let mut way = rect_way(620, 0, 0, 20, 6, &[("building", "houseboat")]);
        // A C-shaped outline still occupies two thirds of its frame.
        way.nodes.splice(
            2..2,
            [(20, 1), (10, 1), (10, 5), (20, 5)]
                .into_iter()
                .enumerate()
                .map(|(i, (x, z))| ProcessedNode {
                    id: 700 + i as u64,
                    tags: Default::default(),
                    x,
                    z,
                }),
        );
        let cache = FloodFillCache::new();
        let fill = cache.get_or_compute(&way, None);
        assert!(Hull::fit(&way, &fill, 1.0).is_none());
    }

    #[test]
    fn turned_boat_has_a_clear_landing_and_an_interior_cell_behind_it() {
        let mut way = rect_way(619, 0, 0, 15, 3, &[("building", "houseboat")]);
        for n in &mut way.nodes {
            (n.x, n.z) = (n.x - n.z, n.x + n.z);
        }
        let cache = FloodFillCache::new();
        let fill = cache.get_or_compute(&way, None);
        let hull = Hull::fit(&way, &fill, 1.0).unwrap();
        let (x, z) = hull.door;
        let (dx, dz) = hull.inward;
        assert!(hull.cells.contains(&(x - dx, z - dz)));
        assert!(!hull.cabin.contains(&(x - dx, z - dz)));
        assert!(!edge(&hull.cabin, x + dx, z + dz));
        assert!(hull
            .cells
            .iter()
            .all(|&(x, z)| (0..=30).contains(&(x + z)) && (0..=6).contains(&(z - x))));
    }
}
