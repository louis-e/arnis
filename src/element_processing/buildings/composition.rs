//! Composed fronts: a stair section per entrance on slabs of flats, a front laid out about
//! its middle bay, and the street dress kept to the walls seen from the street.

use super::*;

/// A front composed about its middle bay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AxisKit {
    /// The front segment the axis stands on.
    pub seg: usize,
    /// The middle bays stand a block proud.
    pub project: bool,
}

/// What decides an axis.
pub(super) struct AxisInputs<'a> {
    pub tags: &'a HashMap<String, String>,
    pub category: BuildingCategory,
    pub era: ArchEra,
    pub year: Option<i32>,
    pub materials: MaterialRegion,
    pub attached: bool,
    pub seed: u64,
}

fn civic(tags: &HashMap<String, String>, category: BuildingCategory) -> bool {
    matches!(
        category,
        BuildingCategory::School | BuildingCategory::Historic
    ) || tags.get("building").is_some_and(|b| {
        matches!(
            b.as_str(),
            "townhall" | "civic" | "public" | "government" | "museum" | "courthouse"
        )
    }) || tags.get("amenity").is_some_and(|a| {
        matches!(
            a.as_str(),
            "townhall" | "courthouse" | "library" | "school" | "university" | "college"
        )
    })
}

/// Whether a front is composed about its middle bay: on a share of the pre-1914 civic
/// buildings and of Georgian and Federal houses. Never on a front with none of those cues.
pub(super) fn wants_axis(i: &AxisInputs) -> bool {
    let arch = i
        .tags
        .get("building:architecture")
        .map(|a| a.to_ascii_lowercase());
    let georgian = arch
        .as_deref()
        .is_some_and(|a| a.contains("georgian") || a.contains("federal"))
        || (i.year.is_some_and(|y| y <= 1840)
            && matches!(
                i.materials,
                MaterialRegion::NorthAmerica | MaterialRegion::BritishIsles
            ));
    let old = matches!(i.era, ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar)
        && i.year.is_none_or(|y| y < 1914);
    let share = if (georgian && i.category == BuildingCategory::House && !i.attached)
        || (civic(i.tags, i.category) && old)
    {
        0.7
    } else {
        return false;
    };
    element_rng(i.seed ^ 0xA815_C0DE_0000_0001).random_bool(share)
}

/// Whether the middle bays of an axis front also stand a block proud.
pub(super) fn wants_projection(seed: u64) -> bool {
    element_rng(seed ^ 0xA815_C0DE_0000_0002).random_bool(0.4)
}

/// Columns of the front run an axis stands out on: the middle bay, or the middle three of a
/// long front, with the pier column either side. As (run, first pos, last pos, middle bay).
pub(super) fn axis_span(columns: &[WallColumn], seg: usize) -> Option<(usize, i32, i32, i32)> {
    let wc = columns.iter().find(|c| c.seg == seg)?;
    let layout = wc.upper;
    if layout.count < 3 || layout.count % 2 == 0 {
        return None;
    }
    let mid = layout.count / 2;
    let reach = if layout.count >= 7 { 1 } else { 0 };
    let bay_of = |p: i32| match layout.slot(p) {
        BaySlot::Window { bay, .. } => Some(bay),
        _ => None,
    };
    let first = (0..layout.len).find(|&p| bay_of(p) == Some(mid - reach))?;
    let last = (0..layout.len)
        .rev()
        .find(|&p| bay_of(p) == Some(mid + reach))?;
    Some((wc.run, first - 1, last + 1, mid))
}

/// Shifts the columns of a projecting axis a block out of the wall.
pub(super) fn project_axis(columns: &mut [WallColumn], kit: AxisKit) {
    let Some((run, lo, hi, _)) = axis_span(columns, kit.seg) else {
        return;
    };
    for c in columns.iter_mut() {
        if c.run == run && (lo..=hi).contains(&c.pos) {
            c.x += c.normal.0;
            c.z += c.normal.1;
        }
    }
}

