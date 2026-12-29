//! Facade kit: loggias, striped shop awnings and segmental window heads,
//! each rolled once per building and repeated per bay and storey.

use super::*;

/// What of the kit a building carries; all off on most.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FacadeKit {
    pub(super) loggia: Option<Loggia>,
    /// Trapdoors of the two stripes of a shop awning.
    pub(super) stripes: Option<[Block; 2]>,
    /// Segmental arched heads over the windows.
    pub(super) segmental: bool,
    /// Round heads cut into the existing window recess, without changing bay spacing.
    pub(super) round_heads: bool,
}

/// Balconies cut into the wall: a parapet in the wall plane, the glass two back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Loggia {
    /// Outward normals of the walls that carry them; a second of (0, 0) is none.
    faces: [(i32, i32); 2],
    /// Every bay, or every other one in stacks.
    every: i32,
    parapet: Parapet,
    /// Window and pier widths of the whole building.
    bays: BayRhythm,
    /// One band the length of the wall, piers and steps included, the glass a single cell back.
    band: bool,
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

    pub(super) fn band(&self) -> bool {
        self.band
    }

    pub(super) fn bay(&self, slot: BaySlot) -> bool {
        match slot {
            BaySlot::Window { bay, .. } => self.band || bay % self.every == 0,
            BaySlot::Pier => self.band,
            _ => false,
        }
    }

    // A band's parapet is one slab at any storey height: two would leave a gap between them.
    fn parapet_rows(&self, cycle: i32) -> i32 {
        if cycle >= 5 && !self.band {
            2
        } else {
            1
        }
    }
}

