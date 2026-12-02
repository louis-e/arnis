//! Facade kit: loggias, an expressed frame with balconies in it, striped shop
//! awnings and segmental window heads. Each comes on a share of the buildings where real ones have it,
//! rolled once per building, and repeats per bay and storey.

use super::*;

/// What of the kit a building carries; all off on most.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FacadeKit {
    pub(super) loggia: Option<Loggia>,
    pub(super) frame: Option<Frame>,
    /// Trapdoors of the two stripes of a shop awning.
    pub(super) stripes: Option<[Block; 2]>,
    /// Segmental arched heads over the windows.
    pub(super) segmental: bool,
}

/// Balconies cut into the wall: a parapet in the wall plane, the glass two back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Loggia {
    /// Outward normals of the walls that carry them; a second of (0, 0) is none.
    faces: [(i32, i32); 2],
    /// Every bay, or every other one in stacks.
    every: i32,
    parapet: Parapet,
    /// Window and pier widths of the whole building, if the loggias set them.
    bays: Option<BayRhythm>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parapet {
    Solid(Block),
    /// Panes or bars in the wall plane, joined to the piers.
    Rail(Block),
}

impl Loggia {
    pub(super) fn faces(&self, normal: (i32, i32)) -> bool {
        normal != (0, 0) && self.faces.contains(&normal)
    }

    fn bay(&self, slot: BaySlot) -> bool {
        matches!(slot, BaySlot::Window { bay, .. } if bay % self.every == 0)
    }

    fn parapet_rows(cycle: i32) -> i32 {
        if cycle >= 5 {
            2
        } else {
            1
        }
    }
}

/// Members a block proud along every floor line and up the bay edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Frame {
    block: Block,
    /// Bays between two posts.
    every: i32,
}

/// What the kit is chosen from besides the config.
pub(super) struct KitInputs<'a> {
    pub(super) element: &'a ProcessedWay,
    pub(super) roof_ctx: RoofContext,
    pub(super) facade: &'a FacadePlan,
    pub(super) flat_roof: bool,
    pub(super) start_year: Option<i32>,
    /// Stands on residential land, where an untyped block of storeys is flats.
    pub(super) residential_land: bool,
}

pub(super) fn pick(config: &BuildingConfig, inp: &KitInputs) -> FacadeKit {
    let loggia = pick_loggia(config, inp);
    let frame = if loggia.is_none() {
        pick_frame(config, inp)
    } else {
        None
    };
    FacadeKit {
        loggia,
        frame,
        stripes: pick_stripes(config, inp),
        segmental: pick_segmental(config, inp),
    }
}

/// Storeys of the wall, the ground floor counted.
fn storeys(config: &BuildingConfig) -> i32 {
    (config.building_height - config.grammar_anchor()) / config.floor_cycle.max(1)
}

/// Outward normal of the walls that run longest, party walls left out: a
/// slab's long sides, whichever way it stands to the street.
fn long_side(inp: &KitInputs) -> Option<(i32, i32)> {
    let mut by_normal: Vec<((i32, i32), i32)> = Vec::new();
    for s in inp.facade.segments.iter().flatten() {
        if s.class == FacadeClass::Party {
            continue;
        }
        match by_normal.iter_mut().find(|(n, _)| *n == s.normal) {
            Some(e) => e.1 += s.len,
            None => by_normal.push((s.normal, s.len)),
        }
    }
    // The street side wins a tie, so a square block opens onto its street.
    let street = inp
        .facade
        .front_segment
        .and_then(|i| inp.facade.segments[i].as_ref())
        .map(|s| s.normal);
    by_normal
        .into_iter()
        .max_by_key(|&(n, len)| (len, Some(n) == street))
        .map(|(n, _)| n)
}