/// The cells a projection would stand on, which must be free ground.
pub(super) fn projection_cells(columns: &[WallColumn], seg: usize) -> Vec<(i32, i32)> {
    let Some((run, lo, hi, _)) = axis_span(columns, seg) else {
        return Vec::new();
    };
    columns
        .iter()
        .filter(|c| c.run == run && (lo..=hi).contains(&c.pos))
        .flat_map(|c| [1, 2].map(|d| (c.x + c.normal.0 * d, c.z + c.normal.1 * d)))
        .collect()
}

/// The middle window of the axis front, by its column index along `seg`, and its width.
pub(super) fn axis_door(columns: &[WallColumn], seg: usize) -> Option<(usize, i32)> {
    let (_, _, _, mid) = axis_span(columns, seg)?;
    columns
        .iter()
        .filter(|c| c.seg == seg)
        .enumerate()
        .find_map(|(i, c)| match c.slot() {
            BaySlot::Window { k, width, bay } if bay == mid && k == 0 => Some((i, width)),
            _ => None,
        })
}

/// What decides stair sections.
pub(super) struct StairInputs<'a> {
    pub tags: &'a HashMap<String, String>,
    pub era: ArchEra,
    pub materials: MaterialRegion,
    pub storeys: f64,
    pub scale: f64,
    pub seed: u64,
}

fn eastern(materials: MaterialRegion) -> bool {
    matches!(
        materials,
        MaterialRegion::EastEurope | MaterialRegion::CentralAsia | MaterialRegion::CentralEast
    )
}

/// Whether a building is a slab of flats reached by stairs, one entrance per section:
/// post-war blocks, panel blocks and their kin across Europe, Russia and East Asia.
pub(super) fn stair_block(i: &StairInputs) -> bool {
    let kind = i.tags.get("building").is_some_and(|b| {
        matches!(b.as_str(), "apartments" | "residential" | "dormitory")
            || (b == "yes" && i.tags.contains_key("building:flats"))
    });
    let region = matches!(
        i.materials,
        MaterialRegion::Central
            | MaterialRegion::CentralEast
            | MaterialRegion::BrickNorth
            | MaterialRegion::France
            | MaterialRegion::Nordic
            | MaterialRegion::Mediterranean
            | MaterialRegion::BritishIsles
            | MaterialRegion::EastEurope
            | MaterialRegion::CentralAsia
            | MaterialRegion::EastAsia
            | MaterialRegion::Korea
    );
    let era = match i.era {
        ArchEra::PostWarPanel => true,
        ArchEra::Unknown => true,
        ArchEra::Contemporary => eastern(i.materials),
        _ => false,
    };
    kind && region
        && era
        && (3.0..=12.5).contains(&i.storeys)
        && element_rng(i.seed ^ 0x57A1_25EC_0000_0001).random_bool(0.85)
}

/// New doors for the sections, and the stair columns over every section door.
pub(super) type StairPlan = (Vec<EntrancePlan>, FnvHashSet<(i32, i32)>);