/// Whether the storey of row `h` carries a recessed band: an upper one whose opening no wall top or top band closes.
pub(super) fn band_storey(config: &BuildingConfig, h: i32) -> bool {
    let top = config.start_y_offset + config.building_height;
    let band = config.top_band.map_or(0, |(_, rows)| rows);
    let lintel = h - config.floor_row(h) + config.floor_cycle;
    h > config.ground_floor_top() && lintel <= top && lintel - 1 <= top - band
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
    let round_heads = loggia.is_none()
        && config.punched_windows()
        && config.condition == BuildingCondition::Normal
        && !config.plain_windows
        && config.dressed
        && !config.coursed
        && matches!(
            config.window_archetype,
            WindowArchetype::Portrait | WindowArchetype::Wide | WindowArchetype::Hooded
        )
        && crate::osm_parser::is_romanesque(&inp.element.tags)
        && arch_stair(config.wall_block).is_some();
    FacadeKit {
        loggia,
        round_heads,
        stripes: pick_stripes(config, inp),
        segmental: !round_heads && pick_segmental(config, inp),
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

/// Whether the building may hang balconies of its own, a band or the odd
/// stack, which a loggia must never take the place of.
fn hung_balconies(config: &BuildingConfig) -> bool {
    config.balcony_housing()
        && config.punched_windows()
        && (!config.is_tall_building
            || matches!(
                config.balcony_band,
                BalconyBand::EveryBay | BalconyBand::Alternating | BalconyBand::Run
            ))
}

/// Blocks one flat step off a wall's tone, never a contrasting colour; none
/// for a wall without a near neighbour.
fn near_tones(wall: Block) -> &'static [Block] {
    match wall {
        WHITE_CONCRETE | CALCITE | QUARTZ_BLOCK | SMOOTH_QUARTZ => &[SMOOTH_STONE],
        LIGHT_GRAY_CONCRETE | LIGHT_GRAY_CONCRETE_POWDER => &[SMOOTH_STONE],
        SMOOTH_STONE | POLISHED_ANDESITE | STONE_BRICKS => &[LIGHT_GRAY_CONCRETE],
        _ => &[],
    }
}

fn roll(seed: u64, salt: u64) -> f64 {
    element_rng(seed ^ salt).random::<f64>()
}

/// Post-war fabric: dated so, or undated and unrendered, free-standing of five
/// storeys or a long flat-roofed slab.
fn postwar(config: &BuildingConfig, inp: &KitInputs) -> bool {
    if let Some(y) = inp.start_year {
        return y >= 1945;
    }
    let five = storeys(config) >= 5;
    match config.era {
        ArchEra::PostWarPanel | ArchEra::Contemporary => true,
        ArchEra::Unknown => {
            !config.dressed
                || (five && !inp.roof_ctx.attached)
                || (five && inp.flat_roof && is_slab(&inp.element.nodes, inp.roof_ctx.scale))
        }
        _ => false,
    }
}

/// Clearly pre-1914 fabric: dated so, listed, or of a pre-war era, and never
/// what `postwar` reads as post-war.
fn pre_1914(config: &BuildingConfig, inp: &KitInputs) -> bool {
    let listed = ["heritage", "listed_status", "historic"]
        .iter()
        .any(|k| inp.element.tags.get(*k).is_some_and(|v| v != "no"));
    match inp.start_year {
        Some(y) => y < 1914,
        None => {
            !postwar(config, inp)
                && (listed
                    || matches!(
                        config.era,
                        ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar
                    ))
        }
    }
}

/// Loggias on post-war and later flats in East Asia, southern Europe, Latin
/// America and the estates of Central and Eastern Europe.
fn pick_loggia(config: &BuildingConfig, inp: &KitInputs) -> Option<Loggia> {
    use MaterialRegion as M;
    if let Some(band) = recessed_band(config, inp) {
        return Some(band);
    }
    if !housing(config, inp)
        || !config.punched_windows()
        || !config.recess_windows
        || !config.is_ground_level
        || config.condition != BuildingCondition::Normal
        || config.fire_escape
        || hung_balconies(config)
        || config.balcony_band == BalconyBand::Bare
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
        || pre_1914(config, inp)
    {
        return None;
    }
    let old = matches!(
        config.era,
        ArchEra::HistoricOrnate | ArchEra::TraditionalPreWar
    );
    let postwar = postwar(config, inp);
    let materials = inp.roof_ctx.materials;
    let chance = match materials {
        M::Japan | M::Korea | M::EastAsia if !old => 0.5,
        M::Mediterranean | M::LatinAmerica | M::SouthernCone | M::Chile if postwar => 0.45,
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
    // East Asia runs them the width of the flat; elsewhere every bay or in stacks.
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
    // A solid parapet is a panel a tone off the wall; else, or in a low storey, a rail.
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
        bays,
        band: false,
    })
}

