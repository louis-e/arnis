//! Roof shapes, party walls, eaves and foundations.
use super::*;
use crate::coordinate_system::cartesian::XZBBox;
use crate::element_processing::building_test_support::test_editor;

const BASE: i32 = 10;

fn roof_config(cells: &[(i32, i32)]) -> RoofConfig {
    let mut config = RoofConfig::from_roof_area(cells, 7, BASE - 1, 0, BRICK, 0);
    config.roof_block = BRICK;
    config.building_height = 40;
    config
}

fn rect_cells(x0: i32, z0: i32, w: i32, l: i32) -> Vec<(i32, i32)> {
    (z0..z0 + l)
        .flat_map(|z| (x0..x0 + w).map(move |x| (x, z)))
        .collect()
}

fn top(editor: &WorldEditor, x: i32, z: i32) -> i32 {
    editor
        .highest_block_between(x, z, 0, 400)
        .unwrap_or_else(|| panic!("no roof at {x},{z}"))
}

fn editor_box() -> XZBBox {
    XZBBox::rect_from_xz_lengths(80.0, 80.0).unwrap()
}

#[test]
fn mapped_shapes_once_built_flat_parse_to_a_pitch() {
    for (shape, want) in [
        ("gabled_height_moved", RoofType::Gabled),
        ("2 faces (pitched)", RoofType::Gabled),
        ("2 face (pitched)", RoofType::Gabled),
        ("double_pitch", RoofType::Gabled),
        ("crosspitched", RoofType::Gabled),
        ("cross_gabled", RoofType::Gabled),
        ("equal_hipped", RoofType::Hipped),
        ("4 faces (hipped)", RoofType::Hipped),
        ("More than 4 faces", RoofType::Hipped),
        ("hipped-and-gabled", RoofType::DutchGabled),
        ("dutch_gabled", RoofType::DutchGabled),
        ("sawtooth", RoofType::Sawtooth),
        ("butterfly", RoofType::Butterfly),
        ("round_gabled", RoofType::Round),
        ("sloped", RoofType::Skillion),
        ("side_mansard", RoofType::Mansard),
        ("gabled;hipped", RoofType::Gabled),
        ("flat", RoofType::Flat),
    ] {
        assert_eq!(parse_roof_type(shape), want, "{shape}");
    }
    assert!(is_saltbox_shape("saltbox") && is_saltbox_shape("gabled_height_moved"));
    assert!(!is_saltbox_shape("gabled"));
}

#[test]
fn a_saltbox_ridge_sits_off_centre_with_the_long_slope_to_the_rear() {
    let cells = rect_cells(10, 10, 20, 13);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    // Long slope toward +z.
    config.trim.long_slope = Some((0.0, 1.0));
    generate_gabled_roof(
        &mut editor,
        &cells,
        &config,
        GableProfile::Standard,
        &RidgeFrame::grid(true),
        None,
    );
    let profile: Vec<i32> = (10..23).map(|z| top(&editor, 20, z)).collect();
    let ridge = *profile.iter().max().unwrap();
    let ridge_z = profile.iter().position(|&h| h == ridge).unwrap();
    assert!(ridge_z <= 5, "ridge in the front third: {profile:?}");
    // The short side climbs a block a cell, the long side a block every two.
    assert_eq!(profile[1] - profile[0], 1, "{profile:?}");
    assert!(
        profile[12] < ridge && ridge - profile[12] <= 5,
        "{profile:?}"
    );
    // Both eaves end at the wall top.
    assert!((profile[0] - profile[12]).abs() <= 1, "{profile:?}");
}