/// Whether a straight (not stepped) wall of `len` or more faces `normal`;
/// the details skip stepped walls, so a building without one keeps its bays.
fn straight_wall(inp: &KitInputs, normal: (i32, i32), len: i32) -> bool {
    let nodes = &inp.element.nodes;
    inp.facade
        .segments
        .iter()
        .enumerate()
        .any(|(i, s)| match (s, nodes.get(i), nodes.get(i + 1)) {
            (Some(s), Some(a), Some(b)) => {
                s.class != FacadeClass::Party
                    && s.len >= len
                    && (normal == (0, 0) || s.normal == normal)
                    && !segment_is_stepped(a.x, a.z, b.x, b.z)
            }
            _ => false,
        })
}

/// Balconies hung in a band up the front, which a loggia or frame would take away.
fn hung_balconies(config: &BuildingConfig) -> bool {
    matches!(
        config.balcony_band,
        BalconyBand::EveryBay | BalconyBand::Alternating
    )
}

/// Blocks one flat step off a wall's tone, never a contrasting colour; none
/// for a wall without a near neighbour.
fn near_tones(wall: Block) -> &'static [Block] {
    match wall {
        WHITE_CONCRETE | CALCITE | QUARTZ_BLOCK | SMOOTH_QUARTZ => &[SMOOTH_STONE],
        LIGHT_GRAY_CONCRETE | LIGHT_GRAY_CONCRETE_POWDER => &[WHITE_CONCRETE, SMOOTH_STONE],
        SMOOTH_STONE | POLISHED_ANDESITE | STONE_BRICKS => &[LIGHT_GRAY_CONCRETE],
        _ => &[],
    }
}

fn roll(seed: u64, salt: u64) -> f64 {
    element_rng(seed ^ salt).random::<f64>()
}

/// Loggias on post-war and later flats where they are the habit: Japan, Korea
/// and China, southern Europe and Latin America, and the estates of Central
/// and Eastern Europe.
fn pick_loggia(config: &BuildingConfig, inp: &KitInputs) -> Option<Loggia> {
    use MaterialRegion as M;
    if !housing(config, inp)
        || !config.punched_windows()
        || !config.recess_windows
        || !config.is_ground_level
        || config.condition != BuildingCondition::Normal
        || config.fire_escape
        || hung_balconies(config)
        || inp.element.tags.contains_key("building:part")
        || !matches!(
            config.window_archetype,
            WindowArchetype::Portrait
                | WindowArchetype::Wide
                | WindowArchetype::Strips
                | WindowArchetype::Piers
                | WindowArchetype::Ribbon
        )
        || storeys(config) < 4
    {
        return None;
    }
    let old = matches!(
        config.era,
        ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar
    );
    // Undated European fabric reads as old; a free-standing block of five
    // storeys, or a long flat-roofed slab, is post-war.
    let five = storeys(config) >= 5;
    let postwar = match config.era {
        ArchEra::PostWarPanel | ArchEra::Contemporary => true,
        ArchEra::Unknown => {
            !config.dressed
                || (five && !inp.roof_ctx.attached)
                || (five && inp.flat_roof && is_slab(&inp.element.nodes))
        }
        _ => false,
    };
    let materials = inp.roof_ctx.materials;
    let chance = match materials {
        M::Japan | M::Korea | M::EastAsia if !old => 0.5,
        M::Mediterranean | M::LatinAmerica | M::SouthernCone if postwar => 0.45,
        M::Central | M::CentralEast | M::EastEurope | M::CentralAsia if postwar => 0.45,
        _ => return None,
    };
    let mut rng = element_rng(config.style_seed ^ 0x1066_1A00_0000_0001);
    if !rng.random_bool(chance) {
        return None;
    }
    let front = long_side(inp).filter(|&n| straight_wall(inp, n, 6))?;
    let both = match materials {
        M::Korea => 0.6,
        M::Central | M::CentralEast | M::EastEurope | M::CentralAsia => 0.5,
        _ => 0.25,
    };
    let back = if rng.random_bool(both) && straight_wall(inp, (-front.0, -front.1), 6) {
        (-front.0, -front.1)
    } else {
        (0, 0)
    };
    let asia = matches!(materials, M::Japan | M::Korea | M::EastAsia);
    // East Asian slabs run their loggias the width of the flat between thin
    // cross walls; elsewhere a loggia three wide sits in every bay or in
    // stacks between stacks of windows.
    let (every, bays) = if asia {
        let window = if rng.random_bool(0.5) { 4 } else { 3 };
        (
            1,
            BayRhythm {
                window,
                pier: 1,
                corner: 2,
            },
        )
    } else if rng.random_bool(0.5) {
        (
            2,
            BayRhythm {
                window: 3,
                pier: 2,
                corner: 2,
            },
        )
    } else {
        (
            1,
            BayRhythm {
                window: 3,
                pier: 1,
                corner: 2,
            },
        )
    };
    // A parapet in the wall's own block reads as a window made smaller, so a
    // solid one is a panel one step off the wall's tone; a wall with no such
    // step, or a storey of three rows, takes a rail.
    let tones = near_tones(config.wall_block);
    let solid = config.floor_cycle >= 4 && rng.random_bool(0.6) && !tones.is_empty();
    let parapet = if solid {
        Parapet::Solid(tones[rng.random_range(0..tones.len())])
    } else if config.era == ArchEra::Contemporary || asia || rng.random_bool(0.5) {
        Parapet::Rail(GLASS_PANE)
    } else {
        Parapet::Rail(IRON_BARS)
    };
    Some(Loggia {
        faces: [front, back],
        every,
        parapet,
        bays: Some(bays),
    })
}