/// The recessed band of a slab whose sunny side steps too steeply for balconies hung out.
fn recessed_band(config: &BuildingConfig, inp: &KitInputs) -> Option<Loggia> {
    let face = config.recessed_band.as_ref()?.0;
    if !config.punched_windows()
        || !config.is_ground_level
        || config.condition != BuildingCondition::Normal
        || config.fire_escape
        || config.balcony_band == BalconyBand::Bare
        || inp.element.tags.contains_key("building:part")
    {
        return None;
    }
    // A slab of the parapet's stone: half a block reads as a rail before the opening.
    let slab = match config.balcony_kit {
        BalconyKit::Parapet {
            block: WHITE_CONCRETE | SMOOTH_QUARTZ,
            ..
        } => SMOOTH_QUARTZ_SLAB,
        BalconyKit::Parapet { .. } => SMOOTH_STONE_SLAB,
        _ if rooftops::hash2(config.style_seed ^ 0xBA1C_5AB5, 0, 0) & 1 == 0 => SMOOTH_QUARTZ_SLAB,
        _ => SMOOTH_STONE_SLAB,
    };
    Some(Loggia {
        faces: [face, (0, 0)],
        every: 1,
        parapet: Parapet::Solid(slab),
        bays: config.bays,
        band: true,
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

/// A long, thin block: a wall of 40 m or more, about 16 m deep.
fn is_slab(nodes: &[ProcessedNode], scale: f64) -> bool {
    let scale = scale.max(0.1);
    let longest = nodes
        .windows(2)
        .map(|w| f64::from(w[1].x - w[0].x).hypot(f64::from(w[1].z - w[0].z)))
        .fold(0.0, f64::max);
    longest >= 40.0 * scale && ring_area_blocks(nodes) / longest <= 16.0 * scale
}

/// The bays a loggia building lays its walls out in.
pub(super) fn bays(kit: &FacadeKit, bays: BayRhythm, surrounds: bool) -> BayRhythm {
    if let Some(l) = kit.loggia {
        return l.bays;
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
    h: i32,
) -> Option<Block> {
    let l = config.kit.loggia?;
    let floor_row = config.floor_row(h);
    if !col.loggia || floor_row == 0 || !l.bay(slot) || (l.band && !band_storey(config, h)) {
        return None;
    }
    Some(match l.parapet {
        Parapet::Solid(b) if floor_row <= l.parapet_rows(config.floor_cycle) => b,
        _ => AIR,
    })
}

/// Carves the loggias the wall left open, a block deep with the glass behind;
/// returns the cells carved, which the interior leaves alone.
pub(super) fn generate_loggias(
    editor: &mut WorldEditor,
    element: &ProcessedWay,
    config: &BuildingConfig,
    facade: &FacadePlan,
    floor: &FnvHashSet<(i32, i32)>,
) -> FnvHashSet<(i32, i32)> {
    let mut carved = FnvHashSet::default();
    let Some(l) = config.kit.loggia else {
        return carved;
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
    // How far out each column beside a band stands, and whether the band opens it.
    let out_of = |wc: &WallColumn| wc.x * wc.normal.0 + wc.z * wc.normal.1;
    let band_out: FnvHashMap<(usize, i32), (i32, bool)> = columns
        .iter()
        .filter(|wc| l.band && wc.normal != (0, 0))
        .map(|wc| {
            (
                (wc.run, wc.pos),
                (out_of(wc), wc.loggia && l.bay(wc.slot())),
            )
        })
        .collect();
    for wc in columns.iter() {
        if !(wc.loggia || l.band) || wc.normal == (0, 0) || config.is_flat_column(wc.x, wc.z) {
            continue;
        }
        let col = wc.facade(facade);
        let (nx, nz) = wc.normal;
        let back = |d: i32| (wc.x - nx * d, wc.z - nz * d);
        let here = wc.loggia && l.bay(wc.slot());
        if l.band {
            // Glass behind a window, wall behind a pier; a column a step out from a band bay turns the parapet.
            let behind = (wc.x - nx, wc.z - nz);
            let lower = |d: i32| {
                band_out
                    .get(&(wc.run, wc.pos + d))
                    .is_some_and(|&(out, band)| out < out_of(wc) && (here || band))
            };
            let step = lower(-1) || lower(1);
            if !open(behind) || (!here && !step) {
                continue;
            }
            carved.insert(behind);
            for h in config.ground_floor_top() + 1..=top {
                let r = config.floor_row(h);
                if r == 0 || !band_storey(config, h) || config.party_at(h, col) {
                    continue;
                }
                // Behind a pier the wall stands on, so no room is seen through pier to pier.
                let block = if step && r <= l.parapet_rows(config.floor_cycle) {
                    match l.parapet {
                        Parapet::Solid(b) | Parapet::Rail(b) => b,
                    }
                } else if here && wc.slot().is_window() {
                    glass
                } else {
                    config.wall_block
                };
                editor.set_block_absolute(block, behind.0, h + abs, behind.1, None, Some(&[]));
            }
            continue;
        }
        let beside = !here && (l.bay(wc.slot_at(-1)) || l.bay(wc.slot_at(1)));
        if !here && !beside {
            continue;
        }
        carved.extend((1..=2).map(back).filter(|&c| open(c)));
        let along = if nx != 0 { (0, 1) } else { (1, 0) };
        for h in config.ground_floor_top() + 1..=top {
            let r = config.floor_row(h);
            if config.party_at(h, col) {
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
                    if r <= l.parapet_rows(config.floor_cycle) {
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
    carved
}

/// Stripes on a share of the shop awnings of older fronts, most in Europe.
fn pick_stripes(config: &BuildingConfig, inp: &KitInputs) -> Option<[Block; 2]> {
    if config.ground != GroundFloor::Shopfront || postwar(config, inp) {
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

/// Segmental arched heads on a share of pre-1914 European masonry fronts.
fn pick_segmental(config: &BuildingConfig, inp: &KitInputs) -> bool {
    if inp.roof_ctx.region != BuildingRegion::Europe
        || config.plain_windows
        || !config.dressed
        || config.coursed
        || config.condition != BuildingCondition::Normal
        || !pre_1914(config, inp)
        || !matches!(
            config.window_archetype,
            WindowArchetype::Portrait | WindowArchetype::Wide
        )
        || is_timber(config.wall_block)
        || is_glass_wall(config.wall_block)
        || config.wall_block.name().contains("concrete")
        // A band on every floor line runs into the heads.
        || config.floor_band.is_some()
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
) {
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
        return;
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
        }
        return;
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
        return;
    }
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
        rect: (i32, i32, i32, i32),
        tags: &[(&str, &str)],
    ) -> HashMap<(i32, i32, i32), Block> {
        world_back(ll, id, rect, 2, tags, false)
    }

    /// `world_of` with the road's near edge `back` blocks north of the building.
    fn world_back(
        ll: LLBBox,
        id: u64,
        (x0, z0, x1, z1): (i32, i32, i32, i32),
        back: i32,
        tags: &[(&str, &str)],
        interior: bool,
    ) -> HashMap<(i32, i32, i32), Block> {
        let xz = XZBBox::rect_from_xz_lengths(70.0, 60.0).unwrap();
        let road = bitmap_with_rect(&xz, 0, z0 - back - 3, 69, z0 - back);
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
            row_runs: crate::element_processing::buildings::no_row_runs(),
            streets: None,
            eras: None,
            bridge_decks: None,
        };
        let mut args = args();
        args.interior = interior;
        generate_buildings(&mut editor, &way, &args, None, None, &ctx, way.id);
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
    fn loggias_come_on_a_share_of_postwar_towers_only() {
        let tower: &[(&str, &str)] = &[
            ("building", "apartments"),
            ("building:levels", "16"),
            ("start_date", "1985"),
        ];
        let with = (1000..1060u64)
            .filter(|&id| loggia_cells(&world(tokyo(), id, tower)) > 0)
            .count();
        assert!(
            (3..=50).contains(&with),
            "{with} of 60 post-war towers got loggias"
        );
        // A block that may hang balconies of its own keeps them instead.
        let flats: &[(&str, &str)] = &[
            ("building", "apartments"),
            ("building:levels", "6"),
            ("start_date", "1972"),
        ];
        for id in 1000..1030u64 {
            assert_eq!(loggia_cells(&world(halle(), id, flats)), 0, "way {id}");
        }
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
            ("building:levels", "16"),
            ("start_date", "1985"),
        ];
        let mut seen = 0;
        for id in 1100..1140u64 {
            let w = world(tokyo(), id, flats);
            if loggia_cells(&w) == 0 {
                continue;
            }
            seen += 1;
            let at = |x: i32, y: i32, z: i32| w.get(&(x, y, z)).copied().unwrap_or(AIR);
            // A loggia row: open room a block in, glass two in.
            let open = |x: i32, y: i32| at(x, y, 21) == AIR && is_glass(at(x, y, 22));
            for x in 10..=45 {
                for y in 1..110 {
                    if !open(x, y) {
                        continue;
                    }
                    let b = at(x, y, 20);
                    assert!(
                        !is_glass(b) || b == GLASS_PANE,
                        "way {id}: glass in the plane before the loggia at {x},{y}"
                    );
                    // The lowest row of each storey's opening stands on a parapet or rail.
                    if !open(x, y - 1) {
                        assert!(b != AIR, "way {id}: no parapet or rail at {x},{y}");
                    }
                    assert!(
                        at(x, y, 19) == AIR || at(x, y, 20) != AIR,
                        "way {id}: something hangs before an open loggia at {x},{y}"
                    );
                }
            }
        }
        assert!(seen > 0, "no loggias among 40 Tokyo towers");
    }

    #[test]
    fn a_windowless_part_has_no_wall_or_gable_lights() {
        let mut tags = vec![
            ("building", "apartments"),
            ("building:levels", "4"),
            ("building:material", "brick"),
            ("roof:shape", "gabled"),
            ("roof:levels", "1"),
        ];
        let upper_glass = |tags: &[(&str, &str)]| {
            world(halle(), 1200, tags)
                .into_iter()
                .filter(|((_, y, _), b)| *y > 5 && is_glass_wall(*b))
                .count()
        };
        assert!(upper_glass(&tags) > 10);
        tags.push(("window", "no"));
        assert_eq!(upper_glass(&tags), 0);
    }

    #[test]
    fn mapped_round_heads_preserve_the_recessed_glass() {
        let mut tags = vec![
            ("building", "office"),
            ("height", "27"),
            ("building:levels", "6"),
            ("start_date", "1890"),
            ("building:material", "brick"),
            ("roof:shape", "flat"),
        ];
        let heads = |tags: &[(&str, &str)]| {
            let w = world(
                LLBBox::new(47.59, -122.34, 47.60, -122.33).unwrap(),
                140345971,
                tags,
            );
            w.iter()
                .filter(|&(&(x, y, z), &b)| {
                    z == 20
                        && y > 6
                        && b == BRICK_STAIRS
                        && w.get(&(x, y, z + 1)).is_some_and(|b| is_glass_wall(*b))
                })
                .count()
        };
        assert_eq!(heads(&tags), 0);
        tags.push(("building:architecture", "neo-romanesque"));
        assert!(heads(&tags) >= 4);
        tags.push(("window", "no"));
        assert_eq!(heads(&tags), 0);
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
            let stair = |x: i32, y: i32, z: i32| {
                w.get(&(x, y, z))
                    .is_some_and(|b| b.name().ends_with("_stairs"))
            };
            // Repeated runs of a window plus two springers; hoods and cornices differ.
            let arch = (18..=21).any(|z| {
                (1..60).any(|y| {
                    let mut runs = 0;
                    let mut x = 8;
                    while x <= 47 {
                        if !stair(x, y, z) {
                            x += 1;
                            continue;
                        }
                        let start = x;
                        while stair(x, y, z) {
                            x += 1;
                        }
                        if (4..=5).contains(&(x - start)) {
                            runs += 1;
                        }
                    }
                    runs >= 3
                })
            });
            if arch {
                seen += 1;
            }
        }
        assert!(seen > 0, "no segmental arches among 60 old Prague fronts");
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

    #[test]
    fn a_porch_always_has_the_door() {
        let house: &[(&str, &str)] = &[
            ("building", "house"),
            ("building:levels", "2"),
            ("roof:shape", "gabled"),
            ("start_date", "1910"),
        ];
        let chicago = LLBBox::new(41.88, -87.80, 41.89, -87.79).unwrap();
        // Narrow and deep, its front ten blocks back from the road.
        let mut porches = 0;
        for (id, (x0, z0, x1, z1)) in (1600..1640u64)
            .map(|id| (id, (30, 25, 37, 38)))
            .chain((1640..1680u64).map(|id| (id, (30, 25, 39, 40))))
        {
            let w = world_back(chicago, id, (x0, z0, x1, z1), 11, house, false);
            let post = |x: i32, z: i32| {
                (1..8).any(|y| {
                    w.get(&(x, y, z)) == Some(&BIRCH_FENCE)
                        && w.get(&(x, y - 1, z))
                            .is_some_and(|d| d.name().ends_with("_slab"))
                })
            };
            let door = |x: i32, z: i32| {
                (1..8).any(|y| {
                    w.get(&(x, y, z))
                        .is_some_and(|b| b.name().ends_with("_door"))
                })
            };
            // Posts away from the corners, which two sides share.
            let sides = [
                (
                    (x0 + 1..x1).any(|x| post(x, z0)),
                    (x0..=x1).any(|x| door(x, z0 + 2)),
                ),
                (
                    (x0 + 1..x1).any(|x| post(x, z1)),
                    (x0..=x1).any(|x| door(x, z1 - 2)),
                ),
                (
                    (z0 + 1..z1).any(|z| post(x0, z)),
                    (z0..=z1).any(|z| door(x0 + 2, z)),
                ),
                (
                    (z0 + 1..z1).any(|z| post(x1, z)),
                    (z0..=z1).any(|z| door(x1 - 2, z)),
                ),
            ];
            for (porch, has_door) in sides {
                assert!(!porch || has_door, "way {id}: a porch without the door");
                porches += usize::from(porch);
            }
        }
        assert!(porches > 0, "no porch on any of the deep houses");
    }

    // A porch rail joins its posts and stops short of the door's gap, also along a wall drawn
    // with a fifth node partway along it, straight or slightly bent.
    #[test]
    fn a_porch_rail_joins_its_posts() {
        let house: &[(&str, &str)] = &[
            ("building", "house"),
            ("building:levels", "2"),
            ("roof:shape", "gabled"),
            ("start_date", "1910"),
        ];
        let chicago = LLBBox::new(41.88, -87.80, 41.89, -87.79).unwrap();
        let side = |v: &Option<fastnbt::Value>, k: &str| {
            matches!(v, Some(fastnbt::Value::Compound(m))
                if m.get(k).is_some_and(|x| format!("{x:?}").contains("true")))
        };
        let (mut fences, mut bad, mut junctions) = (0, Vec::new(), 0);
        let wide = |bend| (1640..1680u64).map(move |id| (id, (30, 25, 39, 40), bend));
        for (id, (x0, z0, x1, z1), bend) in (1600..1640u64)
            .map(|id| (id, (30, 25, 37, 38), None))
            .chain(wide(None))
            .chain(wide(Some((0, 2))))
            .chain(wide(Some((0, 9))))
            .chain(wide(Some((-1, 8))))
        {
            let xz = XZBBox::rect_from_xz_lengths(70.0, 60.0).unwrap();
            let road = bitmap_with_rect(&xz, 0, z0 - 14, 69, z0 - 11);
            let footprints = bitmap_with_rect(&xz, x0, z0, x1, z1);
            let mut way = rect_way(id, x0, z0, x1, z1, house);
            // The porch's wall, the west one, split; its door mapped at the far corner.
            if let Some((dx, dz)) = bend {
                let mut mid = way.nodes[0].clone();
                (mid.id, mid.x, mid.z) = (mid.id + 50, x0 + dx, z0 + dz);
                way.nodes[3].tags.insert("entrance".into(), "main".into());
                way.nodes.insert(4, mid);
            }
            let mut editor = test_editor_at(&xz, chicago);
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
            let mut args = args();
            args.interior = false;
            generate_buildings(&mut editor, &way, &args, None, None, &ctx, way.id);
            let fence = |x, y, z| editor.get_block_absolute(x, y, z) == Some(BIRCH_FENCE);
            for x in x0 - 3..=x1 + 3 {
                for z in z0 - 3..=z1 + 3 {
                    for y in 1..8 {
                        if !fence(x, y, z) {
                            continue;
                        }
                        fences += 1;
                        if bend.is_some_and(|(dx, dz)| (x, z) == (x0 + dx, z0 + dz))
                            && fence(x, y, z + 1)
                        {
                            junctions += 1;
                        }
                        let props = editor.block_properties_absolute(x, y, z);
                        for (k, dx, dz) in [
                            ("north", 0, -1),
                            ("south", 0, 1),
                            ("east", 1, 0),
                            ("west", -1, 0),
                        ] {
                            let there = editor.get_block_absolute(x + dx, y, z + dz);
                            let joined = side(&props, k);
                            if (fence(x + dx, y, z + dz) && !joined)
                                || (joined && there.is_none_or(|b| b == AIR))
                            {
                                bad.push((id, x, y, z, k));
                            }
                        }
                    }
                }
            }
        }
        assert!(fences > 0 && junctions > 0, "{fences} {junctions}");
        assert!(bad.is_empty(), "{bad:?}");
    }

    #[test]
    fn interiors_leave_loggias_alone() {
        let tower: &[(&str, &str)] = &[
            ("building", "apartments"),
            ("building:levels", "16"),
            ("start_date", "1985"),
        ];
        let mut seen = 0;
        for id in 1100..1130u64 {
            let rect = (10, 20, 45, 36);
            let plain = world_back(tokyo(), id, rect, 2, tower, false);
            if loggia_cells(&plain) == 0 {
                continue;
            }
            let furnished = world_back(tokyo(), id, rect, 2, tower, true);
            seen += 1;
            for (&(x, y, z), &b) in &plain {
                let loggia = (21..=22).contains(&z)
                    && plain.get(&(x, y, 21)).is_some_and(|&a| a == AIR)
                    && plain.get(&(x, y, 22)).is_some_and(|&g| is_glass(g));
                let slab = (21..=22).contains(&z)
                    && [y - 1, y + 1].iter().any(|&v| {
                        plain.get(&(x, v, 21)).is_some_and(|&a| a == AIR)
                            && plain.get(&(x, v, 22)).is_some_and(|&g| is_glass(g))
                    });
                if loggia || slab {
                    assert_eq!(
                        furnished.get(&(x, y, z)),
                        Some(&b),
                        "way {id}: the interior changed a loggia at {x},{y},{z}"
                    );
                }
            }
        }
        assert!(seen > 0, "no loggias among 30 Tokyo towers");
    }

    // A band opens no storey that a top band closes, and its parapet is one slab at any storey height.
    #[test]
    fn a_band_keeps_clear_of_a_top_band() {
        use super::super::style_tests::test_config;
        let ring: Vec<ProcessedNode> = [(0, 0), (20, 0), (20, 10), (0, 10), (0, 0)]
            .iter()
            .enumerate()
            .map(|(i, &(x, z))| ProcessedNode {
                id: i as u64,
                tags: Default::default(),
                x,
                z,
            })
            .collect();
        for cycle in [3, 5] {
            let mut config = test_config(12, false, false);
            config.floor_cycle = cycle;
            // Two storeys over the ground floor.
            let first = config.ground_floor_top() + 1;
            config.building_height = first + 2 * cycle - config.start_y_offset;
            config.kit.loggia = Some(Loggia {
                faces: [(0, 1), (0, 0)],
                every: 1,
                parapet: Parapet::Solid(SMOOTH_STONE_SLAB),
                bays: config.bays,
                band: true,
            });
            let columns = facade_columns(&ring, &config);
            let wc = columns
                .iter()
                .find(|wc| wc.slot().is_window())
                .expect("a window column");
            let col = ColumnFacade {
                loggia: true,
                ..wc.facade(&FacadePlan::empty())
            };
            let storey = |config: &BuildingConfig, floor: i32| -> Vec<Block> {
                (floor + 1..floor + cycle)
                    .map(|h| determine_wall_block_at_position_pristine(h, config, col))
                    .collect()
            };
            let mut open = vec![SMOOTH_STONE_SLAB];
            open.resize(cycle as usize - 1, AIR);
            assert_eq!(storey(&config, first), open, "cycle {cycle}");
            assert_eq!(storey(&config, first + cycle), open, "cycle {cycle}");
            config.top_band = Some((GRAY_CONCRETE, 2));
            assert_eq!(storey(&config, first), open, "cycle {cycle}");
            let top = storey(&config, first + cycle);
            assert!(
                !top.contains(&AIR) && !top.contains(&SMOOTH_STONE_SLAB),
                "cycle {cycle}: {top:?} under a top band"
            );
        }
    }
}
