//! Old row houses where they really stand: painted Victorians, brick and brownstone
//! rows, greystones, bay-and-gables, British terraces and Main Street blocks. One kit
//! per building, repeated per bay and storey.

use super::*;

/// The nineteenth-century row-house tradition of a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tradition {
    /// Painted timber and stucco Victorians: the Bay Area, New Orleans, the Carolina
    /// and Georgia coast, Key West, Cape May.
    Painted,
    /// Brick and brownstone rows of Boston, New York, Philadelphia, Baltimore and Washington.
    EasternRow,
    /// Chicago greystones and brick flats.
    Greystone,
    /// Toronto bay-and-gables.
    BayAndGable,
    /// British Victorian terraces of brick and stucco.
    Terrace,
    /// Painted render terraces: Notting Hill, Brighton, Irish towns.
    PaintedTerrace,
}

impl Tradition {
    fn painted(self) -> bool {
        matches!(self, Tradition::Painted | Tradition::PaintedTerrace)
    }
}

/// The tradition of the generated area and the share of its old row fronts with a bay.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowPlace {
    pub(super) tradition: Tradition,
    pub(super) bay_share: f64,
}

// (south, north, west, east, tradition, bay share)
const PLACES: &[(f64, f64, f64, f64, Tradition, f64)] = &[
    // San Francisco east of the Sunset and outer Richmond.
    (37.735, 37.806, -122.462, -122.395, Tradition::Painted, 0.8),
    // West Oakland, Alameda.
    (37.755, 37.815, -122.300, -122.230, Tradition::Painted, 0.5),
    (29.910, 29.980, -90.140, -90.020, Tradition::Painted, 0.15),
    (32.760, 32.810, -79.960, -79.920, Tradition::Painted, 0.1),
    (32.060, 32.085, -81.110, -81.080, Tradition::Painted, 0.2),
    (24.540, 24.570, -81.820, -81.770, Tradition::Painted, 0.1),
    (38.925, 38.945, -74.935, -74.900, Tradition::Painted, 0.3),
    // Back Bay, South End, Beacon Hill and Bay Village: bow fronts.
    (
        42.330,
        42.370,
        -71.100,
        -71.050,
        Tradition::EasternRow,
        0.55,
    ),
    // Manhattan, Brooklyn and Hoboken: mostly flat fronts.
    (
        40.570,
        40.880,
        -74.050,
        -73.850,
        Tradition::EasternRow,
        0.12,
    ),
    (
        39.900,
        40.000,
        -75.230,
        -75.120,
        Tradition::EasternRow,
        0.05,
    ),
    (
        39.250,
        39.330,
        -76.670,
        -76.550,
        Tradition::EasternRow,
        0.05,
    ),
    (38.880, 38.940, -77.060, -76.980, Tradition::EasternRow, 0.6),
    (41.750, 42.020, -87.800, -87.600, Tradition::Greystone, 0.6),
    (
        43.630,
        43.700,
        -79.480,
        -79.300,
        Tradition::BayAndGable,
        // Its bays are gabled and timber-trimmed; a stone stack reads as a gate, so none.
        0.0,
    ),
    // Notting Hill and North Kensington, Brighton and Hove.
    (
        51.505,
        51.525,
        -0.215,
        -0.190,
        Tradition::PaintedTerrace,
        0.2,
    ),
    (
        50.815,
        50.840,
        -0.200,
        -0.100,
        Tradition::PaintedTerrace,
        0.4,
    ),
];

/// The row tradition at a place, if old rows there have a kit of their own.
pub(crate) fn place_at(lat: f64, lon: f64) -> Option<RowPlace> {
    let listed = PLACES
        .iter()
        .find(|p| (p.0..=p.1).contains(&lat) && (p.2..=p.3).contains(&lon))
        .map(|p| RowPlace {
            tradition: p.4,
            bay_share: p.5,
        });
    if listed.is_some() {
        return listed;
    }
    if MaterialRegion::at(lat, lon) != MaterialRegion::BritishIsles {
        return None;
    }
    // Ireland's towns are rendered in colour; Dublin and Belfast are of brick.
    let ireland = lon < -5.45 && (51.3..55.45).contains(&lat);
    let brick_city = (53.28..53.42).contains(&lat) && (-6.40..-6.10).contains(&lon)
        || (54.53..54.66).contains(&lat) && (-6.05..-5.80).contains(&lon);
    Some(if ireland && !brick_city {
        RowPlace {
            tradition: Tradition::PaintedTerrace,
            bay_share: 0.1,
        }
    } else {
        RowPlace {
            tradition: Tradition::Terrace,
            bay_share: 0.45,
        }
    })
}

/// Painted Victorian walls: one colour per house, from ochre and lavender to sage and cream.
pub(super) const PAINTED_ROW_WALLS: WallPool = &[
    (SMOOTH_SANDSTONE, 9),
    (LIGHT_BLUE_TERRACOTTA, 9),
    (CLAY, 9),
    (WHITE_TERRACOTTA, 8),
    (MUSHROOM_STEM, 8),
];

/// Stucco terraces in warm cream, with the odd pastel house.
pub(super) const PAINTED_TERRACE_WALLS: WallPool = &[
    (MUSHROOM_STEM, 16),
    (SMOOTH_SANDSTONE, 4),
    (WHITE_TERRACOTTA, 5),
    (WHITE_CONCRETE, 3),
    (LIGHT_BLUE_TERRACOTTA, 3),
    (CLAY, 3),
];

/// Whether a wall is one of the painted colours.
pub(super) fn is_painted_wall(wall: Block) -> bool {
    PAINTED_ROW_WALLS
        .iter()
        .chain(PAINTED_TERRACE_WALLS)
        .any(|&(b, _)| b == wall)
}

/// The painted pool an old row house of a painted place draws its wall from; a painted
/// terrace place paints three in five, the rest keep the regional brick and stucco.
pub(super) fn painted_pool(
    ctx: &RoofContext,
    category: BuildingCategory,
    typology: Option<WallTypology>,
    building_height: i32,
    rng: &mut impl Rng,
) -> Option<WallPool> {
    let place = ctx.place?;
    if !place.tradition.painted()
        || !matches!(
            typology,
            Some(WallTypology::House | WallTypology::Traditional)
        )
        || !matches!(
            category,
            BuildingCategory::House
                | BuildingCategory::Residential
                | BuildingCategory::Default
                | BuildingCategory::Commercial
        )
        || f64::from(building_height) > 14.0 * ctx.scale
    {
        return None;
    }
    match place.tradition {
        Tradition::Painted => Some(PAINTED_ROW_WALLS),
        _ => rng.random_bool(0.4).then_some(PAINTED_TERRACE_WALLS),
    }
}

/// Whether an undated house of a painted place counts as dressed fabric: its wall is one
/// of the painted colours and it has storeys of a row house.
pub(super) fn dressed_painted_row(ctx: &RoofContext, wall: Block, storeys: i32) -> bool {
    ctx.place.is_some_and(|p| p.tradition.painted())
        && is_painted_wall(wall)
        && (2..=5).contains(&storeys)
}

/// Whether a kit dresses a painted house.
pub(super) fn painted_kit(kit: &RowKit, wall: Block) -> bool {
    kit.tradition.is_some_and(Tradition::painted) && is_painted_wall(wall)
}