#[test]
fn a_dutch_gable_hips_its_ends_and_walls_the_gablet() {
    let cells = rect_cells(10, 10, 24, 14);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 12;
    config.trim.gable_block = Some(WHITE_CONCRETE);
    generate_gabled_roof(
        &mut editor,
        &cells,
        &config,
        GableProfile::DutchGable,
        &RidgeFrame::grid(true),
        None,
    );
    let ridge = top(&editor, 22, 16);
    let end = top(&editor, 10, 16);
    assert!(end < ridge - 2, "end {end} ridge {ridge}");
    // The gablet: a wall face standing on the hip, some cells in from the end.
    let wall = (10..22).find(|&x| {
        (BASE..ridge).any(|y| editor.get_block_absolute(x, y, 16) == Some(WHITE_CONCRETE))
    });
    let x = wall.expect("no gablet wall");
    assert!((12..=16).contains(&x), "gablet at x {x}");
    // The far end mirrors it.
    let far = (22..34).rev().find(|&x| {
        (BASE..ridge).any(|y| editor.get_block_absolute(x, y, 16) == Some(WHITE_CONCRETE))
    });
    assert_eq!(far.map(|f| 10 + 33 - f), Some(x));
    // The ends hang an eave like the sides.
    assert!(editor.get_block_absolute(9, BASE, 16).is_some());
}

#[test]
fn a_small_dutch_gable_stays_a_plain_hip() {
    let cells = rect_cells(10, 10, 10, 6);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.trim.gable_block = Some(WHITE_CONCRETE);
    generate_gabled_roof(
        &mut editor,
        &cells,
        &config,
        GableProfile::DutchGable,
        &RidgeFrame::grid(true),
        None,
    );
    for x in 10..20 {
        for y in BASE..BASE + 10 {
            assert_ne!(
                editor.get_block_absolute(x, y, 12),
                Some(WHITE_CONCRETE),
                "{x},{y}"
            );
        }
    }
    assert!(top(&editor, 10, 12) < top(&editor, 14, 12));
}

#[test]
fn sawtooth_teeth_face_their_glass_to_the_pole() {
    let cells = rect_cells(10, 10, 20, 32);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 8;
    config.trim.window_block = Some(GLASS);
    config.trim.gable_block = Some(BRICK);
    generate_sawtooth_roof(
        &mut editor,
        &cells,
        &mut config,
        &RidgeFrame::grid(true),
        None,
        false,
    );
    // Along a line north to south the roof falls toward the south in each tooth.
    let line: Vec<i32> = (10..42).map(|z| top(&editor, 15, z)).collect();
    let rises = line.windows(2).filter(|w| w[1] > w[0] + 1).count();
    assert!(rises >= 3, "a jump up at every tooth: {line:?}");
    // Each jump is glazed, the glass seen from the valley north of it.
    let mut glazed = 0;
    for (i, w) in line.windows(2).enumerate() {
        if w[1] > w[0] + 1 {
            let z = 10 + i as i32 + 1;
            if (BASE..w[1]).any(|y| editor.get_block_absolute(15, y, z) == Some(GLASS)) {
                glazed += 1;
            }
        }
    }
    assert_eq!(glazed, rises, "{line:?}");
    // Open beneath: a hollow under a slope cell in the middle of the hall.
    let mid = (11..41)
        .find(|&z| top(&editor, 15, z) > BASE + 1)
        .expect("a slope cell");
    assert!(editor.get_block_absolute(15, BASE, mid).is_none());
    // The southern hemisphere turns them round.
    let xz2 = editor_box();
    let mut south = test_editor(&xz2);
    let mut config = roof_config(&cells);
    config.building_height = 8;
    generate_sawtooth_roof(
        &mut south,
        &cells,
        &mut config,
        &RidgeFrame::grid(true),
        None,
        true,
    );
    let line: Vec<i32> = (10..42).map(|z| top(&south, 15, z)).collect();
    assert!(line.windows(2).filter(|w| w[0] > w[1] + 1).count() >= 3);
}