/// Flats: a residential block, a tower mapped as one, or a block of
/// storeys on residential land.
fn housing(config: &BuildingConfig, inp: &KitInputs) -> bool {
    let element = inp.element;
    match config.category {
        BuildingCategory::Residential => true,
        BuildingCategory::Default => inp.residential_land && storeys(config) >= 4,
        BuildingCategory::TallBuilding
        | BuildingCategory::ModernSkyscraper
        | BuildingCategory::ContemporarySkyscraper => matches!(
            BuildingCategory::building_type(element),
            "apartments" | "residential" | "dormitory"
        ),
        _ => false,
    }
}

/// A long, thin block: a wall forty blocks or more, about a flat and a stair deep.
fn is_slab(nodes: &[ProcessedNode]) -> bool {
    let longest = nodes
        .windows(2)
        .map(|w| f64::from(w[1].x - w[0].x).hypot(f64::from(w[1].z - w[0].z)))
        .fold(0.0, f64::max);
    longest >= 40.0 && ring_area_blocks(nodes) / longest <= 16.0
}

/// The bays a loggia building lays its walls out in.
pub(super) fn bays(kit: &FacadeKit, bays: BayRhythm, surrounds: bool) -> BayRhythm {
    if let Some(own) = kit
        .loggia
        .and_then(|l| l.bays)
        .or(kit.frame.map(|_| BayRhythm {
            window: 3,
            pier: 1,
            corner: 1,
        }))
    {
        return own;
    }
    // Arches either side of a pier need a block of wall between them.
    if kit.segmental && !surrounds {
        return BayRhythm {
            pier: bays.pier + 1,
            ..bays
        };
    }
    bays
}

/// The wall of a loggia bay at `floor_row` of an upper storey: the parapet,
/// then the opening. None where the column is no loggia.
pub(super) fn loggia_block(
    config: &BuildingConfig,
    col: ColumnFacade,
    slot: BaySlot,
    floor_row: i32,
) -> Option<Block> {
    let l = config.kit.loggia?;
    if !col.loggia || floor_row == 0 || !l.bay(slot) {
        return None;
    }
    Some(match l.parapet {
        Parapet::Solid(b) if floor_row <= Loggia::parapet_rows(config.floor_cycle) => b,
        _ => AIR,
    })
}