/// One seed for the houses of a street run: the side of the street their fronts face, in
/// stretches of a block or so, so a row shares its kit and trim stone.
pub(super) fn street_seed(element: &ProcessedWay, facade: &FacadePlan) -> Option<u64> {
    let i = facade.front_segment?;
    let s = facade.segments.get(i)?.as_ref()?;
    let (a, b) = (element.nodes.get(i)?, element.nodes.get(i + 1)?);
    let (mx, mz) = ((a.x + b.x) / 2, (a.z + b.z) / 2);
    let n = s.normal;
    // Where the street is, out from the wall, and how far along it.
    let line = mx * n.0 + mz * n.1 + s.road_dist.unwrap_or(0);
    let along = mz * n.0 - mx * n.1;
    let side = ((n.0 + 1) * 3 + n.1 + 1) as u64;
    Some(rooftops::hash2(
        0x57EE_7000_0000_0000 ^ side,
        line.div_euclid(8),
        along.div_euclid(160),
    ))
}

/// A parapet's coping; on a painted house plain grey flashing, never a coloured ring.
pub(super) fn coping(config: &BuildingConfig) -> Block {
    if config
        .row
        .is_some_and(|k| k.tradition.is_some_and(Tradition::painted))
        && is_painted_wall(config.wall_block)
    {
        SMOOTH_STONE_SLAB
    } else {
        rooftops::coping_for(config.wall_block, config.accent_block, config.style_seed)
    }
}

/// How high a bay rises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BayReach {
    /// Up every storey to the top of the wall.
    Full,
    /// Ground and first floor under a sloping cap, as on a British terrace.
    TwoStoreys,
}

/// The kit of one old row house.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RowKit {
    /// None for a Main Street block outside the listed places.
    pub(super) tradition: Option<Tradition>,
    pub(super) bays: Option<BayReach>,
    /// The street front rises over a flat roof to a bracket cornice.
    pub(super) false_front: bool,
    /// A slab hood over every window with a console under either end.
    pub(super) heads: bool,
    /// A trim ledge round the street walls at every floor line.
    pub(super) courses: bool,
    pub(super) doorcase: bool,
    /// The ground floor stands a step up on its plinth, a stair before the door.
    pub(super) stoop: bool,
}

/// What decides a row house's kit.
pub(super) struct KitFacts {
    pub place: Option<RowPlace>,
    pub region: BuildingRegion,
    pub category: BuildingCategory,
    pub era: ArchEra,
    pub storeys: i32,
    pub flat_roof: bool,
    pub attached: bool,
    pub dressed: bool,
    /// Blocks of the street front, 0 without one.
    pub frontage: i32,
    /// Depth of the lot over its frontage: an old shop lot is long and narrow.
    pub depth_ratio: f64,
    pub footprint_m2: f64,
    /// A shop is mapped or the ground floor is a shopfront.
    pub shop: bool,
    /// A plain building of storeys at ground level, in normal condition, not a part or tower.
    pub ordinary: bool,
    pub seed: u64,
    /// `district_seed`, so the houses of one row share their stoops.
    pub district: u64,
}

/// The row kit of a building, if it is an old row house or Main Street block where those
/// kits are real.
pub(super) fn row_kit(f: &KitFacts) -> Option<RowKit> {
    let old = matches!(
        f.era,
        ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar | ArchEra::Unknown
    );
    if !f.ordinary || !old || !f.dressed || f.frontage < 5 || f.footprint_m2 > 1500.0 {
        return None;
    }
    let housing = matches!(
        f.category,
        BuildingCategory::House | BuildingCategory::Residential | BuildingCategory::Default
    );
    let commercial = f.category == BuildingCategory::Commercial
        || (f.shop && f.category == BuildingCategory::Default);
    let tradition = f.place.map(|p| p.tradition).filter(|&t| {
        let (max_storeys, detached_frontage) = match t {
            Tradition::Painted => (4, 12),
            Tradition::EasternRow => (5, 0),
            Tradition::Greystone => (4, 10),
            Tradition::BayAndGable => (3, 10),
            Tradition::Terrace | Tradition::PaintedTerrace => (3, 0),
        };
        housing
            && (2..=max_storeys).contains(&f.storeys)
            && f.footprint_m2 <= 800.0
            && (f.attached || f.frontage <= detached_frontage)
    });
    let main_street = tradition.is_none()
        && f.region == BuildingRegion::NorthAmerica
        && commercial
        && f.attached
        && (2..=4).contains(&f.storeys)
        && f.frontage <= 15
        && f.depth_ratio >= 1.5;
    if tradition.is_none() && !main_street {
        return None;
    }
    let mut rng = element_rng(f.seed ^ 0x2085_4A11_0000_0001);
    let bays = tradition.and_then(|t| {
        let reach = match t {
            Tradition::Terrace | Tradition::PaintedTerrace => BayReach::TwoStoreys,
            _ if f.storeys <= 4 => BayReach::Full,
            _ => return None,
        };
        let share = f.place.map_or(0.0, |p| p.bay_share);
        (f.frontage >= 6 && rng.random_bool(share)).then_some(reach)
    });
    // A false front belongs to the Italianate rows of the West and to Main Street; brick
    // and brownstone rows keep their cornice at the roof line, and a bay rises into it.
    let front_chance = match tradition {
        None => 0.9,
        Some(Tradition::Painted) if bays.is_none() => 0.8,
        Some(_) => 0.0,
    };
    let false_front = f.flat_roof && rng.random_bool(front_chance);
    let (heads_below, courses_below) = match tradition {
        // Main Street windows take hoods; a band would run into the next block's hoods.
        None => (65, 65),
        // A painted front keeps its colour: hoods, never a white band across it.
        Some(Tradition::Painted | Tradition::PaintedTerrace) => (75, 75),
        Some(Tradition::EasternRow) => (55, 80),
        Some(Tradition::Greystone) => (35, 80),
        // Cabbagetown keeps its shutters: a ledge at most.
        Some(Tradition::BayAndGable) => (0, 40),
        Some(_) => (55, 75),
    };
    let roll = rng.random_range(0..100);
    // Doorcases stay with the painted Victorians of the West, where they frame a slim
    // porch; on brick and stucco rows they grew into portals wider than the door.
    let doorcase_chance = match tradition {
        Some(Tradition::Painted) => 0.85,
        _ => 0.0,
    };
    let doorcase = rng.random_bool(doorcase_chance);
    let stoop_chance = match tradition {
        Some(Tradition::EasternRow) => 0.85,
        Some(Tradition::PaintedTerrace) => 0.7,
        Some(Tradition::BayAndGable) => 0.5,
        Some(_) => 0.6,
        None => 0.0,
    };
    let stoop =
        doorcase && element_rng(f.district ^ 0x2085_4A11_0000_0002).random_bool(stoop_chance);
    Some(RowKit {
        tradition,
        bays,
        false_front,
        heads: roll < heads_below,
        courses: (heads_below..courses_below).contains(&roll),
        doorcase,
        stoop,
    })
}

/// One projecting bay: wall columns `from..=to` of one straight run, and its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Bay {
    run: usize,
    from: i32,
    to: i32,
    /// First and last wall row it covers.
    bottom: i32,
    top: i32,
    reach: BayReach,
}

/// Columns of one run in order along it, one per position.
fn run_columns(columns: &[WallColumn], run: usize) -> Vec<WallColumn> {
    let mut out: Vec<WallColumn> = columns.iter().filter(|c| c.run == run).copied().collect();
    out.sort_by_key(|c| c.pos);
    out.dedup_by_key(|c| c.pos);
    out
}