#[test]
fn a_butterfly_falls_to_a_valley_down_the_middle() {
    let cells = rect_cells(10, 10, 24, 12);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 6;
    config.trim.gable_block = Some(WHITE_CONCRETE);
    generate_butterfly_roof(&mut editor, &cells, &config, &RidgeFrame::grid(true), false);
    let edge = top(&editor, 20, 10);
    let middle = top(&editor, 20, 15);
    assert!(edge > middle, "edge {edge} middle {middle}");
    assert_eq!(top(&editor, 20, 10), top(&editor, 20, 21));
    // The long walls are carried up under the high edge.
    assert_eq!(
        editor.get_block_absolute(20, BASE, 10),
        Some(WHITE_CONCRETE)
    );
}

#[test]
fn a_terrace_butterfly_runs_its_valley_between_the_party_walls() {
    // Narrow and deep, party walls west and east: the valley runs north-south.
    let cells = rect_cells(10, 10, 6, 12);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 9;
    config.trim.gable_block = Some(WHITE_CONCRETE);
    config.trim.party = party_beside(10, 10, 6, 12, true, true);
    generate_butterfly_roof(&mut editor, &cells, &config, &RidgeFrame::grid(true), true);
    assert!(top(&editor, 10, 16) > top(&editor, 12, 16));
    assert_eq!(top(&editor, 12, 12), top(&editor, 12, 18));
    // Behind the parapet the front wall stands level at the party walls' height.
    assert_eq!(top(&editor, 12, 10), top(&editor, 10, 16));
    assert_eq!(
        editor.get_block_absolute(12, top(&editor, 12, 10), 10),
        Some(WHITE_CONCRETE)
    );
}

/// Off-roof cells along the west and east walls of a rectangle: neighbours in a row.
fn party_beside(
    x0: i32,
    z0: i32,
    w: i32,
    l: i32,
    west: bool,
    east: bool,
) -> FnvHashSet<(i32, i32)> {
    (z0..z0 + l)
        .flat_map(|z| {
            [(west, x0 - 1), (east, x0 + w)]
                .into_iter()
                .filter(|&(on, _)| on)
                .map(move |(_, x)| (x, z))
        })
        .collect()
}

#[test]
fn a_hipped_row_house_keeps_its_ridge_to_the_party_walls() {
    // 8 wide between two neighbours, 12 deep: front and back are the eaves.
    let cells = rect_cells(10, 10, 8, 12);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 10;
    config.trim.gable_block = Some(WHITE_CONCRETE);
    config.trim.party = party_beside(10, 10, 8, 12, true, true);
    config.trim.blocked = config.trim.party.clone();
    generate_hipped_roof(&mut editor, &cells, &config);
    // The ridge runs right across, as high at the party walls as in the middle.
    let ridge = top(&editor, 13, 15);
    assert_eq!(top(&editor, 10, 15), ridge);
    assert_eq!(top(&editor, 17, 15), ridge);
    // The party wall carries the wall block up under the roof.
    assert_eq!(
        editor.get_block_absolute(10, BASE + 1, 15),
        Some(WHITE_CONCRETE)
    );
    // No eave over the neighbours.
    assert!(editor.get_block_absolute(9, BASE, 15).is_none());
    // The front still falls to an eave.
    assert!(top(&editor, 13, 10) < ridge);
}

#[test]
fn an_end_house_hips_only_its_free_end() {
    let cells = rect_cells(10, 10, 8, 12);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 10;
    config.trim.party = party_beside(10, 10, 8, 12, true, false);
    config.trim.blocked = config.trim.party.clone();
    generate_hipped_roof(&mut editor, &cells, &config);
    let ridge = top(&editor, 12, 15);
    assert_eq!(top(&editor, 10, 15), ridge, "square against the neighbour");
    assert!(top(&editor, 17, 15) < ridge, "hipped at the free end");
}

#[test]
fn a_corner_house_against_two_neighbours_keeps_its_hips() {
    // Party on the west and the south: the free walls do not face each other.
    let cells = rect_cells(10, 10, 10, 10);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 10;
    let mut party = party_beside(10, 10, 10, 10, true, false);
    party.extend((10..20).map(|x| (x, 20)));
    config.trim.party = party;
    generate_hipped_roof(&mut editor, &cells, &config);
    assert!(top(&editor, 10, 15) < top(&editor, 14, 15));
}

