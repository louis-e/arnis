//! Half-timbered walls: dark posts and rails over plaster infill, laid on the window bays,
//! where the building is mapped so or stands in an old town of a timber-framing region.

use super::{cached_prop_block, BuildingConfig, ColumnFacade, MaterialRegion, WallColumn};
use crate::block_definitions::*;
use crate::deterministic_rng::element_rng;
use rand::Rng;
use std::collections::HashMap;

/// What the blind panels between the posts carry, one motif per building.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Brace {
    /// Plain panels between the posts.
    Plain,
    /// A brace rising to the corner post in each blind panel, mirrored about the middle.
    Feet,
    /// A cross in each blind panel.
    Cross,
    /// Close studding: a stud on every other column.
    Studs,
}

/// The ground storey under the frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TimberGround {
    Framed,
    /// Plastered masonry, the frame starting at the first floor.
    Masonry,
    /// An umgebinde's log room: horizontal logs between the posts.
    Logs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TimberFrame {
    pub frame: Block,
    pub brace: Brace,
    /// Joist ends along the floor lines.
    pub joists: bool,
    pub ground: TimberGround,
}

/// What decides whether a building is half-timbered.
pub(super) struct TimberInputs<'a> {
    pub tags: &'a HashMap<String, String>,
    pub materials: MaterialRegion,
    pub lat: f64,
    pub lon: f64,
    pub seed: u64,
    /// Walls mostly on the grid, where a frame reads cleanly.
    pub clean_walls: bool,
}