/// Carves the loggias the wall left open: room a block deep behind the
/// opening, the glass two back, the piers beside them run back to it, and a
/// rail in the opening where the parapet is one.
pub(super) fn generate_loggias(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    floor: &FnvHashSet<(i32, i32)>,
) {
    let Some(l) = config.kit.loggia else {
        return;
    };
    let columns = facade_columns(&element.nodes, config);
    let ring: FnvHashSet<(i32, i32)> = columns.iter().map(|c| (c.x, c.z)).collect();
    let open = |c: (i32, i32)| floor.contains(&c) && !ring.contains(&c);
    let top = config.start_y_offset + config.building_height;
    let abs = config.abs_terrain_offset;
    let glass = if config.window_block == AIR {
        GLASS
    } else {
        config.window_block
    };
    for wc in columns.iter() {
        if !wc.loggia || wc.normal == (0, 0) || config.is_flat_column(wc.x, wc.z) {
            continue;
        }
        let col = wc.facade(facade);
        let (nx, nz) = wc.normal;
        let back = |d: i32| (wc.x - nx * d, wc.z - nz * d);
        let here = l.bay(wc.slot());
        let beside = !here && (l.bay(wc.slot_at(-1)) || l.bay(wc.slot_at(1)));
        if !here && !beside {
            continue;
        }
        let along = if nx != 0 { (0, 1) } else { (1, 0) };
        for h in config.ground_floor_top() + 1..=top {
            let r = config.floor_row(h);
            if col.party_at(h, config.start_y_offset, config.floor_cycle) {
                continue;
            }
            let y = h + abs;
            if r == 0 {
                // The slab under and over the loggia, the wall's own concrete, not floorboards.
                if here || beside {
                    for d in 1..=2 {
                        let c = back(d);
                        if open(c) {
                            editor.set_block_absolute(
                                config.wall_block,
                                c.0,
                                y,
                                c.1,
                                None,
                                Some(&[]),
                            );
                        }
                    }
                }
                continue;
            }
            if here {
                for d in 1..=2 {
                    let c = back(d);
                    if !open(c) {
                        break;
                    }
                    if d == 1 {
                        editor.set_block_absolute(AIR, c.0, y, c.1, None, Some(&[]));
                    } else {
                        editor.set_block_absolute(glass, c.0, y, c.1, None, Some(&[]));
                        let c3 = back(3);
                        if config.glass_backed() && open(c3) {
                            editor.set_block_absolute(
                                config.glass_backing_at(glass, h, col.wall_u),
                                c3.0,
                                y,
                                c3.1,
                                None,
                                Some(&[]),
                            );
                        }
                    }
                }
                if let Parapet::Rail(rail) = l.parapet {
                    if r <= Loggia::parapet_rows(config.floor_cycle) {
                        let joined = crate::element_processing::connected_blocks::connected_fence(
                            rail,
                            along.1 != 0,
                            along.1 != 0,
                            along.0 != 0,
                            along.0 != 0,
                        );
                        editor.set_block_with_properties_absolute(
                            joined,
                            wc.x,
                            y,
                            wc.z,
                            None,
                            Some(&[]),
                        );
                    }
                }
            } else {
                // The pier runs back as the loggia's side wall.
                for d in 1..=2 {
                    let c = back(d);
                    if open(c) {
                        editor.set_block_absolute(config.wall_block, c.0, y, c.1, None, Some(&[]));
                    }
                }
            }
        }
    }
}

/// An expressed frame on contemporary flats.
fn pick_frame(config: &BuildingConfig, inp: &KitInputs) -> Option<Frame> {
    if config.category != BuildingCategory::Residential
        || !config.punched_windows()
        || config.dressed
        || !config.is_ground_level
        || config.condition != BuildingCondition::Normal
        || config.fire_escape
        || config.is_tall_building
        || hung_balconies(config)
        // A front with piers or bands of its own reads the frame as scaffolding.
        || config.pilasters.is_some()
        || config.floor_band.is_some()
        || inp.element.tags.contains_key("building:part")
        || !matches!(
            config.window_archetype,
            WindowArchetype::Portrait | WindowArchetype::Wide
        )
        || storeys(config) < 4
        || is_glass_wall(config.wall_block)
    {
        return None;
    }
    let chance = match config.era {
        ArchEra::Contemporary => 0.3,
        ArchEra::Unknown if inp.flat_roof => 0.15,
        _ => return None,
    };
    if !straight_wall(inp, (0, 0), 8) {
        return None;
    }
    let mut rng = element_rng(config.style_seed ^ 0xF4A3_E000_0000_0001);
    if !rng.random_bool(chance) {
        return None;
    }
    let tones = near_tones(config.wall_block);
    if tones.is_empty() {
        return None;
    }
    Some(Frame {
        block: tones[rng.random_range(0..tones.len())],
        every: 2,
    })
}