/// Bays of the street front: one per window bay clear of the door, at most one per seven
/// columns, kept apart, farthest from the door first. A bay starts at the ground where the
/// front stands back from the street and the ground floor is no shop, else on corbels at
/// the first floor line.
pub(super) fn plan_bays(
    editor: &WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    road_mask: &CoordinateBitmap,
    footprints: &CoordinateBitmap,
    passages: &CoordinateBitmap,
) -> Vec<Bay> {
    let Some(reach) = config.row.and_then(|k| k.bays) else {
        return Vec::new();
    };
    let Some(front) = facade.front_segment else {
        return Vec::new();
    };
    // A fire escape takes the front instead.
    if !config.punched_windows() || config.fire_escape {
        return Vec::new();
    }
    let columns = facade_columns(&element.nodes, config);
    let Some(run) = columns.iter().find(|c| c.seg == front).map(|c| c.run) else {
        return Vec::new();
    };
    let cols = run_columns(&columns, run);
    let len = cols.len() as i32;
    if len < 6 || cols.iter().any(|c| c.stepped || c.normal == (0, 0)) {
        return Vec::new();
    }
    let n = cols[0].normal;
    // A bay may stand against the party line at either end of the front.
    let clear = |c: &WallColumn| {
        let out = [(c.x + n.0, c.z + n.1), (c.x + 2 * n.0, c.z + 2 * n.1)];
        (!facade.is_party(c.x, c.z) || c.pos == 0 || c.pos == len - 1)
            && !passages.contains(c.x, c.z)
            && out
                .iter()
                .all(|&(x, z)| !editor.on_carriageway(x, z) && !footprints.contains(x, z))
    };
    let doors: Vec<i32> = cols
        .iter()
        .filter(|c| facade.is_door(c.x, c.z))
        .map(|c| c.pos)
        .collect();
    // Window spans: (from, to) with a pier either side.
    let mut spans: Vec<(i32, i32)> = Vec::new();
    for c in &cols {
        if let BaySlot::Window { k: 0, width, .. } = c.slot() {
            let (from, to) = (c.pos - 1, c.pos + width);
            if width >= 2 && from >= 0 && to < len {
                spans.push((from, to));
            }
        }
    }
    let door_gap = |&(from, to): &(i32, i32)| {
        doors
            .iter()
            .map(|&d| (from - d).max(d - to))
            .min()
            .unwrap_or(i32::MAX)
    };
    // Open to the street either side too: never in the corner of a wing.
    let t = (cols[1].x - cols[0].x, cols[1].z - cols[0].z);
    let open_beside = |&(from, to): &(i32, i32)| {
        let (a, b) = (cols[from as usize], cols[to as usize]);
        [(a.x - t.0, a.z - t.1), (b.x + t.0, b.z + t.1)]
            .iter()
            .all(|&(x, z)| !footprints.contains(x + n.0, z + n.1))
    };
    spans.retain(|s| {
        door_gap(s) >= 3 && open_beside(s) && cols[s.0 as usize..=s.1 as usize].iter().all(&clear)
    });
    spans.sort_by_key(|s| std::cmp::Reverse((door_gap(s).min(64), s.0)));
    // One bay, or on a long front a pair mirrored about its middle.
    let mut chosen: Vec<(i32, i32)> = Vec::new();
    if len >= 14 {
        let mut by_pos = spans.clone();
        by_pos.sort_unstable();
        'pair: for (i, &a) in by_pos.iter().enumerate() {
            for &b in by_pos[i + 1..].iter().rev() {
                if b.0 > a.1 + 2 && (a.0 - (len - 1 - b.1)).abs() <= 1 {
                    chosen = vec![a, b];
                    break 'pair;
                }
            }
        }
    }
    if chosen.is_empty() {
        chosen.extend(spans.first());
    }
    let gft = config.ground_floor_top();
    let top_h = config.start_y_offset + config.building_height;
    let shop = config.shopfront_column(cols[0].facade(facade));
    // Over a sidewalk a bay starts at the first floor.
    let set_back = chosen.iter().all(|&(from, to)| {
        cols[from as usize..=to as usize]
            .iter()
            .all(|c| !road_mask.contains(c.x + n.0, c.z + n.1))
    });
    let from_ground = set_back && !shop && config.ground == GroundFloor::Plain;
    let bottom = if from_ground {
        config.start_y_offset + 1
    } else {
        gft + 1
    };
    let top = match reach {
        BayReach::Full => top_h,
        BayReach::TwoStoreys => (gft + config.floor_cycle).min(top_h - 1),
    };
    // Two storeys at least, or it is a box stuck on the wall.
    if top - bottom + 1 < 2 * config.floor_cycle || (reach == BayReach::TwoStoreys && !from_ground)
    {
        return Vec::new();
    }
    // Glass on every storey and over half its face, or from the street it reads as a box.
    let storeys_glazed = |&(from, _): &(i32, i32)| {
        let col = cols[from as usize + 1].facade(facade);
        let mut h = bottom;
        while h <= top {
            let storey_top = (h + config.floor_cycle - 1).min(top);
            if !(h..=storey_top).any(|y| glazed_at(y, config, col)) {
                return false;
            }
            h = storey_top + 1;
        }
        let from = bottom.max(config.start_y_offset + config.base_course_rows() + 1);
        let glazed = (from..=top).filter(|&y| glazed_at(y, config, col)).count() as i32;
        2 * glazed > top - from
    };
    chosen.retain(storeys_glazed);
    chosen
        .into_iter()
        .map(|(from, to)| Bay {
            run,
            from,
            to,
            bottom,
            top,
            reach,
        })
        .collect()
}

/// Marks the wall columns behind the bays, which every other facade pass leaves alone.
pub(super) fn mark_bays(
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &mut FacadePlan,
    bays: &[Bay],
) {
    let columns = facade_columns(&element.nodes, config);
    for bay in bays {
        for c in columns.iter().filter(|c| c.run == bay.run) {
            if (bay.from..=bay.to).contains(&c.pos) {
                facade.bay_columns.insert((c.x, c.z));
            }
        }
    }
}

/// The cells of a ring one block round a bay at one row: the front, then each side with
/// its outer corner where the front goes on past the bay, each with the outward facing its
/// stair takes.
fn ring_cells(
    cols: &[WallColumn],
    bay: &Bay,
    out: i32,
    facade: &FacadePlan,
) -> Vec<((i32, i32), &'static str)> {
    let n = cols[0].normal;
    let along = |p: i32| cols.get(p as usize).map(|c| (c.x, c.z));
    let (Some(a), Some(b)) = (along(bay.from), along(bay.to)) else {
        return Vec::new();
    };
    let t = ((b.0 - a.0).signum(), (b.1 - a.1).signum());
    let front = facing_for_normal(n.0, n.1);
    let mut cells = Vec::new();
    for p in bay.from..=bay.to {
        if let Some((x, z)) = along(p) {
            cells.push(((x + n.0 * (out + 1), z + n.1 * (out + 1)), front));
        }
    }
    for (end, dir, beside) in [(a, (-t.0, -t.1), bay.from - 1), (b, t, bay.to + 1)] {
        if cols
            .get(beside as usize)
            .filter(|_| beside >= 0)
            .is_none_or(|c| facade.is_party(c.x, c.z))
        {
            continue;
        }
        let side = facing_for_normal(dir.0, dir.1);
        for d in 1..=out + 1 {
            cells.push(((end.0 + dir.0 + n.0 * d, end.1 + dir.1 + n.1 * d), side));
        }
    }
    cells
}