fn norm(v: &str) -> String {
    v.split(';')
        .next()
        .unwrap_or(v)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Mapped as timber framed: Some(true) for an umgebinde.
fn mapped_timber(tags: &HashMap<String, String>) -> Option<bool> {
    for key in [
        "building:material",
        "building:facade:material",
        "facade:material",
        "building:structure",
    ] {
        if let Some(v) = tags.get(key) {
            if matches!(
                norm(v).as_str(),
                "timberframing" | "timberframe" | "halftimber" | "halftimbered" | "fachwerk"
            ) {
                return Some(false);
            }
        }
    }
    match tags
        .get("building:architecture")
        .or_else(|| tags.get("architecture"))
        .map(|v| norm(v))
        .as_deref()
    {
        Some("umgebinde") => Some(true),
        Some("timberframe" | "halftimbered" | "fachwerk" | "tudor" | "tudorrevival") => Some(false),
        _ => None,
    }
}

/// The timber-framing region a place lies in, which sets its brace habits.
fn region_of(materials: MaterialRegion, lat: f64, lon: f64) -> Option<Region> {
    use MaterialRegion as M;
    let within = |a: f64, b: f64, c: f64, d: f64| (a..=b).contains(&lat) && (c..=d).contains(&lon);
    if materials == M::France && within(47.4, 49.15, 6.8, 8.3) {
        return Some(Region::Alsace);
    }
    if materials == M::France && within(48.2, 50.1, -1.95, 1.85) {
        return Some(Region::Normandy);
    }
    if materials == M::BritishIsles && within(50.6, 54.2, -3.1, 1.8) {
        return Some(Region::England);
    }
    if materials == M::Nordic && within(54.55, 57.8, 8.0, 12.7) {
        return Some(Region::Denmark);
    }
    if matches!(materials, M::Central | M::CentralEast | M::BrickNorth) {
        if within(46.8, 47.75, 6.9, 9.9) {
            return Some(Region::Switzerland);
        }
        let germany = within(47.75, 55.1, 6.0, 15.0)
            // The Netherlands, Bohemia and Austria inside that box.
            && !(lat >= 51.8 && lon < 7.05)
            && !(lat < 50.3 && lon > 12.5)
            && !(lat < 48.7 && lon > 13.0);
        if germany {
            return Some(Region::Germany);
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Region {
    Germany,
    Alsace,
    Normandy,
    Switzerland,
    Denmark,
    England,
}

/// Whether the building is mapped as timber framed: plastered panels whatever its walls.
pub(super) fn is_mapped(tags: &HashMap<String, String>) -> bool {
    mapped_timber(tags).is_some()
}

/// The frame of a building mapped as timber framed, where its walls show one cleanly.
pub(super) fn timber_frame_for(i: &TimberInputs) -> Option<TimberFrame> {
    let mapped = mapped_timber(i.tags);
    if mapped.is_none() || !i.clean_walls {
        return None;
    }
    let region = region_of(i.materials, i.lat, i.lon);
    let mut rng = element_rng(i.seed ^ 0x7153_B3A0_0000_0002);
    // Normandy and Tudor England stud closely; the German lands brace their panels.
    let brace = match region {
        Some(Region::Normandy | Region::England) if rng.random_bool(0.7) => Brace::Studs,
        _ => match rng.random_range(0..100u32) {
            0..=44 => Brace::Feet,
            45..=69 => Brace::Cross,
            70..=84 => Brace::Plain,
            _ => Brace::Studs,
        },
    };
    let ground = if mapped == Some(true) {
        TimberGround::Logs
    } else if rng.random_bool(0.6) {
        TimberGround::Framed
    } else {
        TimberGround::Masonry
    };
    Some(TimberFrame {
        frame: DARK_OAK_LOG,
        brace,
        joists: rng.random_bool(0.6),
        ground,
    })
}

/// Plaster for the panels: white or cream.
pub(super) fn infill_for(seed: u64) -> Block {
    match element_rng(seed ^ 0x7153_B3A0_0000_0003).random_range(0..10u32) {
        0..=6 => WHITE_CONCRETE,
        _ => SMOOTH_SANDSTONE,
    }
}

/// A column's place in the frame: a post, or a cell of a blind panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TimberColumn {
    post: bool,
    /// Offset in its blind panel, the panel's width, and whether it lies left of the
    /// run's middle.
    panel: Option<(i32, i32, bool)>,
}

/// How the frame stands at a wall column, from the bays of its run.
pub(super) fn timber_column(frame: &TimberFrame, wc: &WallColumn) -> TimberColumn {
    let (len, i) = (wc.upper.len, wc.pos);
    let window = |p: i32| p >= 0 && p < len && wc.upper.slot(p).is_window();
    let plain = TimberColumn {
        post: false,
        panel: None,
    };
    if len <= 2 || i == 0 || i == len - 1 {
        return TimberColumn {
            post: true,
            panel: None,
        };
    }
    // A narrow wall keeps its corner posts and rails, no more.
    if window(i) || len <= 4 {
        return plain;
    }
    // The solid stretch this column stands in, between windows or the corner posts.
    let (mut a, mut b) = (i, i);
    while a > 1 && !window(a - 1) {
        a -= 1;
    }
    while b + 2 < len && !window(b + 1) {
        b += 1;
    }
    let width = b - a + 1;
    let end = !window(a - 1) || !window(b + 1);
    if !end {
        // A pier between two windows: a post up its middle, plaster either side.
        let off = 2 * (i - a) - (width - 1);
        return TimberColumn {
            post: off.abs() <= 1 && (width % 2 == 1 || off != 0),
            panel: None,
        };
    }
    if frame.brace == Brace::Studs && width >= 5 {
        // Close studding: a stud on every other column, even about the stretch.
        let post = (i - a) % 2 == 1 && (b - i) % 2 == 1;
        return TimberColumn { post, panel: None };
    }
    // A blind stretch at a corner is split by studs into panels two or three wide.
    let studs = (1..=width / 3)
        .find(|&k| {
            let rest = width - k;
            rest % (k + 1) == 0 && (2..=3).contains(&(rest / (k + 1)))
        })
        .filter(|_| width >= 5)
        .unwrap_or(0);
    let (at, panel_w) = if studs > 0 {
        let panel = (width - studs) / (studs + 1);
        let off = i - a;
        if (off + 1) % (panel + 1) == 0 {
            return TimberColumn {
                post: true,
                panel: None,
            };
        }
        (off % (panel + 1), panel)
    } else {
        (i - a, width)
    };
    let start = i - at;
    TimberColumn {
        post: false,
        panel: Some((at, panel_w, 2 * start + panel_w - 1 < len - 1)),
    }
}

/// The frame block at row `h` of a wall column, None for plaster or what the wall has.
pub(super) fn timber_cell(
    config: &BuildingConfig,
    frame: &TimberFrame,
    wc: &WallColumn,
    col: ColumnFacade,
    tc: &TimberColumn,
    h: i32,
) -> Option<crate::block_definitions::BlockWithProperties> {
    if col.party_at(h, config.start_y_offset, config.floor_cycle) {
        return None;
    }
    let top = config.start_y_offset + config.building_height;
    let gft = config.ground_floor_top();
    let plinth = config.start_y_offset
        + if config.base_course_block.is_some() {
            config.base_course_rows()
        } else {
            0
        };
    if h <= plinth || h > top {
        return None;
    }
    let along = if wc.normal.0 != 0 { "z" } else { "x" };
    let across = if wc.normal.0 != 0 { "x" } else { "z" };
    let log = |axis: &str| Some(cached_prop_block(frame.frame, &[("axis", axis)]));
    let ground = h <= gft;
    if ground {
        match frame.ground {
            TimberGround::Masonry => return None,
            TimberGround::Logs => return log(if tc.post { "y" } else { along }),
            TimberGround::Framed => {}
        }
    }
    if tc.post {
        return log("y");
    }
    // The eave covers the wall plate; the floor lines carry the rails.
    let floor_line = !ground && config.floor_row(h) == 0 && h < top;
    if floor_line {
        let ends = frame.joists && floor_line && wc.pos % 2 == 0;
        return log(if ends { across } else { along });
    }
    let (at, width, left) = tc.panel?;
    // A brace wants room: in a panel under three wide it only zigzags.
    if width < 3 || !matches!(frame.brace, Brace::Feet | Brace::Cross) {
        return None;
    }
    // The rows between the rails of this storey.
    let (lo, hi) = if ground {
        (plinth + 1, gft)
    } else {
        let lo = h - config.floor_row(h) + 1;
        (lo, (lo + config.floor_cycle - 2).min(top))
    };
    let rows = hi - lo + 1;
    if rows < 2 {
        return None;
    }
    let j = h - lo;
    let rise = (j * (width - 1) + (rows - 1) / 2) / (rows - 1);
    let cross = frame.brace == Brace::Cross && width >= 4 && rows >= 4;
    let on = if cross {
        at == rise || at == width - 1 - rise
    } else if left {
        at == rise
    } else {
        at == width - 1 - rise
    };
    on.then(|| cached_prop_block(frame.frame, &[("axis", along)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(tags: &[(&str, &str)], lat: f64, clean_walls: bool) -> Option<TimberFrame> {
        let tags: HashMap<String, String> = tags
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        timber_frame_for(&TimberInputs {
            tags: &tags,
            materials: MaterialRegion::CentralEast,
            lat,
            lon: 11.14,
            seed: 7,
            clean_walls,
        })
    }

    #[test]
    fn mapped_framing_frames_where_the_walls_allow_and_an_umgebinde_has_its_log_room() {
        let mapped = [("building:material", "timber_framing")];
        assert!(frame(&mapped, 51.79, true).is_some());
        // Mapped framing applies outside the regions too.
        assert!(frame(&mapped, 40.0, true).is_some());
        // Walls off the grid stay plaster.
        assert!(frame(&mapped, 51.79, false).is_none());
        // Nothing unmapped is framed.
        assert!(frame(&[], 51.79, true).is_none());
        let f = frame(&[("building:architecture", "umgebinde")], 51.79, true).unwrap();
        assert_eq!(f.ground, TimberGround::Logs);
    }
}

#[cfg(test)]
mod layout_tests {
    use super::super::{BayLayout, BayRhythm, BaySlot, WallColumn};
    use super::*;

    fn column(layout: BayLayout, pos: i32) -> WallColumn {
        WallColumn {
            x: pos,
            z: 0,
            seg: 0,
            normal: (0, -1),
            u: pos,
            run: 0,
            pos,
            upper: layout,
            shop: layout,
            stepped: false,
        }
    }

    #[test]
    fn posts_stand_at_the_corners_and_up_the_middle_of_every_pier() {
        let frame = TimberFrame {
            frame: DARK_OAK_LOG,
            brace: Brace::Feet,
            joists: true,
            ground: TimberGround::Framed,
        };
        let rhythm = BayRhythm {
            window: 2,
            pier: 3,
            corner: 3,
        };
        // Lead 4, windows of 2, 3 and 2, piers of 3: 0-3 end, 4-5, 6-8, 9-11, 12-14, 15-16.
        let layout = BayLayout::plan(21, rhythm);
        let cols: Vec<TimberColumn> = (0..21)
            .map(|p| timber_column(&frame, &column(layout, p)))
            .collect();
        let posts: Vec<i32> = (0..21).filter(|&p| cols[p as usize].post).collect();
        assert_eq!(posts, vec![0, 7, 13, 20]);
        // The blind stretch by each corner post is one braced panel.
        assert_eq!(cols[1].panel, Some((0, 3, true)));
        assert_eq!(cols[19].panel.map(|p| (p.1, p.2)), Some((3, false)));
        assert!(cols[4].panel.is_none() && !cols[4].post);
        // Mirrored about the middle.
        for p in 0..21 {
            assert_eq!(cols[p as usize].post, cols[20 - p as usize].post);
        }
        assert!(layout.slot(10).is_window() && layout.slot(7) == BaySlot::Pier);
    }

    #[test]
    fn close_studding_puts_a_stud_on_every_other_blind_column() {
        let frame = TimberFrame {
            frame: DARK_OAK_LOG,
            brace: Brace::Studs,
            joists: false,
            ground: TimberGround::Framed,
        };
        // A blind wall: no window fits.
        let layout = BayLayout::plan(
            7,
            BayRhythm {
                window: 9,
                pier: 1,
                corner: 1,
            },
        );
        let posts: Vec<bool> = (0..7)
            .map(|p| timber_column(&frame, &column(layout, p)).is_post())
            .collect();
        assert_eq!(posts, vec![true, false, true, false, true, false, true]);
    }
}