/// The frame a block proud: a member along each floor line over the ground
/// floor, posts at the run ends and between every `every` bays, turned round
/// the corners; glass rails across alternate frame bays make shallow
/// balconies on the members.
pub(super) fn generate_frame(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    passages: &CoordinateBitmap,
    facade: &FacadePlan,
) {
    let Some(frame) = config.kit.frame else {
        return;
    };
    let columns = facade_columns(&element.nodes, config);
    let abs = config.abs_terrain_offset;
    let top = config.start_y_offset + config.building_height;
    let gft = config.ground_floor_top();
    // Which columns carry posts and which frame bay each column is in.
    let post = |wc: &WallColumn| -> bool {
        if wc.pos == 0 || wc.pos == wc.upper.len - 1 {
            return true;
        }
        match (wc.slot(), wc.slot_at(-1)) {
            (BaySlot::Pier, BaySlot::Window { bay, .. }) => (bay + 1) % frame.every == 0,
            _ => false,
        }
    };
    let frame_bay = |wc: &WallColumn| -> i32 {
        (0..=wc.pos)
            .rev()
            .find_map(|d| match wc.slot_at(d - wc.pos) {
                BaySlot::Window { bay, .. } => Some(bay / frame.every),
                _ => None,
            })
            .unwrap_or(-1)
    };
    let mut cells: FnvHashMap<(i32, i32), Vec<(i32, i32)>> = FnvHashMap::default();
    for wc in columns.iter() {
        // A run of fewer than two frame bays would carry a lone post.
        if wc.stepped
            || wc.upper.count < 2 * frame.every
            || front_blocked(wc, config, passages, facade, None)
        {
            continue;
        }
        cells.entry((wc.x, wc.z)).or_default().push(wc.normal);
        let (ox, oz) = (wc.x + wc.normal.0, wc.z + wc.normal.1);
        let col = wc.facade(facade);
        let is_post = post(wc);
        let shop = config.shopfront_column(col) || facade.is_door(wc.x, wc.z);
        let from = if shop {
            gft + 1
        } else {
            config.start_y_offset + 1
        };
        let fb = frame_bay(wc);
        let balcony = !is_post && fb >= 0 && fb % 2 == 0 && wc.upper.count >= 2;
        let along = (-wc.normal.1, wc.normal.0);
        let rail = crate::element_processing::connected_blocks::connected_fence(
            GLASS_PANE,
            along.1 != 0,
            along.1 != 0,
            along.0 != 0,
            along.0 != 0,
        );
        for h in from..=top {
            let y = h + abs;
            let member = h > gft && h < top && config.floor_row(h) == 0;
            if member || is_post {
                editor.set_block_absolute(frame.block, ox, y, oz, Some(&[AIR]), None);
            } else if balcony && h > gft + 1 && h < top && config.floor_row(h) == 1 {
                editor.set_block_with_properties_absolute(
                    rail.clone(),
                    ox,
                    y,
                    oz,
                    Some(&[AIR]),
                    None,
                );
            }
        }
    }
    // A convex corner closes the frame across its diagonal.
    for (&(x, z), normals) in &cells {
        let [a, b] = match normals.as_slice() {
            [a, b] if a != b && a.0 * b.0 + a.1 * b.1 == 0 => [*a, *b],
            _ => continue,
        };
        let (dx, dz) = (x + a.0 + b.0, z + a.1 + b.1);
        for h in gft + 1..=top {
            editor.set_block_absolute(frame.block, dx, h + abs, dz, Some(&[AIR]), None);
        }
    }
}

