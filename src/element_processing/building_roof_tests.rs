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
fn pitched_glass_stays_visible_on_both_shallow_and_steep_slopes() {
    let xz = editor_box();
    let cells = rect_cells(10, 10, 24, 13);
    for (roof, glass) in [
        (RoofType::Gabled, WHITE_STAINED_GLASS),
        (RoofType::Hipped, GLASS),
        (RoofType::Skillion, CYAN_STAINED_GLASS),
    ] {
        let mut editor = test_editor(&xz);
        let mut config = roof_config(&cells);
        config.roof_block = glass;
        match roof {
            RoofType::Gabled => {
                // Shallow pitches normally use slabs.
                config.trim.low_pitch = true;
                generate_gabled_roof(
                    &mut editor,
                    &cells,
                    &config,
                    GableProfile::Standard,
                    &RidgeFrame::grid(true),
                    None,
                );
            }
            RoofType::Hipped => {
                generate_hipped_roof(&mut editor, &cells, &config);
            }
            _ => generate_skillion_roof(&mut editor, &cells, &config, Some("north")),
        }
        assert!(top(&editor, 21, 16) > top(&editor, 21, 10));
        for &(x, z) in &cells {
            let y = top(&editor, x, z);
            assert_eq!(editor.get_block_absolute(x, y, z), Some(glass), "{x},{z}");
        }
    }
}