#[test]
fn a_half_hipped_end_against_a_neighbour_stays_square() {
    let cells = rect_cells(10, 10, 16, 10);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 12;
    config.trim.party = party_beside(10, 10, 16, 10, true, false);
    config.trim.blocked = config.trim.party.clone();
    generate_gabled_roof(
        &mut editor,
        &cells,
        &config,
        GableProfile::HalfHipped,
        &RidgeFrame::grid(true),
        None,
    );
    let ridge = top(&editor, 18, 14);
    assert_eq!(top(&editor, 10, 14), ridge, "square at the party wall");
    assert!(top(&editor, 25, 14) < ridge, "clipped at the free end");
}

mod slopes {
    use super::*;
    use crate::element_processing::building_test_support::{bitmap_with_rect, rect_way};
    use clap::Parser as _;
    use std::sync::Arc;

    const MAX_X: i32 = 70;
    const MAX_Z: i32 = 60;
    /// The house's south wall; the ground falls away past it.
    const SOUTH: i32 = 32;

    /// A house x 22..=46, z 20..=SOUTH on a terrace at `high`, the ground south of it at `low`
    /// and a street on that side or the other.
    fn build(
        high: i32,
        low: i32,
        street_south: bool,
        tags: &[(&str, &str)],
    ) -> WorldEditor<'static> {
        let xz: &'static XZBBox = Box::leak(Box::new(
            XZBBox::rect_from_min_max(0, 0, MAX_X, MAX_Z).unwrap(),
        ));
        let road = if street_south {
            bitmap_with_rect(xz, 0, SOUTH + 3, MAX_X, SOUTH + 5)
        } else {
            bitmap_with_rect(xz, 0, 12, MAX_X, 14)
        };
        let footprints = CoordinateBitmap::new(xz);
        let mut all = vec![("building", "house"), ("roof:shape", "flat")];
        all.extend_from_slice(tags);
        let way = rect_way(77, 22, 20, 46, SOUTH, &all);
        let mut editor = test_editor(xz);
        let (w, l) = (MAX_X as usize + 1, MAX_Z as usize + 1);
        let heights: Vec<Vec<f32>> = (0..l)
            .map(|z| vec![if z as i32 > SOUTH { low } else { high } as f32; w])
            .collect();
        editor.set_ground(Arc::new(crate::ground::Ground::new_elevation_test(
            heights, w, l,
        )));
        let args = Args::parse_from(["arnis", "--bbox", "1,2,3,4", "--ground-level", "0"]);
        let cache = FloodFillCache::new();
        let passages = CoordinateBitmap::new_empty();
        let groups: FnvHashMap<u64, Vec<u64>> = FnvHashMap::default();
        let ctx = BuildingContext {
            flood_fill_cache: &cache,
            building_passages: &passages,
            rail_passages: crate::element_processing::railways::RailPassages::none(),
            road_mask: &road,
            building_footprints: &footprints,
            group_members: &groups,
            relation_part_groups: &Default::default(),
            neighbour_heights: no_neighbour_heights(),
            party_tops: no_party_tops(),
            inset_plan: no_inset_plan(),
            interior_uses:
                crate::element_processing::subprocessor::interior::InteriorUseIndex::empty(),
        };
        generate_buildings(&mut editor, &way, &args, None, None, &ctx, way.id);
        editor
    }

    fn name(editor: &WorldEditor, x: i32, y: i32, z: i32) -> String {
        editor
            .get_block_absolute(x, y, z)
            .map_or_else(|| "air".to_string(), |b| b.name().to_string())
    }

    const PLINTHS: [&str; 4] = [
        "stone_bricks",
        "polished_andesite",
        "cobblestone",
        "polished_blackstone",
    ];

    #[test]
    fn the_downhill_wall_stands_on_plinth_stone_to_the_ground() {
        let _guard = crate::mapillary::facades::TEST_GLOBALS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let editor = build(3, 0, false, &[]);
        for x in 23..46 {
            for y in 0..3 {
                let n = name(&editor, x, y, SOUTH);
                assert!(PLINTHS.iter().any(|p| n.ends_with(p)), "{x},{y}: {n}");
            }
        }
        // Not a full storey: no basement windows.
        assert!((23..46).all(|x| !name(&editor, x, 1, SOUTH).contains("glass")));
    }

    #[test]
    fn a_storey_clear_of_the_slope_gets_windows_under_the_bays() {
        let _guard = crate::mapillary::facades::TEST_GLOBALS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let editor = build(6, 0, false, &[]);
        let glazed: Vec<i32> = (22..=46)
            .filter(|&x| name(&editor, x, 3, SOUTH).contains("glass"))
            .collect();
        assert!(glazed.len() >= 4, "{glazed:?}");
        // Each basement window sits under a window of the ground floor.
        for &x in &glazed {
            assert_eq!(name(&editor, x, 4, SOUTH), name(&editor, x, 3, SOUTH));
            assert!(
                (7..12).any(|y| name(&editor, x, y, SOUTH).contains("glass")),
                "no window above {x}"
            );
        }
        // Mapped as having no storey below ground: plinth only.
        let none = build(6, 0, false, &[("building:levels:underground", "0")]);
        assert!((22..=46).all(|x| !name(&none, x, 3, SOUTH).contains("glass")));
    }

    #[test]
    fn a_row_of_garages_gets_a_door_per_unit_on_the_lane() {
        let _guard = crate::mapillary::facades::TEST_GLOBALS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let editor = build(0, 0, true, &[("building", "garages")]);
        let doors = (22..=46)
            .filter(|&x| name(&editor, x, 1, SOUTH).ends_with("_door"))
            .count();
        assert!(doors >= 12, "{doors} door leaves");
        // Piers between the units.
        let piers = (23..46)
            .filter(|&x| {
                !name(&editor, x, 1, SOUTH).ends_with("_door")
                    && name(&editor, x - 1, 1, SOUTH).ends_with("_door")
            })
            .count();
        assert!(piers >= 5, "{piers} piers");
    }

    #[test]
    fn a_door_four_blocks_up_gets_a_flight_along_the_wall() {
        let _guard = crate::mapillary::facades::TEST_GLOBALS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let editor = build(4, 0, true, &[]);
        let door = (22..=46)
            .find(|&x| name(&editor, x, 5, SOUTH).ends_with("_door"))
            .expect("a door on the street side");
        // Stairs one row out from the wall, a block lower each cell, resting on stone.
        let row = SOUTH + 1;
        let steps: Vec<(i32, i32)> = (1..4)
            .flat_map(|k| [door - k, door + k])
            .filter_map(|x| {
                (0..4)
                    .find(|&y| name(&editor, x, y, row).ends_with("_stairs"))
                    .map(|y| (x, y))
            })
            .collect();
        assert_eq!(steps.len(), 3, "{steps:?}");
        for &(x, y) in &steps {
            assert_eq!((x - door).abs(), 4 - y, "a block down per cell: {steps:?}");
            for below in 1..y {
                assert_ne!(name(&editor, x, below, row), "air", "hangs at {x},{below}");
            }
        }
        // Nothing straight out from the door below the threshold.
        assert!((1..4).all(|y| !name(&editor, door, y, SOUTH + 2).ends_with("_stairs")));
    }
}