/// Doors and stair columns of a slab's sections, on its longest free wall: a street wall
/// first, then one a path reaches. None where no wall is long enough to be a slab's.
pub(super) fn plan_stair_sections(
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
    inputs: &StairInputs,
    mapped: &[EntrancePlan],
) -> Option<StairPlan> {
    let min_len = (28.0 * inputs.scale).round() as i32;
    let total: i32 = facade.segments.iter().flatten().map(|s| s.len).sum();
    let party: i32 = facade
        .segments
        .iter()
        .flatten()
        .filter(|s| s.class == FacadeClass::Party)
        .map(|s| s.len)
        .sum();
    if total == 0 || party * 10 > total * 3 {
        return None;
    }
    let columns = facade_columns(&element.nodes, config);
    // The wall the doors go in: its run long, straight on the grid.
    let (seg_index, seg) = facade
        .segments
        .iter()
        .enumerate()
        .filter_map(|(i, s)| s.as_ref().map(|s| (i, s)))
        .filter(|(_, s)| s.class != FacadeClass::Party && s.len >= min_len)
        .max_by_key(|(_, s)| (s.class == FacadeClass::Street, s.rank > 0, s.len))?;
    let wall: Vec<&WallColumn> = columns.iter().filter(|c| c.seg == seg_index).collect();
    let layout = wall.first()?.upper;
    if layout.count < 3 || layout.window < 2 {
        return None;
    }
    if !mapped.is_empty() {
        let stairs = stairs_over(element, &columns, facade, mapped, inputs.era);
        return (!stairs.is_empty()).then_some((Vec::new(), stairs));
    }
    // Sections from the flats where they are mapped, else one per 17 m in the east and
    // 14 m elsewhere, as the slabs there measure.
    let levels = inputs
        .tags
        .get("building:levels")
        .and_then(|l| l.trim().parse::<f64>().ok())
        .filter(|&l| l >= 1.0);
    let flats = inputs
        .tags
        .get("building:flats")
        .and_then(|f| f.trim().parse::<f64>().ok());
    let per_landing = if eastern(inputs.materials) { 4.0 } else { 2.0 };
    let span = if eastern(inputs.materials) {
        17.0
    } else {
        14.0
    } * inputs.scale;
    let by_length = (f64::from(layout.len) / span).round().max(1.0);
    let sections = match (flats, levels) {
        (Some(f), Some(l)) => (f / (l * per_landing)).round().clamp(1.0, by_length * 2.0),
        _ => by_length,
    } as i32;
    let sections = sections.clamp(1, layout.count);
    // Each section's stair takes the window bay nearest its middle.
    let bay_centre = |bay: i32| {
        let ps: Vec<i32> = (0..layout.len)
            .filter(|&p| matches!(layout.slot(p), BaySlot::Window { bay: b, .. } if b == bay))
            .collect();
        (ps[0] + ps[ps.len() - 1]) as f64 / 2.0
    };
    let mut bays: Vec<i32> = Vec::new();
    for s in 0..sections {
        let centre = (f64::from(s) + 0.5) * f64::from(layout.len) / f64::from(sections);
        let pick = (0..layout.count)
            .filter(|b| !bays.contains(b))
            .min_by(|&a, &b| {
                (bay_centre(a) - centre)
                    .abs()
                    .total_cmp(&(bay_centre(b) - centre).abs())
            })?;
        bays.push(pick);
    }
    let mut stairs = FnvHashSet::default();
    let mut plans = Vec::new();
    let style = door_style_for(config.category, config.wall_block, inputs.seed);
    for &bay in &bays {
        let cols: Vec<&&WallColumn> = wall
            .iter()
            .filter(|c| matches!(c.slot(), BaySlot::Window { bay: b, .. } if b == bay))
            .collect();
        let door = cols.first()?;
        if cols
            .iter()
            .any(|c| passages.contains(c.x, c.z) || facade.is_party(c.x, c.z))
        {
            continue;
        }
        stairs.extend(cols.iter().map(|c| (c.x, c.z)));
        plans.push(EntrancePlan {
            x: door.x,
            z: door.z,
            normal: seg.normal,
            tangent: seg.tangent,
            // A pair only where the second leaf steps along the grid.
            double: cols.len() >= 2 && (seg.tangent.0 == 0 || seg.tangent.1 == 0),
            style,
            canopy: true,
            lantern: false,
        });
    }
    (!plans.is_empty()).then_some((plans, stairs))
}

/// The stair bays over mapped stair entrances: the window bay the door stands in, or the
/// one beside it.
fn stairs_over(
    element: &ProcessedWay,
    columns: &[WallColumn],
    facade: &FacadePlan,
    mapped: &[EntrancePlan],
    era: ArchEra,
) -> FnvHashSet<(i32, i32)> {
    let mut out = FnvHashSet::default();
    for door in mapped {
        let kind = element
            .nodes
            .iter()
            .find(|n| (n.x, n.z) == (door.x, door.z))
            .and_then(|n| n.tags.get("entrance"))
            .map(String::as_str);
        let stair = match kind {
            Some("staircase") => true,
            Some("yes" | "main" | "home") => {
                matches!(era, ArchEra::PostWarPanel | ArchEra::Unknown)
            }
            _ => false,
        };
        if !stair || facade.is_party(door.x, door.z) {
            continue;
        }
        let Some(at) = columns.iter().find(|c| (c.x, c.z) == (door.x, door.z)) else {
            continue;
        };
        let bay = [0, 1, -1].into_iter().find_map(|d| match at.slot_at(d) {
            BaySlot::Window { bay, width, .. } if width >= 2 => Some(bay),
            _ => None,
        });
        let Some(bay) = bay else {
            continue;
        };
        out.extend(
            columns
                .iter()
                .filter(|c| c.run == at.run)
                .filter(|c| matches!(c.slot(), BaySlot::Window { bay: b, .. } if b == bay))
                .map(|c| (c.x, c.z)),
        );
    }
    out
}