/// Stripes on a share of shop awnings, most in Europe.
fn pick_stripes(config: &BuildingConfig, inp: &KitInputs) -> Option<[Block; 2]> {
    if config.ground != GroundFloor::Shopfront {
        return None;
    }
    let chance = match inp.roof_ctx.region {
        BuildingRegion::Europe => 0.5,
        _ => 0.2,
    };
    let mut rng = element_rng(config.style_seed ^ 0x5791_9E00_0000_0001);
    if !rng.random_bool(chance) {
        return None;
    }
    // A pale stripe beside a coloured one; dark wood beside pale read as tiles.
    const PAIRS: [[Block; 2]; 3] = [
        [PALE_OAK_TRAPDOOR, WARPED_TRAPDOOR],
        [PALE_OAK_TRAPDOOR, ACACIA_TRAPDOOR],
        [BIRCH_TRAPDOOR, JUNGLE_TRAPDOOR],
    ];
    Some(PAIRS[rng.random_range(0..PAIRS.len())])
}

/// The trapdoors of a striped awning at a shop window column: the upper row
/// a block out under the sign band, a lower row a block further out and down
/// where the ground floor is tall enough, the stripes running down the slope.
pub(super) fn striped_awning(
    editor: &mut WorldEditor,
    config: &BuildingConfig,
    wc: &WallColumn,
    stripes: [Block; 2],
    y: i32,
) -> bool {
    // A window of one or two stripes reads as a plain awning of the paler wood.
    let BaySlot::Window { k, width, .. } = wc.shop_slot() else {
        return false;
    };
    // Nor a window the corner cuts short.
    let first = wc.pos - k;
    if width < 3 || first < 1 || first + width > wc.shop.len - 1 {
        return false;
    }
    let block = stripes[(k % 2) as usize];
    let (nx, nz) = wc.normal;
    let facing = facing_for_normal(nx, nz);
    editor.set_block_with_properties_absolute(
        make_closed_trapdoor(block, facing, "top"),
        wc.x + nx,
        y,
        wc.z + nz,
        Some(&[AIR]),
        None,
    );
    if config.floor_cycle >= 4 {
        editor.set_block_with_properties_absolute(
            make_closed_trapdoor(block, facing, "top"),
            wc.x + 2 * nx,
            y - 1,
            wc.z + 2 * nz,
            Some(&[AIR]),
            None,
        );
    }
    true
}

/// Segmental arched heads on a share of pre-1914 European masonry fronts.
fn pick_segmental(config: &BuildingConfig, inp: &KitInputs) -> bool {
    if inp.roof_ctx.region != BuildingRegion::Europe
        || !config.dressed
        || config.coursed
        || config.condition != BuildingCondition::Normal
        || inp.start_year.is_some_and(|y| y >= 1914)
        || !matches!(
            config.era,
            ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar | ArchEra::Unknown
        )
        || !matches!(
            config.window_archetype,
            WindowArchetype::Portrait | WindowArchetype::Wide
        )
        || is_timber(config.wall_block)
        || is_glass_wall(config.wall_block)
        || config.wall_block.name().contains("concrete")
        // A band on every floor line runs into the heads.
        || config.floor_band.is_some()
        // An undated flat-roofed block is more likely modern than nineteenth-century.
        || (config.era == ArchEra::Unknown && inp.flat_roof)
        // The town blocks of the nineteenth century, not the older houses of the old towns.
        || storeys(config) < 4
        || !straight_wall(inp, (0, 0), 6)
    {
        return false;
    }
    roll(config.style_seed, 0x5E61_E000_0000_0001) < 0.3
}