// A slab or stair without the property sits at the bottom in game.
fn half_at(editor: &WorldEditor, x: i32, y: i32, z: i32) -> String {
    match editor.block_properties_absolute(x, y, z) {
        Some(fastnbt::Value::Compound(map)) => match map.get("type").or_else(|| map.get("half")) {
            Some(fastnbt::Value::String(s)) => s.clone(),
            _ => "bottom".to_string(),
        },
        _ => "bottom".to_string(),
    }
}

fn gable_with_eave(eave: EaveKind) -> WorldEditor<'static> {
    let xz: &'static XZBBox = Box::leak(Box::new(editor_box()));
    let cells = rect_cells(10, 10, 12, 9);
    let mut editor = test_editor(xz);
    let mut config = roof_config(&cells);
    config.building_height = 8;
    config.trim.eave = eave;
    config.trim.soffit = true;
    generate_gabled_roof(
        &mut editor,
        &cells,
        &config,
        GableProfile::Standard,
        &RidgeFrame::grid(true),
        None,
    );
    editor
}

#[test]
fn a_kicked_eave_ends_in_a_half_step() {
    let plain = gable_with_eave(EaveKind::Plain);
    let kicked = gable_with_eave(EaveKind::Kicked);
    // The outer ring north of the wall: a stair on main, a top slab when kicked.
    assert_eq!(
        plain.get_block_absolute(15, BASE - 1, 8),
        Some(BRICK_STAIRS)
    );
    assert_eq!(kicked.get_block_absolute(15, BASE - 1, 8), Some(BRICK_SLAB));
    assert_eq!(half_at(&kicked, 15, BASE - 1, 8), "top");
    // The inner ring and the roof above are the same.
    assert_eq!(kicked.get_block_absolute(15, BASE, 9), Some(BRICK_STAIRS));
    assert_eq!(top(&plain, 15, 13), top(&kicked, 15, 13));
}