/// Builds the bays: piers and glass a block out from the wall, the room opened into them,
/// a dark cap round each floor line, corbels under a bay that starts above the ground and
/// a sloping cap over one that stops below the top.
pub(super) fn build_bays(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    bays: &[Bay],
) {
    if config.row.is_none() {
        return;
    }
    let abs = config.abs_terrain_offset;
    let columns = facade_columns(&element.nodes, config);
    let base = config.base_course_block.unwrap_or(STONE_BRICKS);
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    for bay in bays {
        let cols = run_columns(&columns, bay.run);
        let n = cols[0].normal;
        let outward = facing_for_normal(n.0, n.1);
        for p in bay.from..=bay.to {
            let c = cols[p as usize];
            let col = c.facade(facade);
            let (bx, bz) = (c.x + n.0, c.z + n.1);
            let end = p == bay.from || p == bay.to;
            // A bay on the ground stands on the plinth, down to the terrain.
            if bay.bottom == config.start_y_offset + 1 {
                let descent = feature_descent(editor, config, c.x, c.z, bx, bz);
                for h in (config.start_y_offset + 1 - descent)..=config.start_y_offset {
                    editor.set_block_absolute(base, bx, h + abs, bz, None, Some(&[]));
                }
            }
            for h in bay.bottom..=bay.top {
                let glazed = !end && glazed_at(h, config, col);
                let plinth = bay.bottom == config.start_y_offset + 1
                    && h <= config.start_y_offset + config.base_course_rows()
                    && !glazed;
                let block = if plinth {
                    base
                } else if end {
                    config.trim_block
                } else if glazed {
                    config.window_block
                } else {
                    config.wall_block
                };
                editor.set_block_absolute(block, bx, h + abs, bz, None, Some(&[]));
                if glazed {
                    // The room opens into the bay.
                    editor.set_block_absolute(AIR, c.x, h + abs, c.z, None, Some(&[]));
                    let inner = (c.x - n.0, c.z - n.1);
                    if editor
                        .get_block_absolute(inner.0, h + abs, inner.1)
                        .is_some_and(|b| b == config.window_block || b == GLASS)
                    {
                        editor.set_block_absolute(AIR, inner.0, h + abs, inner.1, None, Some(&[]));
                    }
                }
            }
            if bay.bottom > config.start_y_offset + 1 {
                // Corbels carry a bay that starts above the ground.
                let corbel = upside_down_stair(trim_stair(config.trim_block), outward);
                editor.set_block_with_properties_absolute(
                    corbel,
                    bx,
                    bay.bottom - 1 + abs,
                    bz,
                    Some(&[AIR]),
                    None,
                );
                placed.push((bx, bay.bottom - 1 + abs, bz));
            }
        }
        if bay.reach == BayReach::TwoStoreys {
            // A sloping cap in the trim stone, high against the wall.
            let slope = create_stair_with_properties(
                trim_stair(config.trim_block),
                stair_facing_toward(-n.0, -n.1),
                StairShape::Straight,
            );
            for p in bay.from..=bay.to {
                let c = cols[p as usize];
                editor.set_block_with_properties_absolute(
                    slope.clone(),
                    c.x + n.0,
                    bay.top + 1 + abs,
                    c.z + n.1,
                    Some(&[AIR]),
                    None,
                );
            }
        }
    }
    settle_stair_corners(editor, &placed);
}

/// Crowns the bays that reach the top of the wall: the cornice runs out round each one and
/// a cap of trim slabs covers it, where no eave does.
pub(super) fn crown_bays(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    bays: &[Bay],
    sloped: bool,
) {
    let abs = config.abs_terrain_offset;
    let columns = facade_columns(&element.nodes, config);
    let stair = trim_stair(config.trim_block);
    let cap = rooftops::bottom_slab(trim_slab(config.trim_block));
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    for bay in bays.iter().filter(|b| b.reach == BayReach::Full) {
        let cols = run_columns(&columns, bay.run);
        let n = cols[0].normal;
        let h = bay.top;
        for ((x, z), facing) in ring_cells(&cols, bay, 1, facade) {
            editor.set_block_with_properties_absolute(
                upside_down_stair(stair, facing),
                x,
                h + abs,
                z,
                Some(&[AIR]),
                None,
            );
            placed.push((x, h + abs, z));
            if !sloped {
                editor.set_block_with_properties_absolute(
                    cap.clone(),
                    x,
                    h + 1 + abs,
                    z,
                    Some(&[AIR]),
                    None,
                );
            }
        }
        for p in (bay.from..=bay.to).filter(|_| !sloped) {
            let c = cols[p as usize];
            editor.set_block_with_properties_absolute(
                cap.clone(),
                c.x + n.0,
                h + 1 + abs,
                c.z + n.1,
                Some(&[AIR]),
                None,
            );
        }
    }
    settle_stair_corners(editor, &placed);
}

/// The stair facing whose high side is toward (dx, dz).
fn stair_facing_toward(dx: i32, dz: i32) -> StairFacing {
    match (dx, dz) {
        (1, _) => StairFacing::East,
        (-1, _) => StairFacing::West,
        (_, 1) => StairFacing::South,
        _ => StairFacing::North,
    }
}

/// The false front of a flat-roofed row house or Main Street block: the street walls rise
/// two rows over the roof to a cornice on evenly spaced brackets, with a return round a
/// free corner. One flat ring, its corners closed.
pub(super) fn false_front(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
    footprints: &CoordinateBitmap,
) {
    let Some(kit) = config.row else {
        return;
    };
    if !kit.false_front {
        return;
    }
    let abs = config.abs_terrain_offset;
    let top_h = config.start_y_offset + config.building_height;
    let base_top = top_h + 3;
    let columns = facade_columns(&element.nodes, config);
    let runs = columns.iter().map(|c| c.run + 1).max().unwrap_or(0);
    // The street fronts rise, with a short return round a free corner.
    let Some(front_run) = facade
        .front_segment
        .and_then(|f| columns.iter().find(|c| c.seg == f))
        .map(|c| c.run)
    else {
        return;
    };
    if run_columns(&columns, front_run).len() < 5 {
        return;
    }
    let street_run: Vec<bool> = (0..runs)
        .map(|r| {
            r == front_run
                || columns.iter().any(|c| {
                    c.run == r
                        && facade
                            .segments
                            .get(c.seg)
                            .and_then(|s| s.as_ref())
                            .is_some_and(|s| s.class == FacadeClass::Street)
                })
        })
        .collect();
    let stair = trim_stair(config.trim_block);
    let cap = rooftops::bottom_slab(trim_slab(config.trim_block));
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    // Per wall cell: the normal and cornice height of each front it carries.
    type Faces = Vec<((i32, i32), i32)>;
    let mut fronts: FnvHashMap<(i32, i32), Faces> = FnvHashMap::default();
    for r in 0..runs {
        let cols = run_columns(&columns, r);
        let len = cols.len() as i32;
        if len == 0 || cols[0].normal == (0, 0) {
            continue;
        }
        let prev = street_run[(r + runs - 1) % runs];
        let next = street_run[(r + 1) % runs];
        for c in &cols {
            let kept = street_run[r]
                || (c.pos <= 1 && prev && runs > 1)
                || (c.pos >= len - 2 && next && runs > 1);
            if !kept || facade.is_party(c.x, c.z) || passages.contains(c.x, c.z) || c.stepped {
                continue;
            }
            let n = c.normal;
            // Off the front it rises only over open air, never over a neighbour's roof.
            if r != front_run && footprints.contains(c.x + n.0, c.z + n.1) {
                continue;
            }
            let top = base_top;
            for h in (top_h + 2)..=top {
                editor.set_block_absolute(config.wall_block, c.x, h + abs, c.z, None, Some(&[]));
            }
            let (fx, fz) = (c.x + n.0, c.z + n.1);
            let facing = facing_for_normal(n.0, n.1);
            // Brackets every other block along the front, clear of its ends.
            if r == front_run && c.pos > 0 && c.pos < len - 1 && c.pos % 2 == 1 {
                editor.set_block_with_properties_absolute(
                    upside_down_stair(stair, facing),
                    fx,
                    top - 1 + abs,
                    fz,
                    Some(&[AIR]),
                    None,
                );
                placed.push((fx, top - 1 + abs, fz));
            }
            editor.set_block_with_properties_absolute(
                upside_down_stair(stair, facing),
                fx,
                top + abs,
                fz,
                Some(&[AIR]),
                None,
            );
            placed.push((fx, top + abs, fz));
            for (x, z) in [(c.x, c.z), (fx, fz)] {
                editor.set_block_with_properties_absolute(
                    cap.clone(),
                    x,
                    top + 1 + abs,
                    z,
                    None,
                    Some(&[]),
                );
            }
            fronts.entry((c.x, c.z)).or_default().push((n, top));
        }
    }
    // A convex corner column faces two ways: the cornice closes over the cell between.
    let ring: FnvHashSet<(i32, i32)> = columns.iter().map(|c| (c.x, c.z)).collect();
    for ((x, z), faces) in &fronts {
        for (i, &(a, top)) in faces.iter().enumerate() {
            for &(b, _) in &faces[i + 1..] {
                if a.0 * b.0 + a.1 * b.1 != 0
                    || ring.contains(&(x + a.0, z + a.1))
                    || ring.contains(&(x + b.0, z + b.1))
                {
                    continue;
                }
                let (cx, cz) = (x + a.0 + b.0, z + a.1 + b.1);
                editor.set_block_with_properties_absolute(
                    upside_down_stair(stair, facing_for_normal(a.0, a.1)),
                    cx,
                    top + abs,
                    cz,
                    Some(&[AIR]),
                    None,
                );
                placed.push((cx, top + abs, cz));
                editor.set_block_with_properties_absolute(
                    cap.clone(),
                    cx,
                    top + 1 + abs,
                    cz,
                    Some(&[AIR]),
                    None,
                );
            }
        }
    }
    settle_stair_corners(editor, &placed);
}