/// The head of a segmental arch at row `h` over the window beside or at this
/// column: springers rising from the piers either side, the arch over the glass.
pub(super) fn segmental_head(
    editor: &mut WorldEditor,
    config: &BuildingConfig,
    wc: &WallColumn,
    col: ColumnFacade,
    tangent: (i32, i32),
    h: i32,
    stair: Block,
) -> bool {
    let (nx, nz) = wc.normal;
    let (lx, lz) = (wc.x + nx, wc.z + nz);
    let y = h + config.abs_terrain_offset;
    let facing = facing_for_normal(nx, nz);
    // The top storey's heads would notch the attic course and the cornice.
    let top = config.start_y_offset + config.building_height;
    let course = config.ground_floor_top() + 1;
    let attic = (course + 2..top - 1)
        .rev()
        .find(|&r| config.floor_row(r) == 0);
    if attic.is_none_or(|a| h >= a) {
        return false;
    }
    let head = |c: ColumnFacade| glazed_at(h - 1, config, c) && !glazed_at(h, config, c);
    if wc.slot().is_wide_window() {
        if head(col) {
            editor.set_block_with_properties_absolute(
                upside_down_stair(stair, facing),
                lx,
                y,
                lz,
                Some(&[AIR]),
                None,
            );
            return true;
        }
        return false;
    }
    // A springer on the pier column next to the window, rising toward it.
    for side in [-1, 1] {
        let window = wc.slot_at(side);
        if !window.is_wide_window() || wc.slot_at(-side).is_window() {
            continue;
        }
        if !head(ColumnFacade {
            slot: window,
            ..col
        }) {
            continue;
        }
        let rising = match facing_for_normal(tangent.0 * side, tangent.1 * side) {
            "north" => StairFacing::North,
            "south" => StairFacing::South,
            "east" => StairFacing::East,
            _ => StairFacing::West,
        };
        editor.set_block_with_properties_absolute(
            create_stair_with_properties(stair, rising, StairShape::Straight),
            lx,
            y,
            lz,
            Some(&[AIR]),
            None,
        );
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinate_system::cartesian::XZBBox;
    use crate::coordinate_system::geographic::LLBBox;
    use crate::element_processing::building_test_support::{
        bitmap_with_rect, rect_way, test_editor_at,
    };
    use clap::Parser as _;

    fn args() -> Args {
        Args::parse_from([
            "arnis",
            "--bbox",
            "1,2,3,4",
            "--mode",
            "geo-only",
            "--ground-level",
            "0",
        ])
    }

    /// Blocks of a rectangular building x 10..=45, z 20..=36 with a street to its north.
    fn world(ll: LLBBox, id: u64, tags: &[(&str, &str)]) -> HashMap<(i32, i32, i32), Block> {
        world_of(ll, id, (10, 20, 45, 36), tags)
    }

    fn world_of(
        ll: LLBBox,
        id: u64,
        (x0, z0, x1, z1): (i32, i32, i32, i32),
        tags: &[(&str, &str)],
    ) -> HashMap<(i32, i32, i32), Block> {
        let xz = XZBBox::rect_from_xz_lengths(70.0, 60.0).unwrap();
        let road = bitmap_with_rect(&xz, 0, z0 - 5, 69, z0 - 2);
        let footprints = bitmap_with_rect(&xz, x0, z0, x1, z1);
        let way = rect_way(id, x0, z0, x1, z1, tags);
        let mut editor = test_editor_at(&xz, ll);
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
        generate_buildings(&mut editor, &way, &args(), None, None, &ctx, way.id);
        let mut out = HashMap::new();
        for x in 0..70 {
            for z in 0..60 {
                for y in -2..120 {
                    if let Some(b) = editor.get_block_absolute(x, y, z) {
                        out.insert((x, y, z), b);
                    }
                }
            }
        }
        out
    }

    fn tokyo() -> LLBBox {
        LLBBox::new(35.67, 139.79, 35.68, 139.80).unwrap()
    }

    fn halle() -> LLBBox {
        LLBBox::new(51.47, 11.91, 51.48, 11.92).unwrap()
    }

    fn prague() -> LLBBox {
        LLBBox::new(50.07, 14.43, 50.08, 14.44).unwrap()
    }

    fn is_glass(b: Block) -> bool {
        b.name().ends_with("glass") || b.name().ends_with("glass_pane")
    }

    /// Glass two blocks behind an opening in the street front (z = 20).
    fn loggia_cells(world: &HashMap<(i32, i32, i32), Block>) -> usize {
        world
            .iter()
            .filter(|&(&(x, y, z), &b)| {
                z == 22
                    && is_glass(b)
                    && world.get(&(x, y, 20)).is_none_or(|&w| w == AIR)
                    && world.get(&(x, y, 21)).is_none_or(|&w| w == AIR)
            })
            .count()
    }

    #[test]
    fn loggias_come_on_a_share_of_postwar_flats_only() {
        let flats: &[(&str, &str)] = &[
            ("building", "apartments"),
            ("building:levels", "6"),
            ("start_date", "1972"),
        ];
        // Fronts with a band of hung balconies keep them, so the share is small.
        let with = (1000..1100u64)
            .filter(|&id| loggia_cells(&world(halle(), id, flats)) > 0)
            .count();
        assert!(
            (3..=50).contains(&with),
            "{with} of 100 post-war blocks got loggias"
        );
        let old: &[(&str, &str)] = &[
            ("building", "apartments"),
            ("building:levels", "5"),
            ("start_date", "1890"),
        ];
        for id in 1000..1012u64 {
            assert_eq!(loggia_cells(&world(halle(), id, old)), 0, "way {id}");
        }
    }

    #[test]
    fn a_loggia_keeps_its_parapet_and_glass_in_order() {
        let flats: &[(&str, &str)] = &[
            ("building", "apartments"),
            ("building:levels", "8"),
            ("start_date", "1985"),
        ];
        let mut seen = 0;
        for id in 1100..1140u64 {
            let w = world(tokyo(), id, flats);
            let cells = loggia_cells(&w);
            if cells == 0 {
                continue;
            }
            seen += 1;
            // Every opened column stands on a parapet or rail in the wall plane, no glass there.
            for (&(x, y, z), &b) in &w {
                if z != 22 || !is_glass(b) {
                    continue;
                }
                if w.get(&(x, y, 20))
                    .is_some_and(|&f| is_glass(f) && f != GLASS_PANE)
                {
                    panic!("way {id}: glass in the plane before the loggia at {x},{y}");
                }
            }
            // Nothing floats a block out before a loggia.
            let out = w
                .iter()
                .filter(|&(&(x, y, z), &b)| {
                    z == 19
                        && b != AIR
                        && y > 8
                        && w.get(&(x, y, 22)).is_some_and(|&g| is_glass(g))
                        && w.get(&(x, y, 20)).is_none_or(|&f| f == AIR)
                })
                .count();
            assert_eq!(out, 0, "way {id}: something hangs before an open loggia");
        }
        assert!(seen > 0, "no loggias among 40 Tokyo flats");
    }

    #[test]
    fn segmental_heads_rise_from_the_piers() {
        let old: &[(&str, &str)] = &[
            ("building", "apartments"),
            ("building:levels", "4"),
            ("height", "16"),
            ("start_date", "1895"),
        ];
        let mut seen = 0;
        for id in 1200..1260u64 {
            let w = world(prague(), id, old);
            // A bottom stair beside a top stair, a block out from the street front.
            let springer = w.iter().any(|(&(x, y, z), &b)| {
                z == 19
                    && b.name().ends_with("_stairs")
                    && w.get(&(x + 1, y, z))
                        .is_some_and(|n| n.name().ends_with("_stairs"))
            });
            if springer {
                seen += 1;
            }
        }
        assert!(seen > 0, "no segmental heads among 60 old Prague fronts");
    }

    #[test]
    fn prewar_houses_get_porches_on_a_share() {
        let house: &[(&str, &str)] = &[
            ("building", "house"),
            ("building:levels", "2"),
            ("roof:shape", "gabled"),
            ("start_date", "1910"),
        ];
        let chicago = LLBBox::new(41.88, -87.80, 41.89, -87.79).unwrap();
        let with = (1500..1520u64)
            .filter(|&id| {
                let w = world_of(chicago, id, (20, 20, 33, 31), house);
                // Posts on the street-side row, a deck under them.
                w.iter().any(|(&(x, y, z), &b)| {
                    z == 20
                        && b == BIRCH_FENCE
                        && w.get(&(x, y - 1, z))
                            .is_some_and(|d| d.name().ends_with("_slab"))
                })
            })
            .count();
        assert!(
            (3..20).contains(&with),
            "{with} of 20 pre-war houses got porches"
        );
    }
}