#[test]
fn a_flared_eave_runs_out_level_and_curls_at_the_corners() {
    let flared = gable_with_eave(EaveKind::Flared);
    assert_eq!(flared.get_block_absolute(15, BASE, 8), Some(BRICK_SLAB));
    assert_eq!(half_at(&flared, 15, BASE, 8), "bottom");
    assert!(flared.get_block_absolute(15, BASE - 1, 8).is_none());
    // On a hip the outer corners ride half a block higher than the sides.
    let cells = rect_cells(10, 10, 12, 9);
    let xz = editor_box();
    let mut hip = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 8;
    config.trim.eave = EaveKind::Flared;
    generate_hipped_roof(&mut hip, &cells, &config);
    assert_eq!(half_at(&hip, 15, BASE, 8), "bottom");
    let corners = [(8, 8), (23, 8), (8, 20), (23, 20)];
    assert!(
        corners.iter().all(
            |&(x, z)| hip.get_block_absolute(x, BASE, z) == Some(BRICK_SLAB)
                && half_at(&hip, x, BASE, z) == "top"
        ),
        "{:?}",
        corners.map(|(x, z)| (
            hip.get_block_absolute(x, BASE, z),
            half_at(&hip, x, BASE, z)
        ))
    );
}

#[test]
fn a_raised_ridge_stops_short_of_the_gables() {
    let cells = rect_cells(10, 10, 16, 9);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 8;
    config.roof_block = SLATE_DARK;
    config.trim.ridge_cap = true;
    generate_gabled_roof(
        &mut editor,
        &cells,
        &config,
        GableProfile::Standard,
        &RidgeFrame::grid(true),
        None,
    );
    let ridge = (BASE..BASE + 12)
        .rev()
        .find(|&y| editor.get_block_absolute(18, y, 14) == Some(DEEPSLATE_TILE_WALL))
        .expect("a wall along the ridge");
    assert_ne!(
        editor.get_block_absolute(18, ridge - 1, 14),
        Some(DEEPSLATE_TILE_SLAB)
    );
    // None over the gable wall itself.
    assert_ne!(
        editor.get_block_absolute(10, ridge, 14),
        Some(DEEPSLATE_TILE_WALL)
    );
    // A sheet roof keeps its plain ridge.
    assert_eq!(ridge_cap_wall(ZINC), None);
}