/// A hood over every street window two wide or more: a row of upside-down trim stairs a
/// pier wider than the glass either side, whole or not at all. Never beside a bay or at
/// the very ends of a front.
pub(super) fn window_heads(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
) {
    if !config.row.is_some_and(|k| k.heads) {
        return;
    }
    let abs = config.abs_terrain_offset;
    let top_h = config.start_y_offset + config.building_height;
    let stair = trim_stair(config.trim_block);
    let columns = facade_columns(&element.nodes, config);
    let runs = columns.iter().map(|c| c.run + 1).max().unwrap_or(0);
    let mut placed: Vec<(i32, i32, i32)> = Vec::new();
    for r in 0..runs {
        let cols = run_columns(&columns, r);
        let len = cols.len() as i32;
        for c in &cols {
            let BaySlot::Window { k: 0, width, .. } = c.slot() else {
                continue;
            };
            let (from, to) = (c.pos - 1, c.pos + width);
            if width < 2 || from < 1 || to > len - 2 {
                continue;
            }
            let span = &cols[from as usize..=to as usize];
            if span.iter().any(|w| {
                !street_segment(facade, w.seg)
                    || w.stepped
                    || facade.is_bay(w.x, w.z)
                    || facade.is_door(w.x, w.z)
                    || front_blocked(w, config, passages, facade, None)
            }) || [cols[(from - 1) as usize], cols[(to + 1) as usize]]
                .iter()
                .any(|w| facade.is_bay(w.x, w.z))
            {
                continue;
            }
            let col = c.facade(facade);
            if config.shopfront_column(col) {
                continue;
            }
            let facing = facing_for_normal(c.normal.0, c.normal.1);
            for h in (config.ground_floor_top() + 2).min(config.start_y_offset + 3)..=top_h {
                if !(glazed_at(h - 1, config, col) && !glazed_at(h, config, col)) {
                    continue;
                }
                let cells: Vec<(i32, i32)> = span
                    .iter()
                    .map(|w| (w.x + w.normal.0, w.z + w.normal.1))
                    .collect();
                if cells.iter().any(|&(x, z)| {
                    editor
                        .get_block_absolute(x, h + abs, z)
                        .is_some_and(|b| b != AIR)
                }) {
                    continue;
                }
                for (x, z) in cells {
                    editor.set_block_with_properties_absolute(
                        upside_down_stair(stair, facing),
                        x,
                        h + abs,
                        z,
                        Some(&[AIR]),
                        None,
                    );
                    placed.push((x, h + abs, z));
                }
            }
        }
    }
    settle_stair_corners(editor, &placed);
}