/// Whether row `h` of a stair column is a landing window: two rows across each floor line
/// above the ground storey, half a storey up from the flats' windows.
pub(super) fn landing_row(config: &BuildingConfig, h: i32) -> bool {
    let top = config.start_y_offset + config.building_height;
    let gft = config.ground_floor_top();
    let line = |r: i32| r > gft && r < top - 1 && config.floor_row(r) == 0;
    line(h) || line(h + 1)
}

/// The columns past the street dress: rear walls, and the sides beyond the first bay round
/// the corner off the street.
pub(super) fn plain_columns(
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
) -> FnvHashSet<(i32, i32)> {
    let mut out = FnvHashSet::default();
    for wc in facade_columns(&element.nodes, config).iter() {
        let Some(seg) = facade.segments.get(wc.seg).and_then(|s| s.as_ref()) else {
            continue;
        };
        if seg.class != FacadeClass::Rear {
            continue;
        }
        let wrap = wc.upper.lead + wc.upper.window + wc.upper.pier;
        let near = |node: usize| {
            element
                .nodes
                .get(node)
                .is_some_and(|n| (n.x - wc.x).abs().max((n.z - wc.z).abs()) < wrap)
        };
        if (seg.side[0] && near(wc.seg)) || (seg.side[1] && near(wc.seg + 1)) {
            continue;
        }
        out.insert((wc.x, wc.z));
    }
    out.retain(|&(x, z)| !facade.is_street(x, z));
    out
}

/// Whether a building keeps its street dress off its rear walls: pre-war fabric in rows or
/// of three storeys and more, on most of it.
pub(super) fn plain_rear(
    era: ArchEra,
    dressed: bool,
    region: BuildingRegion,
    attached: bool,
    storeys: f64,
    facade: &FacadePlan,
    seed: u64,
) -> bool {
    (matches!(era, ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar)
        || (era == ArchEra::Unknown && dressed))
        && region != BuildingRegion::Other
        && (attached || storeys >= 3.0)
        && facade.has_any_street
        && element_rng(seed ^ 0x9EA2_0000_0000_0001).random_bool(0.75)
}

#[cfg(test)]
mod tests {
    use super::super::style_tests::test_config;
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::element_processing::building_facade::compute_facade_plan;
    use crate::element_processing::building_test_support::{bitmap_with_rect, rect_way};

    fn plan_for(
        way: &ProcessedWay,
        road: &CoordinateBitmap,
        footprints: &CoordinateBitmap,
    ) -> FacadePlan {
        let cache = FloodFillCache::new();
        let passages = CoordinateBitmap::new_empty();
        let groups = FnvHashMap::default();
        let parts = Default::default();
        let ctx = BuildingContext {
            flood_fill_cache: &cache,
            building_passages: &passages,
            rail_passages: crate::element_processing::railways::RailPassages::none(),
            road_mask: road,
            building_footprints: footprints,
            group_members: &groups,
            relation_part_groups: &parts,
            neighbour_heights: no_neighbour_heights(),
            party_tops: no_party_tops(),
            inset_plan: no_inset_plan(),
            interior_uses:
                crate::element_processing::subprocessor::interior::InteriorUseIndex::empty(),
            streets: None,
            eras: None,
        };
        let xs = way.nodes.iter().map(|n| n.x);
        let zs = way.nodes.iter().map(|n| n.z);
        let (x0, x1) = (xs.clone().min().unwrap(), xs.max().unwrap());
        let (z0, z1) = (zs.clone().min().unwrap(), zs.max().unwrap());
        let own: FnvHashSet<(i32, i32)> = (x0..=x1)
            .flat_map(|x| (z0..=z1).map(move |z| (x, z)))
            .collect();
        compute_facade_plan(way, &ctx, 1.0, &own)
    }

    fn portrait(height: i32) -> BuildingConfig {
        BuildingConfig {
            category: BuildingCategory::Residential,
            bays: WindowArchetype::Portrait.rhythm(),
            ..test_config(height, false, false)
        }
    }