#[test]
fn mansard_dormers_can_share_an_axis_across_a_wide_roof() {
    let xz = editor_box();
    for turned in [false, true] {
        let cell = |u, v| if turned { (v, u) } else { (u, v) };
        for width in [6, 12] {
            let (w, l) = cell(40, width);
            let cells = rect_cells(10, 10, w, l);
            let mut editor = test_editor(&xz);
            let mut config = roof_config(&cells);
            config.add_dormers = true;
            config.trim.window_phase = Some(2);
            config.trim.window_block = Some(GLASS);
            generate_mansard_roof(&mut editor, &cells, &config, 4);
            let bays = |v| {
                (10..50)
                    .filter(|&u| {
                        let (x, z) = cell(u, v);
                        editor.get_block_absolute(x, BASE + 3, z) == Some(GLASS)
                    })
                    .collect::<Vec<_>>()
            };
            let front = bays(10);
            let back = bays(10 + width - 1);
            assert!(!front.is_empty());
            if width == 12 {
                assert_eq!(front, back);
            } else {
                assert!(back.is_empty(), "keep the ridge clear on narrow wings");
            }
        }
    }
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
        1.0,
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
        .find(|&z| top(&editor, 15, z) > BASE + 1 && top(&editor, 15, z) < top(&editor, 15, z - 1))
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
        1.0,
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
    generate_butterfly_roof(&mut editor, &cells, &config, &RidgeFrame::grid(true));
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
    generate_butterfly_roof(&mut editor, &cells, &config, &RidgeFrame::grid(true));
    assert!(top(&editor, 10, 16) > top(&editor, 12, 16));
    assert_eq!(top(&editor, 12, 12), top(&editor, 12, 18));
    // Both ends show the V.
    assert!(top(&editor, 12, 10) < top(&editor, 10, 10));
    assert!(top(&editor, 12, 21) < top(&editor, 10, 16));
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
            row_runs: crate::element_processing::buildings::no_row_runs(),
            streets: None,
            eras: None,
            bridge_decks: None,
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
        // Two blocks of fall, less than a storey of three.
        let editor = build(2, 0, false, &[]);
        for x in 23..46 {
            for y in 0..2 {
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
        // Mapped, so the storey is there whatever the per-building roll says.
        let editor = build(
            6,
            0,
            false,
            &[
                ("building:levels", "2"),
                ("building:levels:underground", "2"),
            ],
        );
        let below =
            |e: &WorldEditor, x: i32| (0..6).any(|y| name(e, x, y, SOUTH).contains("glass"));
        let glazed: Vec<i32> = (22..=46).filter(|&x| below(&editor, x)).collect();
        assert!(glazed.len() >= 4, "{glazed:?}");
        // Each basement window sits under a ground-floor window, its glass maybe a block back.
        for &x in &glazed {
            assert!(
                (7..12).any(|y| [SOUTH, SOUTH - 1]
                    .iter()
                    .any(|&z| name(&editor, x, y, z).contains("glass"))),
                "no window above {x}"
            );
        }
        // Mapped as having no storey below ground: plinth only.
        let none = build(
            6,
            0,
            false,
            &[
                ("building:levels", "2"),
                ("building:levels:underground", "0"),
            ],
        );
        assert!((22..=46).all(|x| !below(&none, x)));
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

fn gable_with_soffits() -> WorldEditor<'static> {
    let xz: &'static XZBBox = Box::leak(Box::new(editor_box()));
    let cells = rect_cells(10, 10, 12, 9);
    let mut editor = test_editor(xz);
    let mut config = roof_config(&cells);
    config.building_height = 8;
    config.trim.soffit = true;
    config.trim.verge_soffit = true;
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
        generate_gable_chimneys(&mut e, &surface, 0, id, BRICK, &party, 1.0)
            && [(10, 14), (25, 14)]
                .iter()
                .any(|&(x, z)| e.get_block_absolute(x, ridge + 1, z) == Some(BRICK))
    });
    assert!(placed);
    let mut a = test_editor(&xz);
    let mut b = test_editor(&xz);
    generate_gable_chimneys(&mut a, &surface, 0, 1, BRICK, &party, 1.0);
    generate_gable_chimneys(&mut b, &surface, 0, 99, BRICK, &party, 1.0);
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
fn mirrored_neighbours_build_one_shared_stack() {
    let xz = editor_box();
    let gable = |x0: i32| {
        let cells = rect_cells(x0, 10, 12, 9);
        let mut editor = test_editor(&xz);
        let mut config = roof_config(&cells);
        config.building_height = 8;
        generate_gabled_roof(
            &mut editor,
            &cells,
            &config,
            GableProfile::Standard,
            &RidgeFrame::grid(true),
            None,
        )
    };
    // Two houses side by side, x 10..=21 and 22..=33, each with the other as its party wall.
    let (a, b) = (gable(10), gable(22));
    let party_a: FnvHashSet<(i32, i32)> = (10..19).map(|z| (22, z)).collect();
    let party_b: FnvHashSet<(i32, i32)> = (10..19).map(|z| (21, z)).collect();
    let column = |e: &WorldEditor, x: i32| {
        (BASE..BASE + 30)
            .filter(|&y| e.get_block_absolute(x, y, 14) == Some(BRICK))
            .max()
    };
    let ridge = *a.values().max().unwrap();
    let mut shared = 0;
    for (id_a, id_b) in [(1u64, 2u64), (7, 40), (13, 99), (21, 5)] {
        let (mut ea, mut eb) = (test_editor(&xz), test_editor(&xz));
        generate_gable_chimneys(&mut ea, &a, 0, id_a, BRICK, &party_a, 1.0);
        generate_gable_chimneys(&mut eb, &b, 0, id_b, BRICK, &party_b, 1.0);
        // Both halves of the stack on the shared wall, or neither, and of one height.
        assert_eq!(column(&ea, 21), column(&eb, 22), "{id_a} {id_b}");
        assert!(column(&ea, 21).is_none_or(|y| y == ridge + 2));
        shared += usize::from(column(&ea, 21).is_some());
    }
    assert!(shared > 0);
}

#[test]
fn house_chimneys_show_at_most_two_blocks_under_the_cap() {
    let xz = editor_box();
    let free = FnvHashSet::default();
    let walls: FnvHashSet<(i32, i32)> = (0..40).flat_map(|z| [(9, z), (24, z)]).collect();
    // Two crest rows, one, a hip, and a small hip whose stacks can stand a cell below the ridge.
    for (width, depth, hipped) in [(14, 8, false), (14, 9, false), (14, 9, true), (7, 7, true)] {
        let cells = rect_cells(10, 10, width, depth);
        let mut config = roof_config(&cells);
        config.building_height = 8;
        let mut roof = test_editor(&xz);
        let surface = if hipped {
            generate_hipped_roof(&mut roof, &cells, &config)
        } else {
            generate_gabled_roof(
                &mut roof,
                &cells,
                &config,
                GableProfile::Standard,
                &RidgeFrame::grid(true),
                None,
            )
        };
        let ridge = *surface.values().max().unwrap();
        // Each run in an empty editor, so a stack's highest block is its cap.
        let caps = |e: &WorldEditor| -> Vec<((i32, i32), i32)> {
            cells
                .iter()
                .filter_map(|&(x, z)| e.highest_block_between(x, z, 0, 400).map(|y| ((x, z), y)))
                .collect()
        };
        let mut counts = [0; 3];
        for id in 0..30u64 {
            let mut e = test_editor(&xz);
            generate_chimney(&mut e, &surface, BASE, 0, id, None, BRICK);
            for (c, cap) in caps(&e) {
                assert_eq!(cap, surface[&c] + 2, "ridge stack {id} at {c:?}");
                counts[0] += 1;
            }
            if hipped {
                continue;
            }
            let mut e = test_editor(&xz);
            generate_gable_chimneys(&mut e, &surface, 0, id, BRICK, &free, 1.0);
            for (c, cap) in caps(&e) {
                assert_eq!(cap, ridge + 2, "gable stack {id} at {c:?}");
                counts[1] += 1;
            }
            // A block more on a party wall, to clear a neighbour's roof a block higher.
            let mut e = test_editor(&xz);
            generate_gable_chimneys(&mut e, &surface, 0, id, BRICK, &walls, 1.0);
            for (c, cap) in caps(&e) {
                assert_eq!(cap, ridge + 3, "shared stack {id} at {c:?}");
                counts[2] += 1;
            }
        }
        assert!(
            counts[0] > 0 && (hipped || counts[1] > 0 && counts[2] > 0),
            "{counts:?}"
        );
    }
}

#[test]
fn a_turned_ridge_still_finds_its_gable_ends() {
    // A crest stepping across the grid, as on a house turned off the axes.
    let surface: RoofSurface = (10..=26)
        .flat_map(|x| {
            let z = 14 + (x - 10) / 5;
            [((x, z), 30), ((x, z + 4), 26), ((x, z - 4), 26)]
        })
        .collect();
    let (_, _, step, ends) = gable_ridge(&surface).expect("a ridge");
    assert_eq!(step, (1, 0));
    assert!(ends.contains(&((26, 17), (1, 0))));
    assert!(ends.contains(&((10, 14), (-1, 0))));
    let xz = editor_box();
    let placed = (0..20u64).any(|id| {
        let mut e = test_editor(&xz);
        generate_gable_chimneys(&mut e, &surface, 0, id, BRICK, &FnvHashSet::default(), 1.0)
            && (e.get_block_absolute(10, 31, 14) == Some(BRICK)
                || e.get_block_absolute(26, 31, 17) == Some(BRICK))
    });
    assert!(placed);
}

#[test]
fn the_verge_gets_a_soffit_under_the_rule() {
    let soffit = gable_with_soffits();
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
fn humanitarian_wall_tags_name_the_material() {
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
    assert!(is_sheet_metal("iron_sheet"));
}

#[test]
fn clean_outlines_decide_the_rarer_shapes() {
    let ring = |pts: &[(i32, i32)]| -> Vec<ProcessedNode> {
        pts.iter()
            .chain(pts.first())
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: i as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect()
    };
    assert!(near_convex(&ring(&[(0, 0), (30, 2), (28, 22), (-2, 20)])));
    assert!(!near_convex(&ring(&[
        (0, 0),
        (30, 0),
        (30, 10),
        (10, 10),
        (10, 30),
        (0, 30)
    ])));
    // Gablets need a clean outline on the grid, else the roof is hipped; spellings of the common
    // shapes build on any outline; sawtooth teeth only on the grid.
    let grid = ring(&[(0, 0), (20, 0), (20, 12), (0, 12)]);
    let turned = ring(&[(0, 0), (20, 5), (17, 17), (-3, 12)]);
    let jogged = ring(&[(0, 0), (9, 0), (9, 1), (20, 1), (20, 12), (0, 12)]);
    assert_eq!(
        mapped_roof_type("dutch_gabled", &grid, 1.0),
        RoofType::DutchGabled
    );
    assert_eq!(
        mapped_roof_type("dutch_gabled", &turned, 1.0),
        RoofType::Hipped
    );
    assert_eq!(
        mapped_roof_type("dutch_gabled", &jogged, 1.0),
        RoofType::Hipped
    );
    assert_eq!(mapped_roof_type("hipped", &jogged, 1.0), RoofType::Hipped);
    for (spelling, shape) in [
        ("2 faces (pitched)", RoofType::Gabled),
        ("gabled_height_moved", RoofType::Gabled),
        ("equal_hipped", RoofType::Hipped),
    ] {
        assert_eq!(
            mapped_roof_type(spelling, &turned, 1.0),
            shape,
            "{spelling}"
        );
    }
    assert!(!names_a_roof_shape("Mixed") && !names_a_roof_shape("many"));
    assert!(names_a_roof_shape("hipped"));
    assert_eq!(mapped_roof_type("sawtooth", &grid, 1.0), RoofType::Sawtooth);
    assert_eq!(mapped_roof_type("sawtooth", &turned, 1.0), RoofType::Flat);
}

/// A roof's cells and the off-roof cells along its party walls.
type RoofWithParty = (Vec<(i32, i32)>, FnvHashSet<(i32, i32)>);

/// An 8 by 16 rectangle turned `deg` degrees, with party walls at both ends (`ends`) or at one
/// end and one long side.
fn turned_row_house(deg: f64, ends: bool) -> RoofWithParty {
    let (w, l) = (8.0, 16.0);
    let (c, s) = (deg.to_radians().cos(), deg.to_radians().sin());
    let uv = |x: i32, z: i32| {
        let (fx, fz) = (f64::from(x) - 30.0, f64::from(z) - 30.0);
        (fx * c + fz * s, -fx * s + fz * c)
    };
    let inside = |x: i32, z: i32| {
        let (u, v) = uv(x, z);
        u.abs() <= l / 2.0 && v.abs() <= w / 2.0
    };
    let cells: Vec<(i32, i32)> = (10..50)
        .flat_map(|x| (10..50).map(move |z| (x, z)))
        .filter(|&(x, z)| inside(x, z))
        .collect();
    let party = cells
        .iter()
        .flat_map(|&(x, z)| [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)])
        .filter(|&(x, z)| !inside(x, z))
        .filter(|&(x, z)| {
            let (u, v) = uv(x, z);
            if ends {
                u.abs() > l / 2.0 - 0.5
            } else {
                u > l / 2.0 - 0.5 || v > w / 2.0 - 0.5
            }
        })
        .collect();
    (cells, party)
}

#[test]
fn a_turned_row_house_keeps_its_party_walls() {
    let (cells, party) = turned_row_house(30.0, true);
    let footprint: FnvHashSet<(i32, i32)> = cells.iter().copied().collect();
    let (dist, walled) = turned_hip_distances(&cells, &footprint, &party);
    assert!(walled);
    // Along the party walls the roof stands as high as mid-roof: no hip runs down to them.
    let at_party = cells
        .iter()
        .filter(|&&(x, z)| {
            ROOF_SIDES
                .iter()
                .any(|&(dx, dz)| party.contains(&(x + dx, z + dz)))
        })
        .map(|c| dist[c])
        .max()
        .unwrap();
    assert!(at_party >= 3, "{at_party}");
    let plain = eave_distances(&cells);
    assert!(cells.iter().any(|c| plain[c] < dist[c]));
    // Party walls turning a corner leave the hips, as on the grid.
    let (cells, party) = turned_row_house(30.0, false);
    let footprint: FnvHashSet<(i32, i32)> = cells.iter().copied().collect();
    assert!(!turned_hip_distances(&cells, &footprint, &party).1);
}

// Rows a pitch over 1:1 bares are cut from the stone of the stairs beside them.
#[test]
fn a_steep_tile_roof_shows_one_tile() {
    let xz = editor_box();
    let ring = [(10, 10), (29, 10), (29, 19), (10, 19)];
    let cells = rect_cells(10, 10, 20, 10);
    let way = ProcessedWay {
        id: 1,
        nodes: ring
            .iter()
            .chain(ring.first())
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: i as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect(),
        tags: [("building", "house"), ("roof:shape", "gabled")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    };
    for (roof, riser) in [
        (RED_TERRACOTTA, BRICK),
        (BROWN_TERRACOTTA, MUD_BRICKS),
        (GRAY_TERRACOTTA, MUD_BRICKS),
        (WHITE_TERRACOTTA, QUARTZ_BLOCK),
        (BLACK_TERRACOTTA, POLISHED_BLACKSTONE_BRICKS),
    ] {
        let mut editor = test_editor(&xz);
        let trim = RoofTrim {
            attic: Some(7),
            steep_cap: true,
            ..RoofTrim::default()
        };
        generate_roof(
            &mut editor,
            &way,
            BASE - 1,
            8,
            &RoofMembrane::uniform(SMOOTH_STONE),
            STONE_BRICKS,
            None,
            Some(roof),
            RoofType::Gabled,
            &cells,
            0,
            false,
            7,
            false,
            None,
            1.0,
            None,
            trim,
            &[],
        );
        let at = |x: i32, y: i32, z: i32| editor.get_block_absolute(x, y, z).unwrap_or(AIR);
        let mut risers = 0;
        // Clear of the gable ends and eaves, whose fill is the wall's.
        for x in 12..=27 {
            for z in 11..=18 {
                for y in BASE..top(&editor, x, z) {
                    let bare = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|&(dx, dz)| at(x + dx, y, z + dz) == AIR);
                    if bare && at(x, y, z) != AIR {
                        risers += 1;
                        assert_eq!(at(x, y, z), riser, "{roof:?}: bared fill at {x} {y} {z}");
                    }
                }
            }
        }
        assert!(risers > 0, "the roof is no steeper than its stairs");
    }
}

// A roof's full block is its stairs' stone, or its own where thatch or glass is the look.
#[test]
fn every_roofs_full_block_is_cut_like_its_stairs() {
    let mut roofs = crate::block_palette::all_building_palette_blocks();
    roofs.extend(
        ROOF_POOLS
            .iter()
            .flat_map(|pool| pool.iter().map(|&(b, _)| b)),
    );
    roofs.extend([HAY_BALE, GLASS, CYAN_STAINED_GLASS]);
    let mut cut = 0;
    for roof in roofs {
        let full = full_block_like_its_stairs(roof);
        if roof_block_is_its_look(roof) {
            assert_eq!(full, roof, "{roof:?}");
        } else if let Some(stone) = stone_of_stairless(roof) {
            assert_eq!(full, stone, "{roof:?}");
        } else if let Some(stone) = stone_of_stairs(get_stair_block_for_material(roof)) {
            assert_eq!(full, stone, "{roof:?}");
            cut += usize::from(full != roof);
        }
    }
    assert!(cut > 0);
    assert_eq!(full_block_like_its_stairs(BROWN_TERRACOTTA), MUD_BRICKS);
    assert_eq!(full_block_like_its_stairs(HAY_BALE), HAY_BALE);
}

// Roof storeys steepen a roof laid in one pitch; a rambling outline keeps its roof.
#[test]
fn an_attic_sets_the_pitch_only_over_one_pitch() {
    let xz = editor_box();
    let tops = |ring: &[(i32, i32)], cells: &[(i32, i32)], attic: Option<i32>| -> Vec<i32> {
        let way = ProcessedWay {
            id: 1,
            nodes: ring
                .iter()
                .chain(ring.first())
                .enumerate()
                .map(|(i, &(x, z))| ProcessedNode {
                    id: i as u64,
                    tags: Default::default(),
                    x,
                    z,
                })
                .collect(),
            tags: [("building", "house"), ("roof:shape", "gabled")]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        let mut editor = test_editor(&xz);
        let trim = RoofTrim {
            attic,
            steep_cap: true,
            ..RoofTrim::default()
        };
        generate_roof(
            &mut editor,
            &way,
            BASE - 1,
            8,
            &RoofMembrane::uniform(SMOOTH_STONE),
            BRICK,
            None,
            Some(BRICK),
            RoofType::Gabled,
            cells,
            0,
            false,
            7,
            false,
            None,
            1.0,
            None,
            trim,
            &[],
        );
        cells.iter().map(|&(x, z)| top(&editor, x, z)).collect()
    };
    let rise = |t: &[i32]| t.iter().max().unwrap() - t.iter().min().unwrap();
    let rect = rect_cells(10, 10, 20, 10);
    let box_ring = [(10, 10), (29, 10), (29, 19), (10, 19)];
    assert_eq!(rise(&tops(&box_ring, &rect, Some(7))), 7);
    assert!(rise(&tops(&box_ring, &rect, None)) < 7);
    // Cut at one corner, no wing, tent or box to lay one pitch over.
    let cut: Vec<(i32, i32)> = rect_cells(10, 10, 30, 30)
        .into_iter()
        .filter(|&(x, z)| x + z <= 54)
        .collect();
    let cut_ring = [(10, 10), (39, 10), (39, 15), (15, 39), (10, 39)];
    assert_eq!(tops(&cut_ring, &cut, Some(7)), tops(&cut_ring, &cut, None));
    // A corner nicked off leaves a rectangle to pitch, as it would turned.
    let nicked: Vec<(i32, i32)> = rect_cells(10, 10, 20, 10)
        .into_iter()
        .filter(|&(x, z)| x + z <= 44)
        .collect();
    let nicked_ring = [(10, 10), (29, 10), (29, 15), (25, 19), (10, 19)];
    assert_eq!(rise(&tops(&nicked_ring, &nicked, Some(7))), 7);
}