/// A doorcase round each street door: a pilaster on the pier either side of the door's
/// bay one block out, a lintel right over the door, and a cornice slab above, a block
/// wider each side; glass of the bay above the door is walled up behind them. Built whole
/// on solid footing, clear of any bay, or not at all.
pub(super) fn doorcases(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    plans: &[EntrancePlan],
) {
    let Some(kit) = config.row.filter(|k| k.doorcase) else {
        return;
    };
    if config.ground != GroundFloor::Plain {
        return;
    }
    let abs = config.abs_terrain_offset;
    let start = config.start_y_offset;
    let painted =
        kit.tradition.is_some_and(Tradition::painted) && is_painted_wall(config.wall_block);
    let pilaster = if painted {
        make_prop_block(QUARTZ_PILLAR, &[("axis", "y")])
    } else {
        BlockWithProperties::simple(config.trim_block)
    };
    let capital = if painted {
        POLISHED_DIORITE
    } else {
        config.trim_block
    };
    let cap = rooftops::bottom_slab(trim_slab(config.trim_block));
    let base = config.base_course_block.unwrap_or(STONE_BRICKS);
    let columns = facade_columns(&element.nodes, config);
    for plan in plans {
        let Some(door) = columns
            .iter()
            .find(|c| (c.x, c.z) == (plan.x, plan.z) && c.normal == plan.normal)
        else {
            continue;
        };
        let cols = run_columns(&columns, door.run);
        let len = cols.len() as i32;
        // The door's bay: the door and any side light, between two piers.
        let BaySlot::Window { k, width, .. } = door.slot() else {
            continue;
        };
        if width > 3 {
            continue;
        }
        let (left, right) = (door.pos - k - 1, door.pos - k + width);
        // The frame stays off the house's end columns.
        if left < 1 || right > len - 2 {
            continue;
        }
        // The door is two high; the lintel caps the pilasters on the row over it.
        let head = start + 3;
        let gft = config.ground_floor_top();
        if gft < head + 1 {
            continue;
        }
        if (left..=right).any(|p| facade.is_party(cols[p as usize].x, cols[p as usize].z))
            || ((left - 1)..=(right + 1))
                .filter(|p| (0..len).contains(p))
                .any(|p| facade.is_bay(cols[p as usize].x, cols[p as usize].z))
        {
            continue;
        }
        let n = plan.normal;
        let facing = facing_for_normal(n.0, n.1);
        let front = |p: i32| {
            let c = cols[p as usize];
            (c.x + n.0, c.z + n.1)
        };
        // No glass behind a pilaster.
        let glass = [left, right].iter().any(|&p| {
            let col = cols[p as usize].facade(facade);
            ((start + 1)..=(head + 1)).any(|h| glazed_at(h, config, col))
        });
        if glass {
            continue;
        }
        // Each pilaster stands on the ground within a few blocks, on a plinth down to it.
        let footing = |editor: &WorldEditor, (x, z): (i32, i32)| {
            let ground = editor.get_absolute_y(x, 0, z) - abs;
            let depth = (start + 1 - ground).max(1);
            (depth <= 6).then_some(depth)
        };
        let (Some(fl), Some(fr)) = (footing(editor, front(left)), footing(editor, front(right)))
        else {
            continue;
        };
        // Sills, hoods, window boxes and plants inside the frame give way to it; walls,
        // logs and posts do not.
        let ledge = |b: Block| {
            let name = b.name();
            [
                "_slab",
                "_stairs",
                "_trapdoor",
                "_leaves",
                "_carpet",
                "_tulip",
                "flower",
            ]
            .iter()
            .any(|t| name.ends_with(t))
                || name.starts_with("potted_")
                || matches!(
                    name,
                    "short_grass"
                        | "tall_grass"
                        | "fern"
                        | "poppy"
                        | "dandelion"
                        | "cornflower"
                        | "oxeye_daisy"
                        | "azure_bluet"
                        | "allium"
                        | "blue_orchid"
                )
        };
        let rows = (start + 1)..=(head + 1);
        let blocked = (left..=right).any(|p| {
            let (x, z) = front(p);
            rows.clone().any(|h| {
                editor
                    .get_block_absolute(x, h + abs, z)
                    .is_some_and(|b| b != AIR && !ledge(b))
            })
        });
        // A neighbour's doorcase close by, at whatever height: two would crowd each other.
        let t = (cols[1].x - cols[0].x, cols[1].z - cols[0].z);
        let (lx, lz) = front(left);
        let (rx, rz) = front(right);
        let crowded = (1..=3).any(|k| {
            [(lx - t.0 * k, lz - t.1 * k), (rx + t.0 * k, rz + t.1 * k)]
                .iter()
                .any(|&(x, z)| {
                    (start - 1..=head + 2).any(|h| {
                        editor.get_block_absolute(x, h + abs, z).is_some_and(|b| {
                            b == QUARTZ_PILLAR || b == capital || b == pilaster.block
                        })
                    })
                })
        });
        if blocked || crowded {
            continue;
        }
        for p in left..=right {
            let (x, z) = front(p);
            for h in rows.clone() {
                editor.set_block_absolute(AIR, x, h + abs, z, None, Some(&[]));
            }
        }
        for p in (left + 1)..right {
            let c = cols[p as usize];
            for h in head..=gft {
                if editor
                    .get_block_absolute(c.x, h + abs, c.z)
                    .is_some_and(|b| b == config.window_block || b == GLASS)
                {
                    editor.set_block_absolute(
                        config.wall_block,
                        c.x,
                        h + abs,
                        c.z,
                        None,
                        Some(&[]),
                    );
                }
            }
        }
        for (p, depth) in [(left, fl), (right, fr)] {
            let (x, z) = front(p);
            for h in (start + 2 - depth)..=start {
                editor.set_block_absolute(base, x, h + abs, z, Some(&[AIR]), None);
            }
            for h in (start + 1)..head {
                editor.set_block_with_properties_absolute(
                    pilaster.clone(),
                    x,
                    h + abs,
                    z,
                    None,
                    Some(&[]),
                );
            }
            editor.set_block_absolute(capital, x, head + abs, z, None, Some(&[]));
        }
        for p in (left + 1)..right {
            let (x, z) = front(p);
            editor.set_block_with_properties_absolute(
                upside_down_stair(trim_stair(config.trim_block), facing),
                x,
                head + abs,
                z,
                None,
                Some(&[]),
            );
        }
        // The cornice slab reaches a block past each pilaster, short of a bay.
        let bay_at =
            |p: i32| (0..len).contains(&p) && facade.is_bay(cols[p as usize].x, cols[p as usize].z);
        for p in (left - 1)..=(right + 1) {
            if (p < left && bay_at(p - 1)) || (p > right && bay_at(p + 1)) {
                continue;
            }
            let (x, z) = front(p);
            editor.set_block_with_properties_absolute(
                cap.clone(),
                x,
                head + 1 + abs,
                z,
                Some(&[AIR]),
                None,
            );
        }
    }
}

/// Whether a painted row house paints its door crimson, as nearly half of them do.
pub(super) fn painted_door(config: &BuildingConfig, seed: u64) -> bool {
    config
        .row
        .is_some_and(|k| k.tradition.is_some_and(Tradition::painted))
        && is_painted_wall(config.wall_block)
        && element_rng(seed ^ 0x2085_4A11_0000_0003).random_bool(0.45)
}

/// Whether the kit is a Main Street block's.
pub(super) fn main_street(config: &BuildingConfig) -> bool {
    config.row.is_some_and(|k| k.tradition.is_none())
}

/// A Main Street block stands between two pilasters, one at each end of its street front,
/// a block proud in the trim stone from the plinth to a capital of cut stone under the
/// cornice; a row of blocks reads as pairs of them.
pub(super) fn pilasters(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    passages: &CoordinateBitmap,
    fronted: bool,
) {
    if !main_street(config) {
        return;
    }
    let abs = config.abs_terrain_offset;
    // Under a false front the piers rise to its cornice.
    let top_h = config.start_y_offset + config.building_height + if fronted { 2 } else { 0 };
    let capital = match config.trim_block {
        SMOOTH_SANDSTONE | SANDSTONE => CUT_SANDSTONE,
        QUARTZ_BLOCK => CHISELED_QUARTZ_BLOCK,
        other => other,
    };
    let columns = facade_columns(&element.nodes, config);
    let runs = columns.iter().map(|c| c.run + 1).max().unwrap_or(0);
    for r in 0..runs {
        let cols = run_columns(&columns, r);
        let len = cols.len() as i32;
        if len < 6 {
            continue;
        }
        for c in cols.iter().filter(|c| c.pos == 0 || c.pos == len - 1) {
            if !street_segment(facade, c.seg)
                || c.stepped
                || front_blocked(c, config, passages, facade, None)
            {
                continue;
            }
            let (fx, fz) = (c.x + c.normal.0, c.z + c.normal.1);
            for h in (config.start_y_offset + 1)..top_h {
                editor.set_block_absolute(config.wall_block, fx, h + abs, fz, Some(&[AIR]), None);
            }
            editor.set_block_absolute(capital, fx, top_h + abs, fz, Some(&[AIR]), None);
        }
    }
}

/// What closes a front garden on the sidewalk.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Open,
    /// Iron bars between dark posts.
    Railing,
    /// A low wall of this wall block.
    LowWall(Block),
}

fn boundary_for(tradition: Tradition, painted: bool) -> Boundary {
    match tradition {
        Tradition::EasternRow | Tradition::Greystone | Tradition::BayAndGable => Boundary::Railing,
        Tradition::Terrace if !painted => Boundary::LowWall(STONE_BRICK_WALL),
        Tradition::Terrace | Tradition::PaintedTerrace => Boundary::LowWall(SANDSTONE_WALL),
        // A Victorian of the West sits behind its steps, unfenced.
        Tradition::Painted => Boundary::Open,
    }
}

/// The piers of a railing, in the house's own material.
fn railing_pier(wall: Block) -> Block {
    match wall {
        SANDSTONE | SMOOTH_SANDSTONE | CUT_SANDSTONE => SANDSTONE_WALL,
        BRICK | TERRACOTTA | RED_TERRACOTTA | ORANGE_TERRACOTTA | BROWN_TERRACOTTA | MUD_BRICKS => {
            BRICK_WALL
        }
        _ => STONE_BRICK_WALL,
    }
}