#[test]
fn eaves_follow_the_regions_that_build_them() {
    let tags = HashMap::new();
    let temple: HashMap<String, String> = [("building", "temple")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let at = |lat: f64, lon: f64| MaterialRegion::at(lat, lon);
    let house = BuildingCategory::House;
    let old = ArchEra::Unknown;
    // Munich, Salzburg, Bern, Strasbourg and Quebec kick; Berlin, Paris and Ottawa do not.
    for (lat, lon) in [
        (48.14, 11.58),
        (47.80, 13.04),
        (46.95, 7.45),
        (48.58, 7.75),
        (46.81, -71.21),
    ] {
        assert_eq!(
            eave_kind_for(&tags, house, old, at(lat, lon), (lat, lon)),
            EaveKind::Kicked,
            "{lat},{lon}"
        );
    }
    for (lat, lon) in [(52.52, 13.40), (48.86, 2.35), (45.42, -75.70)] {
        assert_eq!(
            eave_kind_for(&tags, house, old, at(lat, lon), (lat, lon)),
            EaveKind::Plain,
            "{lat},{lon}"
        );
    }
    assert_eq!(
        eave_kind_for(
            &tags,
            house,
            ArchEra::Contemporary,
            at(48.14, 11.58),
            (48.14, 11.58)
        ),
        EaveKind::Plain
    );
    // Kyoto: a temple flares, a plain house does not.
    let kyoto = (35.0, 135.78);
    assert_eq!(
        eave_kind_for(
            &temple,
            BuildingCategory::Religious,
            old,
            at(kyoto.0, kyoto.1),
            kyoto
        ),
        EaveKind::Flared
    );
    assert_eq!(
        eave_kind_for(&tags, house, old, at(kyoto.0, kyoto.1), kyoto),
        EaveKind::Plain
    );
    // A temple's ridge stands proud; a town house's would be out of scale.
    let sacred = BuildingCategory::Religious;
    assert!(takes_ridge_cap(&temple, sacred, MaterialRegion::Japan));
    assert!(!takes_ridge_cap(&tags, house, MaterialRegion::Japan));
    assert!(!takes_ridge_cap(&temple, sacred, MaterialRegion::Central));
}

#[test]
fn chimneys_stand_where_the_region_builds_them() {
    let at = |lat: f64, lon: f64| MaterialRegion::at(lat, lon);
    let layout = |lat: f64, lon: f64, era| {
        chimney_layout(
            at(lat, lon),
            era,
            BuildingCategory::House,
            RoofType::Gabled,
            (lat, lon),
        )
    };
    assert_eq!(
        layout(51.53, -0.10, ArchEra::Unknown),
        ChimneyLayout::GableEnds
    );
    assert_eq!(
        layout(52.37, 4.89, ArchEra::Unknown),
        ChimneyLayout::GableEnds
    );
    assert_eq!(
        layout(37.27, -76.70, ArchEra::Unknown),
        ChimneyLayout::Breast
    );
    assert_eq!(
        layout(42.36, -71.06, ArchEra::TraditionalPreWar),
        ChimneyLayout::GableEnds
    );
    assert_eq!(
        layout(42.36, -71.06, ArchEra::Unknown),
        ChimneyLayout::Ridge
    );
    assert_eq!(layout(48.14, 11.58, ArchEra::Unknown), ChimneyLayout::Ridge);
    assert_eq!(
        chimney_layout(
            at(51.53, -0.10),
            ArchEra::Unknown,
            BuildingCategory::House,
            RoofType::Hipped,
            (51.53, -0.10)
        ),
        ChimneyLayout::Ridge
    );
}

#[test]
fn gable_chimneys_stand_on_the_ridge_ends() {
    let cells = rect_cells(10, 10, 16, 9);
    let xz = editor_box();
    let mut editor = test_editor(&xz);
    let mut config = roof_config(&cells);
    config.building_height = 8;
    let surface = generate_gabled_roof(
        &mut editor,
        &cells,
        &config,
        GableProfile::Standard,
        &RidgeFrame::grid(true),
        None,
    );
    let ridge = *surface.values().max().unwrap();
    // A party wall at each end: the stacks there are shared, so a neighbour's run agrees.
    let party: FnvHashSet<(i32, i32)> = (10..19).flat_map(|z| [(9, z), (26, z)]).collect();
    let placed = (0..20u64).any(|id| {
        let mut e = test_editor(&xz);
        generate_gable_chimneys(&mut e, &surface, 0, id, BRICK, &party)
            && [(10, 14), (25, 14)]
                .iter()
                .any(|&(x, z)| e.get_block_absolute(x, ridge + 1, z) == Some(BRICK))
    });
    assert!(placed);
    let mut a = test_editor(&xz);
    let mut b = test_editor(&xz);
    generate_gable_chimneys(&mut a, &surface, 0, 1, BRICK, &party);
    generate_gable_chimneys(&mut b, &surface, 0, 99, BRICK, &party);
    for x in [10, 25] {
        assert_eq!(
            a.get_block_absolute(x, ridge + 1, 14),
            b.get_block_absolute(x, ridge + 1, 14),
            "both houses agree on the shared stack at {x}"
        );
    }
    // Never mid-ridge.
    assert_ne!(a.get_block_absolute(17, ridge + 1, 14), Some(BRICK));
}

#[test]
fn a_turned_ridge_still_finds_its_gable_ends() {
    // A crest stepping across the grid, as on a house turned off the axes.
    let surface: RoofSurface = (10..=30)
        .flat_map(|x| {
            let z = 14 + (x - 10) / 5;
            [((x, z), 30), ((x, z + 4), 26), ((x, z - 4), 26)]
        })
        .collect();
    let (_, _, step, ends) = gable_ridge(&surface).expect("a ridge");
    assert_eq!(step, (1, 0));
    assert!(ends.contains(&((30, 18), (1, 0))));
    assert!(ends.contains(&((10, 14), (-1, 0))));
    let xz = editor_box();
    let placed = (0..20u64).any(|id| {
        let mut e = test_editor(&xz);
        generate_gable_chimneys(&mut e, &surface, 0, id, BRICK, &FnvHashSet::default())
            && (e.get_block_absolute(10, 31, 14) == Some(BRICK)
                || e.get_block_absolute(30, 31, 18) == Some(BRICK))
    });
    assert!(placed);
}

#[test]
fn the_verge_gets_a_soffit_under_the_rule() {
    let soffit = gable_with_eave(EaveKind::Plain);
    // The rake trim west of the gable, one row down the north slope.
    let y = (BASE..BASE + 10)
        .find(|&y| {
            soffit.get_block_absolute(9, y, 11) == Some(BRICK_STAIRS)
                && half_at(&soffit, 9, y, 11) == "bottom"
        })
        .expect("rake trim");
    assert_eq!(soffit.get_block_absolute(9, y - 1, 11), Some(BRICK_STAIRS));
    assert_eq!(half_at(&soffit, 9, y - 1, 11), "top");
}

#[test]
fn humanitarian_wall_and_roof_tags_name_the_material() {
    let way = ProcessedWay {
        id: 5,
        nodes: vec![],
        tags: [("building", "house"), ("building:walls", "brick")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    };
    let mut rng = element_rng(5);
    let wall = determine_wall_block_from_tags(&way, BuildingCategory::House, &mut rng);
    assert!(wall.is_some_and(|b| b.name().contains("brick") || b == POLISHED_GRANITE));
    let roof: HashMap<String, String> = [("building:roof", "iron_sheet")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let block = tagged_roof_block(&roof, true, None, &mut rng);
    assert!(block.is_some(), "iron sheet names a roof");
    assert!(is_sheet_metal("iron_sheet"));
}