    #[test]
    fn landing_windows_straddle_each_floor_line_above_the_ground_storey() {
        // Ground storey rows 1..=5, floor lines at 6, 10, 14, top 18.
        let config = portrait(18);
        let rows: Vec<i32> = (1..=18).filter(|&h| landing_row(&config, h)).collect();
        assert_eq!(rows, vec![5, 6, 9, 10, 13, 14]);
    }

    #[test]
    fn an_axis_front_has_an_odd_count_of_bays_about_its_middle() {
        let even = BayLayout::plan(26, WindowArchetype::Portrait.rhythm());
        assert_eq!(even.count % 2, 0);
        let odd = even.odd();
        assert_eq!(odd.count, even.count - 1);
        // The same pier at both ends.
        let first = (0..26).find(|&p| odd.slot(p).is_window()).unwrap();
        let last = (0..26).rev().find(|&p| odd.slot(p).is_window()).unwrap();
        assert_eq!(first, 25 - last);
    }

    #[test]
    fn a_slab_gets_a_door_and_a_stair_column_per_section() {
        let xz = XZBBox::rect_from_xz_lengths(120.0, 60.0).unwrap();
        let road = bitmap_with_rect(&xz, 0, 12, 119, 14);
        let footprints = CoordinateBitmap::new(&xz);
        let way = rect_way(5, 20, 20, 79, 31, &[("building", "apartments")]);
        let facade = plan_for(&way, &road, &footprints);
        let config = portrait(18);
        let tags = way.tags.clone();
        let inputs = StairInputs {
            tags: &tags,
            era: ArchEra::PostWarPanel,
            materials: MaterialRegion::Central,
            storeys: 4.0,
            scale: 1.0,
            seed: 1,
        };
        let passages = CoordinateBitmap::new_empty();
        let (doors, stairs) =
            plan_stair_sections(&way, &config, &facade, &passages, &inputs, &[]).unwrap();
        // 60 m at 14 m a section.
        assert_eq!(doors.len(), 4);
        // On the street wall, each a pair under a stair two columns wide.
        assert!(doors.iter().all(|d| d.z == 20 && d.double && d.canopy));
        assert_eq!(stairs.len(), 8);
        assert!(stairs.iter().all(|&(_, z)| z == 20));
        // The sections are spread along the wall.
        let mut xs: Vec<i32> = doors.iter().map(|d| d.x).collect();
        xs.sort_unstable();
        assert!(xs.windows(2).all(|w| w[1] - w[0] >= 10), "{xs:?}");
        // From the mapped flats: 32 flats over 4 storeys, two a landing.
        let mut tags = tags.clone();
        tags.insert("building:flats".into(), "32".into());
        tags.insert("building:levels".into(), "4".into());
        let inputs = StairInputs {
            tags: &tags,
            ..inputs
        };
        let (doors, _) =
            plan_stair_sections(&way, &config, &facade, &passages, &inputs, &[]).unwrap();
        assert_eq!(doors.len(), 4);
        // A short block is no slab.
        let short = rect_way(6, 20, 20, 40, 31, &[("building", "apartments")]);
        let facade = plan_for(&short, &road, &footprints);
        assert!(plan_stair_sections(&short, &config, &facade, &passages, &inputs, &[]).is_none());
    }

    #[test]
    fn the_rear_is_plain_past_the_first_bay_round_the_street_corner() {
        let xz = XZBBox::rect_from_xz_lengths(80.0, 80.0).unwrap();
        let road = bitmap_with_rect(&xz, 0, 12, 79, 14);
        let footprints = CoordinateBitmap::new(&xz);
        let way = rect_way(7, 20, 20, 45, 45, &[("building", "apartments")]);
        let facade = plan_for(&way, &road, &footprints);
        let config = portrait(18);
        let plain = plain_columns(&way, &config, &facade);
        // The street front keeps its dress, the rear has none.
        assert!((21..45).all(|x| !plain.contains(&(x, 20))));
        assert!((21..45).all(|x| plain.contains(&(x, 45))));
        // The east side wraps its first bay off the street corner, then is plain.
        assert!(!plain.contains(&(45, 22)));
        assert!(plain.contains(&(45, 35)));
    }
}