/// Front gardens of a row house that stands back from the sidewalk: a two-wide path from
/// each door, a lawn with a shrub every third block along the wall foot and flowers between,
/// closed on the sidewalk by a railing or low wall where the tradition has one. Laid before
/// the ground, which keeps what is placed here.
#[allow(clippy::too_many_arguments)]
pub(super) fn front_gardens(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    road_mask: &CoordinateBitmap,
    footprints: &CoordinateBitmap,
    passages: &CoordinateBitmap,
) {
    let Some(tradition) = config.row.and_then(|k| k.tradition) else {
        return;
    };
    let painted = tradition.painted() && is_painted_wall(config.wall_block);
    let boundary = boundary_for(tradition, painted);
    let columns = facade_columns(&element.nodes, config);
    let runs = columns.iter().map(|c| c.run + 1).max().unwrap_or(0);
    let free = |editor: &WorldEditor, x: i32, z: i32| {
        !road_mask.contains(x, z)
            && !footprints.contains(x, z)
            && !passages.contains(x, z)
            && !editor.on_carriageway(x, z)
            && !editor.on_sunk_street(x, z)
    };
    let mut fence: Vec<(i32, i32)> = Vec::new();
    for r in 0..runs {
        let cols = run_columns(&columns, r);
        if cols.len() < 4 || !street_segment(facade, cols[cols.len() / 2].seg) {
            continue;
        }
        let n = cols[0].normal;
        if n == (0, 0) || cols.iter().any(|c| c.stepped) {
            continue;
        }
        // The door's bay is the path: the door and its glazed side light.
        let door_bays: Vec<i32> = cols
            .iter()
            .filter(|c| facade.is_door(c.x, c.z))
            .filter_map(|c| match c.slot() {
                BaySlot::Window { bay, .. } => Some(bay),
                _ => None,
            })
            .collect();
        let path = |c: &WallColumn| {
            facade.is_door(c.x, c.z)
                || matches!(c.slot(), BaySlot::Window { bay, .. } if door_bays.contains(&bay))
        };
        // Every column of the front stands back as far as its shallowest.
        let depth = cols
            .iter()
            .filter(|c| !facade.is_party(c.x, c.z))
            .map(|c| {
                (1..=6)
                    .take_while(|&d| free(editor, c.x + n.0 * d, c.z + n.1 * d))
                    .count() as i32
            })
            .min()
            .unwrap_or(0)
            .min(5);
        if depth < 2 {
            continue;
        }
        for c in cols.iter().filter(|c| !facade.is_party(c.x, c.z)) {
            let on_path = path(c);
            for d in 1..=depth {
                let (x, z) = (c.x + n.0 * d, c.z + n.1 * d);
                let surface = if on_path { SMOOTH_STONE } else { GRASS_BLOCK };
                editor.set_block(surface, x, 0, z, None, None);
                if on_path || editor.block_exists_absolute(x, editor.get_absolute_y(x, 1, z), z) {
                    continue;
                }
                if d == depth && boundary != Boundary::Open {
                    fence.push((x, z));
                } else if d == 1 && c.pos % 3 == 1 {
                    let leaves = if rooftops::hash2(config.style_seed, x, z).is_multiple_of(3) {
                        FLOWERING_AZALEA_LEAVES
                    } else {
                        AZALEA_LEAVES
                    };
                    editor.set_block(leaves, x, 1, z, None, None);
                } else if rooftops::hash2(config.style_seed ^ 0xF10, x, z).is_multiple_of(4) {
                    crate::ground_decoration::place_bed_flower(editor, x, z);
                }
            }
        }
    }
    // A fence is a run of three blocks at least, ending on piers, so the path through it is a
    // gap between two piers; a shorter run would stand as a lone post.
    let fenced: FnvHashSet<(i32, i32)> = fence.iter().copied().collect();
    let mut seen: FnvHashSet<(i32, i32)> = FnvHashSet::default();
    for &start in &fence {
        if !seen.insert(start) {
            continue;
        }
        let mut run = vec![start];
        let mut i = 0;
        while i < run.len() {
            let (x, z) = run[i];
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let c = (x + dx, z + dz);
                if fenced.contains(&c) && seen.insert(c) {
                    run.push(c);
                }
            }
            i += 1;
        }
        if run.len() < 3 {
            continue;
        }
        let in_run: FnvHashSet<(i32, i32)> = run.iter().copied().collect();
        for &(x, z) in &run {
            let y = editor.get_absolute_y(x, 1, z);
            let block = match boundary {
                Boundary::LowWall(wall) => wall,
                Boundary::Railing => {
                    let around = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .filter(|&&(dx, dz)| in_run.contains(&(x + dx, z + dz)))
                        .count();
                    if around < 2 {
                        railing_pier(config.wall_block)
                    } else {
                        IRON_BARS
                    }
                }
                Boundary::Open => continue,
            };
            crate::element_processing::connected_blocks::place_connected(editor, block, x, y, z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(place: Option<RowPlace>, region: BuildingRegion) -> KitFacts {
        KitFacts {
            place,
            region,
            category: BuildingCategory::Residential,
            era: ArchEra::Unknown,
            storeys: 3,
            flat_roof: true,
            attached: true,
            dressed: true,
            frontage: 8,
            depth_ratio: 2.3,
            footprint_m2: 150.0,
            shop: false,
            ordinary: true,
            seed: 7,
            district: 11,
        }
    }

    #[test]
    fn row_traditions_stand_where_those_rows_are() {
        let tradition = |lat, lon| place_at(lat, lon).map(|p| p.tradition);
        assert_eq!(tradition(37.776, -122.433), Some(Tradition::Painted));
        assert_eq!(tradition(42.343, -71.073), Some(Tradition::EasternRow));
        assert_eq!(tradition(40.673, -73.977), Some(Tradition::EasternRow));
        assert_eq!(tradition(41.927, -87.705), Some(Tradition::Greystone));
        assert_eq!(tradition(43.666, -79.364), Some(Tradition::BayAndGable));
        assert_eq!(tradition(51.513, -0.203), Some(Tradition::PaintedTerrace));
        assert_eq!(tradition(53.48, -2.24), Some(Tradition::Terrace));
        assert_eq!(tradition(53.35, -6.26), Some(Tradition::Terrace));
        assert_eq!(tradition(53.27, -9.05), Some(Tradition::PaintedTerrace));
        // The Sunset's stucco, the suburbs, Munich and Seattle have none.
        assert_eq!(tradition(37.755, -122.49), None);
        assert_eq!(tradition(38.978, -77.537), None);
        assert_eq!(tradition(48.149, 11.568), None);
        assert_eq!(tradition(47.623, -122.338), None);
    }

    #[test]
    fn only_old_ordinary_rows_take_a_kit() {
        let sf = place_at(37.776, -122.433);
        let na = BuildingRegion::NorthAmerica;
        assert!(row_kit(&facts(sf, na)).is_some_and(|k| k.tradition == Some(Tradition::Painted)));
        for era in [ArchEra::PostWarPanel, ArchEra::Contemporary] {
            assert!(row_kit(&KitFacts {
                era,
                ..facts(sf, na)
            })
            .is_none());
        }
        assert!(row_kit(&KitFacts {
            dressed: false,
            ..facts(sf, na)
        })
        .is_none());
        assert!(row_kit(&KitFacts {
            ordinary: false,
            ..facts(sf, na)
        })
        .is_none());
        assert!(row_kit(&KitFacts {
            storeys: 7,
            ..facts(sf, na)
        })
        .is_none());
        // A detached house with a wide front is a suburban house, not a row.
        let detached = KitFacts {
            attached: false,
            frontage: 18,
            ..facts(sf, na)
        };
        assert!(row_kit(&detached).is_none());
        // No place: houses get nothing, a two-storey commercial row is Main Street.
        assert!(row_kit(&facts(None, na)).is_none());
        let shop = KitFacts {
            category: BuildingCategory::Commercial,
            storeys: 2,
            ..facts(None, na)
        };
        assert!(row_kit(&shop).is_some_and(|k| k.tradition.is_none() && !k.doorcase));
        assert!(row_kit(&KitFacts { storeys: 1, ..shop }).is_none());
        assert!(row_kit(&KitFacts {
            attached: false,
            ..shop
        })
        .is_none());
        // A wide, shallow block is a modern shopping street, not an old shop lot.
        assert!(row_kit(&KitFacts {
            depth_ratio: 1.0,
            ..shop
        })
        .is_none());
        assert!(row_kit(&KitFacts {
            frontage: 20,
            ..shop
        })
        .is_none());
        assert!(row_kit(&facts(None, BuildingRegion::Europe)).is_none());
        let shop_in_europe = KitFacts {
            region: BuildingRegion::Europe,
            ..shop
        };
        assert!(row_kit(&shop_in_europe).is_none());
    }

    #[test]
    fn a_kit_carries_one_window_dressing_and_keeps_european_rows_flat_topped() {
        let london = place_at(51.513, -0.203);
        let boston = place_at(42.343, -71.073);
        for seed in 0..200 {
            for (place, region) in [
                (london, BuildingRegion::Europe),
                (boston, BuildingRegion::NorthAmerica),
            ] {
                let Some(kit) = row_kit(&KitFacts {
                    seed,
                    ..facts(place, region)
                }) else {
                    continue;
                };
                assert!(!(kit.heads && kit.courses));
                if region == BuildingRegion::Europe {
                    assert!(!kit.false_front);
                    assert_ne!(kit.bays, Some(BayReach::Full));
                }
            }
        }
    }

    #[test]
    fn painted_walls_belong_to_painted_places() {
        let ctx = |lat, lon| RoofContext {
            region: BuildingRegion::NorthAmerica,
            place: place_at(lat, lon),
            ..RoofContext::default()
        };
        let mut rng = element_rng(3);
        let sf = ctx(37.776, -122.433);
        let pool = painted_pool(
            &sf,
            BuildingCategory::Residential,
            Some(WallTypology::Traditional),
            12,
            &mut rng,
        );
        assert_eq!(pool, Some(PAINTED_ROW_WALLS));
        for typology in [Some(WallTypology::Modern), Some(WallTypology::Civic), None] {
            assert!(
                painted_pool(&sf, BuildingCategory::Residential, typology, 12, &mut rng).is_none()
            );
        }
        assert!(painted_pool(
            &sf,
            BuildingCategory::Office,
            Some(WallTypology::Traditional),
            12,
            &mut rng
        )
        .is_none());
        assert!(painted_pool(
            &sf,
            BuildingCategory::Residential,
            Some(WallTypology::Traditional),
            30,
            &mut rng
        )
        .is_none());
        let boston = ctx(42.343, -71.073);
        assert!(painted_pool(
            &boston,
            BuildingCategory::Residential,
            Some(WallTypology::Traditional),
            12,
            &mut rng
        )
        .is_none());
        assert!(dressed_painted_row(&sf, LIGHT_BLUE_TERRACOTTA, 3));
        assert!(!dressed_painted_row(&boston, LIGHT_BLUE_TERRACOTTA, 3));
        assert!(!dressed_painted_row(&sf, LIGHT_BLUE_TERRACOTTA, 8));
    }

    /// A house in the middle of a row at (20, 20)-(x1, 40), its front to the north with
    /// six blocks before the street; every block it placed, by cell. The kit is the
    /// street's, so each id stands on a street of its own, further south, read back at
    /// these cells.
    fn row_house(
        lat: f64,
        lon: f64,
        id: u64,
        x1: i32,
        tags: &[(&str, &str)],
    ) -> FnvHashMap<(i32, i32, i32), Block> {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;
        use crate::element_processing::building_test_support::{
            bitmap_with_rect, flat_ground_args, rect_way, test_editor_at,
        };
        let dz = 8 * (id % 40) as i32;
        let xz = XZBBox::rect_from_xz_lengths(60.0, 380.0).unwrap();
        let ll = LLBBox::new(lat, lon, lat + 0.004, lon + 0.002).unwrap();
        let mut editor = test_editor_at(&xz, ll);
        let road = bitmap_with_rect(&xz, 0, 10 + dz, 59, 13 + dz);
        let footprints = bitmap_with_rect(&xz, 10, 20 + dz, 45, 40 + dz);
        let way = rect_way(id, 20, 20 + dz, x1, 40 + dz, tags);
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
        generate_buildings(&mut editor, &way, &flat_ground_args(), None, None, &ctx, id);
        let mut out = FnvHashMap::default();
        for x in 0..60 {
            for z in 0..60 {
                for y in -2..40 {
                    if let Some(b) = editor.get_block_absolute(x, y, z + dz) {
                        out.insert((x, y, z), b);
                    }
                }
            }
        }
        out
    }

    const HOUSE: &[(&str, &str)] = &[("building", "house"), ("building:levels", "3")];

    #[test]
    fn san_francisco_rows_wear_the_kit_and_berlin_rows_do_not() {
        let (mut doorcases, mut bays, mut fronts, mut crimson) = (0, 0, 0, 0);
        for id in 900..930u64 {
            let sf = row_house(37.776, -122.433, id, 35, HOUSE);
            let count = |b: Block| sf.values().filter(|&&w| w == b).count();
            doorcases += usize::from(count(QUARTZ_PILLAR) > 0);
            crimson += usize::from(count(CRIMSON_DOOR) > 0);
            // A bay's piers stand a block before the wall, above the ground floor.
            bays += usize::from(
                (6..12).any(|y| (21..35).any(|x| sf.get(&(x, y, 19)) == Some(&SMOOTH_QUARTZ))),
            );
            // The false front rises above the roof on the street wall alone.
            let front = (20..=35).any(|x| (13..16).any(|y| sf.contains_key(&(x, y, 20))));
            let back = (20..=35).any(|x| {
                (13..16).any(|y| {
                    sf.get(&(x, y, 40))
                        .is_some_and(|b| b.name().contains("terracotta") || *b == WHITE_CONCRETE)
                })
            });
            assert!(!back, "way {id}: a false front on the back wall");
            fronts += usize::from(front);
            // Nothing stands in the houses next door.
            assert!(
                !sf.keys()
                    .any(|&(x, y, z)| y > 0 && (20..=40).contains(&z) && !(20..=35).contains(&x)),
                "way {id} reaches into its neighbours"
            );
            let berlin = row_house(52.53, 13.41, id, 35, HOUSE);
            for b in [QUARTZ_PILLAR, CRIMSON_DOOR] {
                assert!(
                    !berlin.values().any(|&w| w == b),
                    "way {id}: {b:?} in Berlin"
                );
            }
            let denver = row_house(39.74, -104.99, id, 35, HOUSE);
            assert!(!denver
                .values()
                .any(|&w| w == QUARTZ_PILLAR || w == CRIMSON_DOOR));
        }
        assert!(doorcases >= 6, "{doorcases} doorcases of 30");
        assert!(bays >= 2, "{bays} bays of 30");
        assert!(fronts >= 5, "{fronts} false fronts of 30");
        assert!((3..=20).contains(&crimson), "{crimson} crimson doors of 30");
    }

    #[test]
    fn a_main_street_block_raises_a_false_front_over_its_street_wall() {
        let block: &[(&str, &str)] = &[
            ("building", "commercial"),
            ("building:levels", "2"),
            ("building:material", "brick"),
        ];
        let mut fronts = 0;
        for id in 940..960u64 {
            // A narrow front on a deep lot.
            let world = row_house(39.74, -104.99, id, 31, block);
            let brick_top = |z: i32| {
                (0..40)
                    .rev()
                    .find(|&y| world.get(&(23, y, z)) == Some(&BRICK))
                    .unwrap_or(0)
            };
            let (front, back) = (brick_top(20), brick_top(40));
            assert!(back <= front, "way {id}: the back wall rose over the front");
            fronts += usize::from(front >= back + 2);
        }
        assert!(fronts >= 8, "{fronts} false fronts of 20");
    }
}
