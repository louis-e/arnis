//! Where a relief's columns go on a wall at any turn, decided from wall and relief alone so every tile lays the same.

use super::{Relief, MAX_FRONT_M};
use crate::block_definitions::{BlockWithProperties, AIR};
use crate::bresenham::bresenham_line;
use crate::world_editor::WorldEditor;
use fastnbt::Value;
use fnv::{FnvHashMap, FnvHashSet};
use std::sync::Arc;

/// Steepest a front may run off the grid and take its relief, columns left out or not.
pub(crate) const MAX_ANGLE_DEG: f64 = 45.0;
/// What runs this many columns along the wall is carried round a step; a sill or a head is not.
const WRAP_MIN: usize = 5;
/// Most relief columns left out between two shown ones.
const MAX_SKIP: usize = 9;
/// What leaving out a column with an opening costs against one of plain wall.
const OPENING_COST: f64 = 2.5;
/// How far a shown column may stand from its own place along the wall, in metres.
const MAX_SHIFT_M: f64 = 7.0;
/// Degrees off the grid from which the face follows the generator's raster of its wall.
const SNAP_DEG: f64 = 3.0;
/// How far apart the ground under the front may lie, as under a drawing's footing.
const MAX_GROUND_SPREAD: i32 = 2;
/// Deepest step the wall is closed behind.
const MAX_STEP: i32 = 8;
const OPENING: [&str; 6] = ["glass", "pane", "door", "bars", "fence", "trapdoor"];
/// Words of blocks that are no full cube.
const NOT_FULL: [&str; 20] = [
    "glass", "pane", "door", "bars", "fence", "stairs", "slab", "_wall", "trapdoor", "lantern",
    "torch", "button", "rod", "chain", "carpet", "sign", "banner", "pot", "flower", "leaves",
];
/// Words of the shell's blocks that are no wall: they stay when the shell is rebuilt plain.
const NOT_WALL: [&str; 27] = [
    "glass", "stairs", "slab", "_wall", "pane", "door", "fence", "bars", "lantern", "torch",
    "button", "sign", "banner", "carpet", "leaves", "flower", "pot", "chain", "rod", "detector",
    "cauldron", "campfire", "candle", "ladder", "vine", "rail", "lamp",
];

/// The wall's axes: columns along x or z running `dir`, depth outward `out`, `q` turns.
#[derive(Clone, Copy, Debug)]
struct Frame {
    along_x: bool,
    dir: i32,
    out: i32,
    q: u8,
}

impl Frame {
    /// World cell of column `c` at depth `t` (outward).
    fn cell(&self, c: i32, t: i32) -> (i32, i32) {
        let w = self.out * t;
        if self.along_x {
            (c, w)
        } else {
            (w, c)
        }
    }
}

/// One shown column: its world column, the relief column it shows, its face cell's depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shown {
    pub c: i32,
    pub u: usize,
    pub t: i32,
}

/// What a plan did with the relief's columns, for the run's line and the tests.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Tally {
    pub shown: usize,
    pub columns: usize,
    pub left_out_open: usize,
    pub steps: usize,
    pub steps_of_two: usize,
    pub torn_rows: usize,
    /// Laid one to one: the relief is as wide as its wall.
    pub exact: bool,
}

/// A relief laid out on one building's front, ready for the generator to lay.
pub(crate) struct Plan {
    relief: Arc<Relief>,
    frame: Frame,
    shown: Vec<Shown>,
    /// Margin columns: world column, face depth, strip column.
    margins: Vec<(i32, i32, usize)>,
    /// Per raised part: the world column under its middle and that column's face depth.
    parts: Vec<(i32, i32)>,
    /// The front's own wall cells, which the generator builds plain.
    plain: FnvHashSet<(i32, i32)>,
    /// The building's other walls, which the relief never clears.
    sides: FnvHashSet<(i32, i32)>,
    pub tally: Tally,
    /// The run's line for it, said when it is laid.
    pub line: String,
}

/// Degrees a line from `a` to `b` runs off the nearer axis of the block grid.
pub(crate) fn off_grid(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dz) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
    dx.min(dz).atan2(dx.max(dz)).to_degrees()
}

/// The ring's node nearest `p`, within a block.
fn node_at(ring: &[(i32, i32)], p: (i32, i32)) -> Option<usize> {
    let near = |&(i, n): &(usize, &(i32, i32))| {
        let gap = |a: i32, b: i32| (i64::from(a) - i64::from(b)).abs();
        let d = gap(n.0, p.0).max(gap(n.1, p.1));
        (d <= 1).then_some((d, i))
    };
    ring.iter()
        .enumerate()
        .filter_map(|e| near(&e))
        .min()
        .map(|(_, i)| i)
}

/// The ring's nodes from the front's first to its last through each of its own, the shorter way.
fn front_path(ring: &[(i32, i32)], nodes: &[(i32, i32)]) -> Option<Vec<usize>> {
    let n = ring.len().saturating_sub(1);
    if n < 3 || ring[0] != ring[n] {
        return None;
    }
    let at: Vec<usize> = nodes
        .iter()
        .map(|&p| node_at(&ring[..n], p))
        .collect::<Option<_>>()?;
    let walk = |step: usize| -> Option<(f64, Vec<usize>)> {
        let mut path = vec![at[0]];
        let mut next = 1;
        let mut i = at[0];
        let mut length = 0.0;
        while next < at.len() {
            if path.len() > n {
                return None;
            }
            let j = (i + step) % n;
            let (a, b) = (ring[i], ring[j]);
            length += f64::from(b.0 - a.0).hypot(f64::from(b.1 - a.1));
            path.push(j);
            i = j;
            while next < at.len() && at[next] == i {
                next += 1;
            }
        }
        Some((length, path))
    };
    let ways = [walk(1), walk(n - 1)];
    let best = ways
        .into_iter()
        .flatten()
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(best.1)
}

/// A straight piece of the front: its world columns with their places along the front and depths.
struct Piece {
    cols: Vec<i32>,
    s: Vec<f64>,
    w: Vec<f64>,
}

/// The piece of `front` from node `i`, for columns along x (else z) running `dir`.
fn piece(front: &[(f64, f64)], i: usize, along_x: bool, dir: i32) -> Option<Piece> {
    let (l, r) = (front[0], front[front.len() - 1]);
    let length = (r.0 - l.0).hypot(r.1 - l.1);
    let e = ((r.0 - l.0) / length, (r.1 - l.1) / length);
    let (p, q) = (front[i], front[i + 1]);
    if (q.0 - p.0).hypot(q.1 - p.1) < 1e-6 || length < 1e-6 {
        return None;
    }
    let split = |pt: (f64, f64)| if along_x { pt } else { (pt.1, pt.0) };
    let ((pc, pw), (qc, qw)) = (split(p), split(q));
    let s_of = |pt: (f64, f64)| (pt.0 - l.0) * e.0 + (pt.1 - l.1) * e.1;
    let (lo, hi) = (pc.min(qc), pc.max(qc));
    let mut cols: Vec<i32> = (lo.floor() as i32..hi.ceil() as i32)
        .filter(|&c| lo <= f64::from(c) + 0.5 && f64::from(c) + 0.5 < hi)
        .collect();
    if dir < 0 {
        cols.reverse();
    }
    if cols.is_empty() || (qc - pc).abs() < 1e-6 {
        return Some(Piece {
            cols: Vec::new(),
            s: Vec::new(),
            w: Vec::new(),
        });
    }
    let w: Vec<f64> = cols
        .iter()
        .map(|&c| pw + (f64::from(c) + 0.5 - pc) / (qc - pc) * (qw - pw))
        .collect();
    let s = cols
        .iter()
        .zip(&w)
        .map(|(&c, &w)| {
            let a = f64::from(c) + 0.5;
            s_of(if along_x { (a, w) } else { (w, a) })
        })
        .collect();
    Some(Piece { cols, s, w })
}

fn in_span(span: (f64, f64), s: f64) -> bool {
    span.0 - 1e-3 <= s && s <= span.1 + 1e-3
}

/// The world columns along the nearer axis whose middle, put on the front's line, lies in `span`.
pub(crate) fn wall_columns(front: &[(f64, f64)], span: (f64, f64)) -> usize {
    if chain_holds(front).is_err() {
        return 0;
    }
    let (l, r) = (front[0], front[front.len() - 1]);
    let along_x = (r.0 - l.0).abs() >= (r.1 - l.1).abs();
    let dir = if along_x {
        sign(r.0 - l.0)
    } else {
        sign(r.1 - l.1)
    };
    let pieces: Vec<Piece> = (0..front.len() - 1)
        .filter_map(|i| piece(front, i, along_x, dir))
        .collect();
    count_columns(pieces.iter().map(|p| (&p.cols[..], &p.s[..])), span)
}

/// The wall's own columns over `span`: each world column once, whichever piece holds it.
fn count_columns<'a>(
    pieces: impl Iterator<Item = (&'a [i32], &'a [f64])>,
    span: (f64, f64),
) -> usize {
    let mut cols = FnvHashSet::default();
    for (c, s) in pieces {
        cols.extend(
            c.iter()
                .zip(s)
                .filter(|(_, &s)| in_span(span, s))
                .map(|(c, _)| *c),
        );
    }
    cols.len()
}

/// Farthest a front's point may lie from its entry's anchor, in blocks.
const MAX_REACH: f64 = 600.0;

/// A chain short enough to walk: finite points, at most 1.1 times the longest front.
fn chain_holds(front: &[(f64, f64)]) -> Result<(), String> {
    let finite = front.iter().all(|p| p.0.abs() < 1e7 && p.1.abs() < 1e7);
    let length: f64 = front
        .windows(2)
        .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
        .sum();
    match finite && front.len() >= 2 && length <= 1.1 * MAX_FRONT_M {
        true => Ok(()),
        false => Err("its front is no chain of this world".to_string()),
    }
}

/// The front's points in the world, near the entry's anchor `at` and a chain that holds.
pub(crate) fn front_holds(front: &[(f64, f64)], at: (f64, f64)) -> Result<(), String> {
    chain_holds(front)?;
    match front
        .iter()
        .all(|p| (p.0 - at.0).hypot(p.1 - at.1) <= MAX_REACH)
    {
        true => Ok(()),
        false => Err("its front lies far from its anchor".to_string()),
    }
}

/// Whether the front's nodes lie on `ring` in order.
pub(crate) fn on_ring(ring: &[(i32, i32)], nodes: &[(i32, i32)]) -> bool {
    front_path(ring, nodes).is_some()
}

/// What a relief column is, for choosing which to leave out and where a step may fall.
struct Facts {
    sig: Vec<usize>,
    run_len: Vec<usize>,
    run_id: Vec<usize>,
    /// Per column and row: its face cell is an opening.
    open: Vec<Vec<bool>>,
    any_open: Vec<bool>,
    /// The blocks the relief puts right behind glass.
    backing: FnvHashSet<u16>,
}

fn is_air(relief: &Relief, v: u16) -> bool {
    relief.kind(v).is_none_or(|k| k.block.is_none())
}

fn name_of(relief: &Relief, v: u16) -> &str {
    relief.kind(v).map_or("air", |k| k.name.as_str())
}

fn is_full(name: &str) -> bool {
    name != "air" && !NOT_FULL.iter().any(|w| name.contains(w))
}

impl Facts {
    fn of(relief: &Relief) -> Facts {
        let (cols, rows, m) = (relief.columns, relief.rows, relief.margin);
        let mut seen: FnvHashMap<Vec<u16>, usize> = FnvHashMap::default();
        let mut sig = Vec::with_capacity(cols);
        for u in 0..cols {
            let mut key = Vec::with_capacity(rows * relief.layers());
            for y in 0..rows {
                for d in relief.d_min..=relief.d_max {
                    let v = relief.at(u + m, y, d);
                    key.push(if is_air(relief, v) { 0 } else { v });
                }
            }
            let next = seen.len();
            sig.push(*seen.entry(key).or_insert(next));
        }
        let (mut run_len, mut run_id) = (vec![0; cols], vec![0; cols]);
        let (mut u, mut id) = (0, 0);
        while u < cols {
            let mut v = u;
            while v + 1 < cols && sig[v + 1] == sig[u] {
                v += 1;
            }
            for w in u..=v {
                (run_len[w], run_id[w]) = (v - u + 1, id);
            }
            id += 1;
            u = v + 1;
        }
        let open: Vec<Vec<bool>> = (0..cols)
            .map(|u| {
                let face: Vec<u16> = (0..rows).map(|y| relief.at(u + m, y, 0)).collect();
                // Only under something of its own column: the air over the wall is no opening.
                let top = face.iter().rposition(|&v| !is_air(relief, v)).unwrap_or(0);
                face.iter()
                    .enumerate()
                    .map(|(y, &v)| {
                        let name = name_of(relief, v);
                        y < top && (is_air(relief, v) || OPENING.iter().any(|w| name.contains(w)))
                    })
                    .collect()
            })
            .collect();
        let any_open = open.iter().map(|o| o.iter().any(|&b| b)).collect();
        let mut backing = FnvHashSet::default();
        for a in 0..cols + 2 * m {
            for y in 0..rows {
                for l in relief.d_min + 1..=relief.d_max {
                    let (v, w) = (relief.at(a, y, l), relief.at(a, y, l - 1));
                    if name_of(relief, v).contains("glass") && is_full(name_of(relief, w)) {
                        backing.insert(w);
                    }
                }
            }
        }
        Facts {
            sig,
            run_len,
            run_id,
            open,
            any_open,
            backing,
        }
    }
}

/// One straight piece of the front's chain: the world columns it spans and where its wall stands.
struct Seg {
    cols: Vec<i32>,
    /// Per column: its place along the front, its face's depth before any jog.
    s: Vec<f64>,
    base: Vec<i32>,
    /// Per column: the outline's true line and the generator's wall, if it stands there.
    w: Vec<f64>,
    wall: Vec<Option<i32>>,
}

/// Which columns of `r` the segment shows and where each face stands.
fn lay_segment(
    relief: &Relief,
    facts: &Facts,
    seg: &Seg,
    keep: &[usize],
    r: &[usize],
) -> Result<Vec<(usize, i32)>, String> {
    let (big_n, n) = (keep.len(), r.len());
    let tg: Vec<i32> = keep.iter().map(|&j| seg.base[j]).collect();
    let sj: Vec<f64> = keep.iter().map(|&j| seg.s[j]).collect();
    let jg: Vec<i32> = r.iter().map(|&u| relief.jog[u]).collect();
    let along = &relief.along;
    if big_n == 1 {
        return Ok(vec![(r[n / 2], tg[0] + jg[n / 2])]);
    }
    let slope = (tg[big_n - 1] - tg[0]).signum();
    let (sig, rl, rid) = (&facts.sig, &facts.run_len, &facts.run_id);
    let skip_cost = |b: usize, e: usize| -> f64 {
        let m = e - b;
        if m == 0 {
            return 0.0;
        }
        let first = r[b];
        if r[b..e].iter().all(|&u| rid[u] == rid[first]) && m < rl[first] {
            let left = rl[first] - m;
            // Narrowing a pier before a window: every opening the front keeps reads.
            return match (facts.any_open[first], left >= 2) {
                (true, true) => OPENING_COST * m as f64,
                (true, false) => 8.0,
                (false, true) => 0.3 * m as f64,
                (false, false) => 0.8 * m as f64,
            };
        }
        let lost = r[b..e].iter().filter(|&&u| facts.any_open[u]).count() as f64;
        let mut mis = 0.0;
        let (b, e, n) = (b as i64, e as i64, n as i64);
        for i in 0..2 {
            for (p, q) in [(b - 1 - i, e - 1 - i), (b + i, e + i)] {
                if (0..n).contains(&p) && (0..n).contains(&q) {
                    mis += f64::from(u8::from(sig[r[p as usize]] != sig[r[q as usize]]));
                } else {
                    mis += 0.5;
                }
            }
        }
        let gone = OPENING_COST * lost;
        if mis == 0.0 {
            1.0 + 0.6 * (e - b) as f64 + gone
        } else {
            12.0 + (e - b) as f64 + 2.0 * mis + gone
        }
    };
    let step_cost = |ua: usize, ub: usize, dt: i32| -> f64 {
        if dt == 0 {
            return 0.0;
        }
        let (oa, ob) = (&facts.open[ua], &facts.open[ub]);
        let torn = oa.iter().zip(ob).filter(|(a, b)| **a && **b).count() as f64;
        let mut c = torn;
        if dt.abs() >= 2 {
            c += 0.6 + 0.5 * oa.iter().zip(ob).filter(|(a, b)| **a || **b).count() as f64;
        }
        c
    };
    // Per world column, its states in the order they were first reached: (ri, e), cost, back.
    type Layer = (
        Vec<((usize, i32), f64, usize)>,
        FnvHashMap<(usize, i32), usize>,
    );
    let mut layers: Vec<Layer> = Vec::with_capacity(big_n);
    let mut first: Layer = (Vec::new(), FnvHashMap::default());
    for e in [-1, 0, 1] {
        first.1.insert((0, e), first.0.len());
        first.0.push(((0, e), 0.4 * f64::from(e.abs()), usize::MAX));
    }
    layers.push(first);
    for j in 0..big_n - 1 {
        let last = j + 1 == big_n - 1;
        let mut next: Layer = (Vec::new(), FnvHashMap::default());
        for (at, &((ri, e), c0, _)) in layers[j].0.iter().enumerate() {
            let tos: Vec<usize> = if last {
                vec![n - 1]
            } else {
                (ri..=(n - 1).min(ri + 1 + MAX_SKIP)).collect()
            };
            for ri2 in tos {
                if ri2 < ri || (ri2 == ri && n >= big_n) {
                    continue;
                }
                if !last && (along[r[ri2]] - sj[j + 1]).abs() > MAX_SHIFT_M {
                    continue;
                }
                let mut cs = match ri2 == ri {
                    true if rl[r[ri]] >= 2 => 0.5,
                    true => 6.0,
                    false => skip_cost(ri + 1, ri2),
                };
                if last && ri2 as i64 - ri as i64 - 1 > MAX_SKIP as i64 {
                    cs += 50.0;
                }
                let cd = 0.06 * (along[r[ri2]] - sj[j + 1]).powi(2);
                for e2 in [-1, 0, 1] {
                    let mut dt = (tg[j + 1] + e2) - (tg[j] + e);
                    if dt.abs() > 2 || (dt * slope < 0 && e2 != e) || (slope == 0 && e2 != e) {
                        continue;
                    }
                    dt += jg[ri2] - jg[ri];
                    let c1 =
                        c0 + cs + cd + 0.4 * f64::from(e2.abs()) + step_cost(r[ri], r[ri2], dt);
                    match next.1.get(&(ri2, e2)) {
                        Some(&k) if c1 < next.0[k].1 => next.0[k] = ((ri2, e2), c1, at),
                        Some(_) => {}
                        None => {
                            next.1.insert((ri2, e2), next.0.len());
                            next.0.push(((ri2, e2), c1, at));
                        }
                    }
                }
            }
        }
        layers.push(next);
    }
    let end = layers[big_n - 1]
        .0
        .iter()
        .enumerate()
        .filter(|(_, s)| s.0 .0 == n - 1)
        .min_by(|a, b| a.1 .1.total_cmp(&b.1 .1).then(a.1 .0 .1.cmp(&b.1 .0 .1)))
        .map(|(k, _)| k)
        .ok_or_else(|| format!("no way to lay {n} columns on {big_n} cells"))?;
    let mut path = Vec::with_capacity(big_n);
    let mut k = end;
    for j in (0..big_n).rev() {
        let ((ri, e), _, back) = layers[j].0[k];
        path.push((r[ri], tg[j] + e + jg[ri]));
        k = back;
    }
    path.reverse();
    Ok(path)
}

impl Plan {
    /// The relief's shell alone, for a piece of a job that holds none of its front.
    pub fn shell(relief: Arc<Relief>) -> Plan {
        Plan {
            relief,
            frame: Frame {
                along_x: true,
                dir: 1,
                out: 1,
                q: 0,
            },
            shown: Vec::new(),
            margins: Vec::new(),
            parts: Vec::new(),
            plain: FnvHashSet::default(),
            sides: FnvHashSet::default(),
            tally: Tally::default(),
            line: String::new(),
        }
    }

    pub fn with_line(mut self, line: String) -> Plan {
        self.line = line;
        self
    }

    #[cfg(test)]
    pub fn with_shown(mut self, shown: Vec<Shown>) -> Plan {
        self.shown = shown;
        self
    }

    /// Plans `relief` on `front` (world points left to right, `nodes` their blocks) of `ring`.
    pub fn new(
        relief: Arc<Relief>,
        front: &[(f64, f64)],
        nodes: &[(i32, i32)],
        ring: &[(i32, i32)],
    ) -> Result<Plan, String> {
        let not_found = || "its front is not on the building's outline".to_string();
        chain_holds(front)?;
        let (l, rr) = (front[0], front[front.len() - 1]);
        let (ex, ez) = (rr.0 - l.0, rr.1 - l.1);
        let length = ex.hypot(ez);
        if length < 1.0 || nodes.len() != front.len() {
            return Err(not_found());
        }
        if (length - relief.front_m).abs() > 0.1 * relief.front_m {
            return Err(format!(
                "its front is {length:.1} m long here and {:.1} m in the relief",
                relief.front_m
            ));
        }
        let e = (ex / length, ez / length);
        let path = front_path(ring, nodes).ok_or_else(not_found)?;
        // Outward: away from the ring's middle.
        let k = (ring.len() - 1) as f64;
        let mid = ring[..ring.len() - 1].iter().fold((0.0, 0.0), |m, p| {
            (m.0 + f64::from(p.0) / k, m.1 + f64::from(p.1) / k)
        });
        let mut n = (-e.1, e.0);
        let centre = ((l.0 + rr.0) / 2.0, (l.1 + rr.1) / 2.0);
        if n.0 * (mid.0 - centre.0) + n.1 * (mid.1 - centre.1) > 0.0 {
            n = (-n.0, -n.1);
        }
        // The ends' order says the street's side: a front read the other way is no front.
        if -e.1 * n.0 + e.0 * n.1 <= 0.0 {
            return Err("its front's ends are not in order".to_string());
        }
        let along_x = e.0.abs() >= e.1.abs();
        let (dir, out) = if along_x {
            (sign(e.0), sign(n.1))
        } else {
            (sign(e.1), sign(n.0))
        };
        let a_dir = if along_x { (dir, 0) } else { (0, dir) };
        let q = match a_dir {
            (1, 0) => 0,
            (0, 1) => 1,
            (-1, 0) => 2,
            _ => 3,
        };
        let frame = Frame {
            along_x,
            dir,
            out,
            q,
        };
        // The generator's raster of a piece of the front, outermost per column.
        let wall_of = |a: (i32, i32), b: (i32, i32)| -> FnvHashMap<i32, i32> {
            let mut out: FnvHashMap<i32, i32> = FnvHashMap::default();
            for (x, _, z) in bresenham_line(a.0, 0, a.1, b.0, 0, b.1) {
                let (c, w) = if frame.along_x { (x, z) } else { (z, x) };
                let t = frame.out * w;
                out.entry(c).and_modify(|v| *v = (*v).max(t)).or_insert(t);
            }
            out
        };
        // Near the grid the face stands where the drawing's does, beyond it on the generator's raster.
        let snap = off_grid(l, rr) > SNAP_DEG;
        let mut segs = Vec::new();
        for i in 0..front.len() - 1 {
            let Some(piece) = piece(front, i, frame.along_x, frame.dir) else {
                continue;
            };
            let Piece { cols, s, w } = piece;
            if cols.is_empty() {
                continue;
            }
            let line: Vec<i32> = w.iter().map(|w| frame.out * w.floor() as i32).collect();
            // The face stands on the generator's wall, as far off it as the outline's line is.
            let wall = wall_of(nodes[i], nodes[i + 1]);
            let mut offs: Vec<i32> = cols
                .iter()
                .zip(&line)
                .filter_map(|(c, t)| wall.get(c).map(|w| t - w))
                .collect();
            offs.sort_unstable();
            let base = cols
                .iter()
                .zip(&line)
                .map(|(c, &t)| match (wall.get(c), offs.get(offs.len() / 2)) {
                    (Some(w), Some(off)) if snap => w + off,
                    _ => t,
                })
                .collect();
            let wall = cols.iter().map(|c| wall.get(c).copied()).collect();
            segs.push(Seg {
                cols,
                s,
                base,
                w,
                wall,
            });
        }
        let facts = Facts::of(&relief);
        let along = &relief.along;
        let with_cols: Vec<&Seg> = segs.iter().filter(|s| !s.cols.is_empty()).collect();
        let mut laid: Vec<Shown> = Vec::new();
        let mut lines: FnvHashMap<i32, (f64, Option<i32>, usize)> = FnvHashMap::default();
        let mut tally = Tally {
            columns: relief.columns,
            ..Tally::default()
        };
        let pieces = with_cols.iter().map(|s| (&s.cols[..], &s.s[..]));
        let count = count_columns(pieces, relief.span);
        if count > relief.columns {
            return Err(format!(
                "its {} columns are fewer than its wall's {count}",
                relief.columns
            ));
        }
        // As wide as the wall: every segment's columns one to one, nothing left out.
        let exact = count == relief.columns;
        // A shared wall column goes to the street-most face, each relief column to its nearest.
        let mut owner: FnvHashMap<i32, (usize, i32)> = FnvHashMap::default();
        for (si, seg) in with_cols.iter().enumerate() {
            for j in (0..seg.cols.len()).filter(|&j| in_span(relief.span, seg.s[j])) {
                match owner.get(&seg.cols[j]) {
                    Some(&(_, t)) if t >= seg.base[j] => {}
                    _ => {
                        owner.insert(seg.cols[j], (si, seg.base[j]));
                    }
                }
            }
        }
        let keeps: Vec<Vec<usize>> = with_cols
            .iter()
            .enumerate()
            .map(|(si, seg)| {
                (0..seg.cols.len())
                    .filter(|&j| owner.get(&seg.cols[j]).map(|o| o.0) == Some(si))
                    .collect()
            })
            .collect();
        let mut placed: Vec<(f64, usize, usize)> = keeps
            .iter()
            .enumerate()
            .flat_map(|(si, keep)| keep.iter().map(move |&j| (si, j)))
            .map(|(si, j)| (with_cols[si].s[j], si, j))
            .collect();
        placed.sort_by(|a, b| a.0.total_cmp(&b.0));
        // One to one, relief columns go out in order of place along the front.
        let rank: FnvHashMap<(usize, usize), usize> = placed
            .iter()
            .enumerate()
            .map(|(u, &(_, si, j))| ((si, j), u))
            .collect();
        let nearest = |u: usize| {
            placed
                .iter()
                .min_by(|a, b| (a.0 - along[u]).abs().total_cmp(&(b.0 - along[u]).abs()))
                .map(|p| p.1)
        };
        let shares: Vec<Option<usize>> = (0..relief.columns).map(nearest).collect();
        for (si, seg) in with_cols.iter().enumerate() {
            let keep = &keeps[si];
            if keep.is_empty() {
                continue;
            }
            let r: Vec<usize> = if exact {
                keep.iter().map(|&j| rank[&(si, j)]).collect()
            } else {
                let r: Vec<usize> = (0..relief.columns)
                    .filter(|&u| shares[u] == Some(si))
                    .collect();
                match r.is_empty() {
                    // Too short for a column of its own: the nearest one, shown twice.
                    true => {
                        let m = (seg.s[keep[0]] + seg.s[keep[keep.len() - 1]]) / 2.0;
                        (0..relief.columns)
                            .min_by(|&a, &b| (along[a] - m).abs().total_cmp(&(along[b] - m).abs()))
                            .into_iter()
                            .collect()
                    }
                    false => r,
                }
            };
            let path = lay_segment(&relief, &facts, seg, keep, &r)?;
            let shown: FnvHashSet<usize> = path.iter().map(|p| p.0).collect();
            tally.left_out_open += r
                .iter()
                .filter(|u| !shown.contains(u) && facts.any_open[**u])
                .count();
            for (&j, (u, t)) in keep.iter().zip(path) {
                lines.insert(seg.cols[j], (seg.w[j], seg.wall[j], si));
                laid.push(Shown {
                    c: seg.cols[j],
                    u,
                    t,
                });
            }
        }
        let mut shown = laid;
        shown.sort_by_key(|s| s.c * frame.dir);
        let opening = |a: Shown, b: Shown| {
            (a.c - b.c).abs() == 1
                && facts.open[a.u]
                    .iter()
                    .zip(&facts.open[b.u])
                    .any(|(x, y)| *x && *y)
        };
        // Rows where the prouder face's backing shows at its side, seen past the other's front.
        let shows = |a: Shown, b: Shown| {
            let (p, q) = if a.t > b.t { (a, b) } else { (b, a) };
            let k = p.t - q.t;
            if k == 0 || (a.c - b.c).abs() != 1 {
                return 0;
            }
            let (ap, aq) = (p.u + relief.margin, q.u + relief.margin);
            let side = |y: usize| {
                for d in 1..=-relief.d_min {
                    let vq = if k - d > relief.d_max {
                        0
                    } else {
                        relief.at(aq, y, k - d)
                    };
                    let nq = name_of(&relief, vq);
                    if is_full(nq) || nq.contains("glass") {
                        return false;
                    }
                    let vp = relief.at(ap, y, -d);
                    if facts.backing.contains(&vp) {
                        return true;
                    }
                    if is_full(name_of(&relief, vp)) {
                        return false;
                    }
                }
                false
            };
            (0..relief.rows).filter(|&y| side(y)).count()
        };
        // A two-deep join of pieces across an opening: one face moves one, once, never ahead.
        let unmoved = shown.clone();
        for i in 0..shown.len().saturating_sub(1) {
            let (a, b) = (unmoved[i], unmoved[i + 1]);
            let piece = |s: Shown| lines.get(&s.c).map(|l| l.2);
            if (a.t - b.t).abs() != 2
                || piece(a) == piece(b)
                || b.t - a.t == relief.plane[b.u] - relief.plane[a.u]
                || relief.jog[a.u] != relief.jog[b.u]
                || !opening(a, b)
                || shown[i].t != a.t
                || shown[i + 1].t != b.t
            {
                continue;
            }
            let p = i + usize::from(a.t < b.t);
            // On or behind the generator's wall, then nearer the outline's line.
            let rank = |(k, d): (usize, i32)| {
                let (w, wall, _) = lines.get(&shown[k].c).copied().unwrap_or((0.0, None, 0));
                let t = shown[k].t + d - relief.jog[shown[k].u];
                (
                    wall.is_some_and(|g| t > g),
                    (f64::from(frame.out * t) + 0.5 - w).abs(),
                )
            };
            let ways = [(p, -1), (2 * i + 1 - p, 1)];
            let (k, d) = match rank(ways[0]) <= rank(ways[1]) {
                true => ways[0],
                false => ways[1],
            };
            let mut s = shown[k];
            s.t += d;
            let other = if k == i { i.wrapping_sub(1) } else { k + 1 };
            let splits = shown
                .get(other)
                .is_some_and(|&o| (o.t - s.t).abs() >= 2 && opening(o, s));
            // Only where fewer rows then show a backing at the moved face's two sides.
            let around = |s: Shown| -> usize {
                [k.wrapping_sub(1), k + 1]
                    .iter()
                    .filter_map(|&n| shown.get(n))
                    .map(|&n| shows(s, n))
                    .sum()
            };
            if !rank((k, d)).0 && !splits && around(s) < around(shown[k]) {
                shown[k] = s;
            }
        }
        if shown.is_empty() {
            return Err("no column of it lies on its wall".to_string());
        }
        let used: FnvHashSet<usize> = shown.iter().map(|s| s.u).collect();
        tally.shown = used.len();
        // Said only when it holds: every relief column once, on as many world columns.
        tally.exact = exact && used.len() == relief.columns && shown.len() == relief.columns;
        for w in shown.windows(2) {
            let dt = (w[1].t - w[0].t).abs();
            if dt > 0 {
                tally.steps += 1;
                tally.steps_of_two += usize::from(dt >= 2);
                let (oa, ob) = (&facts.open[w[0].u], &facts.open[w[1].u]);
                tally.torn_rows += oa.iter().zip(ob).filter(|(a, b)| **a && **b).count();
            }
        }
        let m = relief.margin;
        let mut margins = Vec::new();
        let (first, last) = (shown[0], shown[shown.len() - 1]);
        for k in 1..=m {
            if first.u == 0 {
                margins.push((first.c - frame.dir * k as i32, first.t, m - k));
            }
            if last.u == relief.columns - 1 {
                margins.push((
                    last.c + frame.dir * k as i32,
                    last.t,
                    m + relief.columns - 1 + k,
                ));
            }
        }
        let mut by_u: Vec<Shown> = Vec::new();
        for s in &shown {
            if !by_u.iter().any(|o| o.u == s.u) {
                by_u.push(*s);
            }
        }
        let parts = relief
            .parts
            .iter()
            .map(|p| {
                let middle = p.u0 + (p.size[0] / 2) as i32;
                let near = by_u
                    .iter()
                    .min_by_key(|s| (s.u as i32 - middle).abs())
                    .copied()
                    .unwrap_or(shown[0]);
                (near.c, near.t)
            })
            .collect();
        let (c0, c1) = (
            first.c.min(last.c) - m as i32,
            first.c.max(last.c) + m as i32,
        );
        let mut plain = FnvHashSet::default();
        let mut front_cells = FnvHashSet::default();
        for k in 0..path.len() - 1 {
            let (a, b) = (ring[path[k]], ring[path[k + 1]]);
            for (x, _, z) in bresenham_line(a.0, 0, a.1, b.0, 0, b.1) {
                let c = if frame.along_x { x } else { z };
                front_cells.insert((x, z));
                if (c0..=c1).contains(&c) {
                    plain.insert((x, z));
                }
            }
        }
        // Off the grid the side walls stay whole where the relief would clear them at a corner.
        let mut sides = FnvHashSet::default();
        if snap {
            for w in ring.windows(2) {
                for (x, _, z) in bresenham_line(w[0].0, 0, w[0].1, w[1].0, 0, w[1].1) {
                    if !front_cells.contains(&(x, z)) {
                        sides.insert((x, z));
                    }
                }
            }
        }
        Ok(Plan {
            relief,
            frame,
            shown,
            margins,
            parts,
            plain,
            sides,
            tally,
            line: String::new(),
        })
    }

    /// The row the generator's walls end at.
    pub fn eave(&self) -> i32 {
        self.relief.eave
    }

    /// The front's own wall cells, built plain by the generator.
    pub fn plain(&self) -> &FnvHashSet<(i32, i32)> {
        &self.plain
    }

    /// Whether the ground under the front is even, a tenth of it at either end left out.
    pub fn ground_holds(&self, ground: &dyn Fn(i32, i32) -> i32) -> Result<(), String> {
        let mut levels: Vec<i32> = self.face_cells().map(|(x, z)| ground(x, z)).collect();
        levels.sort_unstable();
        let tenth = levels.len() / 10;
        match levels.len() {
            0 => Ok(()),
            n if levels[n - 1 - tenth] - levels[tenth] > MAX_GROUND_SPREAD => {
                Err("the ground under its front is too uneven".to_string())
            }
            _ => Ok(()),
        }
    }

    /// The columns the relief lays, as `lay` writes them.
    pub fn columns(&self) -> Vec<(i32, i32)> {
        let (r, f) = (&*self.relief, self.frame);
        let shown = self.shown.iter().map(|s| (s.c, s.t, r.d_min));
        let margins = self.margins.iter().map(|&(c, t, _)| (c, t, 1));
        let laid = shown.chain(margins);
        let strip = laid
            .flat_map(|(c, t, from)| (from.max(r.d_min)..=r.d_max).map(move |d| f.cell(c, t + d)));
        // A raised part stands out to its own front, past the strip.
        let raised = self.raised(0).into_iter().map(|((x, _, z), _)| (x, z));
        strip.chain(raised).collect()
    }

    /// Every cell `lay` may write, by row over its base and whether as air.
    pub fn written(&self) -> Vec<((i32, i32), i32, bool)> {
        let (r, f) = (&*self.relief, self.frame);
        let mut out = Vec::new();
        let mut strip = |c: i32, t: i32, a: usize, from: i32| {
            for d in from.max(r.d_min)..=r.d_max {
                for y in 0..r.rows {
                    let v = r.at(a, y, d);
                    if v != 0 {
                        out.push((f.cell(c, t + d), y as i32, is_air(r, v)));
                    }
                }
            }
        };
        for s in &self.shown {
            strip(s.c, s.t, s.u + r.margin, r.d_min);
        }
        for &(c, t, a) in &self.margins {
            strip(c, t, a, 1);
        }
        // The steps `closings` takes: behind the prouder face to the relief's depth, and courses round it.
        for w in self.shown.windows(2) {
            let (a, b) = (w[0], w[1]);
            let k = (b.t - a.t).abs();
            let drawn = b.t - a.t == r.plane[b.u] - r.plane[a.u];
            if k == 0 || (b.c - a.c).abs() != 1 || k > MAX_STEP || drawn {
                continue;
            }
            let (p, q) = if a.t > b.t { (a, b) } else { (b, a) };
            let (ap, aq) = (p.u + r.margin, q.u + r.margin);
            let top = (0..r.rows).rev().find(|&y| !is_air(r, r.at(ap, y, 0)));
            for d in 1..=-r.d_min {
                for y in 0..top.map_or(0, |y| y + 1) {
                    out.push((f.cell(p.c, p.t - d), y as i32, false));
                }
            }
            for d in 0..=r.d_max {
                for y in 0..r.rows {
                    if !is_air(r, r.at(ap, y, d)) && !is_air(r, r.at(aq, y, d)) {
                        let cells = (q.t + d + 1..=p.t + d).map(|t| f.cell(q.c, t));
                        out.extend(cells.map(|cell| (cell, y as i32, false)));
                    }
                }
            }
        }
        let parts = self.raised(0).into_iter();
        out.extend(parts.map(|((x, y, z), b)| ((x, z), y, b.is_none())));
        out
    }

    /// The face cell of every shown column, where the ground under the front is read.
    pub fn face_cells(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.shown.iter().map(|s| self.frame.cell(s.c, s.t))
    }

    #[cfg(test)]
    pub fn shown(&self) -> &[Shown] {
        &self.shown
    }

    #[cfg(test)]
    pub fn turns(&self) -> u8 {
        self.frame.q
    }
}

fn sign(v: f64) -> i32 {
    if v < 0.0 {
        -1
    } else {
        1
    }
}

/// The cells a relief lays, in the order laid; `None` is air it clears.
type Laying = Vec<((i32, i32, i32), Option<BlockWithProperties>)>;

/// A relief's block turned onto its wall, `extra` quarter turns more.
fn turned(relief: &Relief, v: u16, q: u8, extra: u8) -> Option<BlockWithProperties> {
    let block = relief.kind(v)?.block.as_ref()?;
    let k = (q + extra) % 4;
    let props = block.properties.as_deref();
    let props = props.map(|p| crate::structures::schematic::rotate_drawing_props(p, k));
    Some(BlockWithProperties::new(block.block, props))
}

impl Plan {
    /// Lays the relief on the generator's building, `rim` rebuilt plain, row 0 at layer `base`.
    pub fn lay(
        &self,
        editor: &mut WorldEditor,
        base: i32,
        rim: &[(i32, i32)],
        others: &dyn Fn(i32, i32) -> bool,
    ) {
        let relief = &*self.relief;
        let f = self.frame;
        // Every cell is worked out before any is written, so a fault leaves the world as it was.
        let plain = self.rebuild_plain(editor, base, rim);
        let mut laid: Laying = Vec::new();
        let put = |laid: &mut Laying, c: i32, t: i32, a: usize, from: i32| {
            for d in from.max(relief.d_min)..=relief.d_max {
                let (x, z) = f.cell(c, t + d);
                for y in 0..relief.rows {
                    let v = relief.at(a, y, d);
                    if v != 0 {
                        laid.push(((x, base + y as i32, z), turned(relief, v, f.q, 0)));
                    }
                }
            }
        };
        for s in &self.shown {
            put(&mut laid, s.c, s.t, s.u + relief.margin, relief.d_min);
        }
        // A margin owns only what stands before the plane: its wall is the generator's.
        for &(c, t, a) in &self.margins {
            put(&mut laid, c, t, a, 1);
        }
        let mine = |laid: &mut Laying| {
            laid.retain(|((x, _, z), b)| {
                !others(*x, *z) && (b.is_some() || !self.sides.contains(&(*x, *z)))
            })
        };
        mine(&mut laid);
        let mut fills = self.closings(editor, base, &laid);
        mine(&mut fills);
        let mut parts = self.raised(base);
        mine(&mut parts);
        let mut all = laid;
        all.extend(fills);
        all.extend(parts);
        let joins = joined(&all);
        for cells in [&plain, &all, &joins] {
            write(editor, cells);
        }
    }

    /// The shell's wall ring under the eave in the relief's wall block, its windows kept.
    fn rebuild_plain(&self, editor: &WorldEditor, base: i32, rim: &[(i32, i32)]) -> Laying {
        let relief = &*self.relief;
        let top = relief.eave + if relief.flat { 2 } else { 0 };
        let mut out = Vec::new();
        for &(x, z) in rim {
            for row in 0..top {
                let y = base + row;
                let Some(block) = editor.get_block_absolute(x, y, z) else {
                    continue;
                };
                let name = block.name();
                let wall_like = block != AIR
                    && name != "light"
                    && !NOT_WALL.iter().any(|w| name.contains(w))
                    && editor.block_properties_absolute(x, y, z).is_none();
                if !wall_like {
                    continue;
                }
                let paint = match &relief.band {
                    Some((band, every)) if row % every == every - 1 => band,
                    _ => &relief.wall,
                };
                if paint.block != block {
                    out.push(((x, y, z), Some(paint.clone())));
                }
            }
        }
        out
    }

    /// Closes every step behind the prouder face and carries courses before the plane round it.
    fn closings(&self, editor: &WorldEditor, base: i32, front: &Laying) -> Laying {
        let relief = &*self.relief;
        let f = self.frame;
        let m = relief.margin;
        let under: FnvHashMap<(i32, i32, i32), bool> =
            front.iter().map(|(p, b)| (*p, b.is_none())).collect();
        // Where this pass last set each cell, so a look-up is one step however long it grows.
        let mut set: FnvHashMap<(i32, i32, i32), usize> = FnvHashMap::default();
        let air_at = |laid: &Laying, set: &FnvHashMap<(i32, i32, i32), usize>, x, y, z| {
            // This pass, then the front not yet written, then the world.
            match set.get(&(x, y, z)).map(|&i| &laid[i]) {
                Some((_, b)) => b.is_none(),
                None => match under.get(&(x, y, z)) {
                    Some(&air) => air,
                    None => editor.get_block_absolute(x, y, z).is_none_or(|b| b == AIR),
                },
            }
        };
        let mut out: Laying = Vec::new();
        let put = |out: &mut Laying, set: &mut FnvHashMap<(i32, i32, i32), usize>, cell, b| {
            set.insert(cell, out.len());
            out.push((cell, b));
        };
        for w in self.shown.windows(2) {
            let (a, b) = (w[0], w[1]);
            let k = (b.t - a.t).abs();
            let drawn = b.t - a.t == relief.plane[b.u] - relief.plane[a.u];
            if k == 0 || (b.c - a.c).abs() != 1 || k > MAX_STEP || drawn {
                continue;
            }
            let (p, q) = if a.t > b.t { (a, b) } else { (b, a) };
            let (ap, aq) = (p.u + m, q.u + m);
            let side = if (q.c - p.c) * f.dir > 0 { 3 } else { 1 };
            let face = |y: usize| relief.at(ap, y, 0);
            let names =
                |y: usize| (relief.d_min..=0).map(move |l| name_of(relief, relief.at(ap, y, l)));
            // A door on any layer, or rows up from the ground with no glass or full block on any.
            let mut clear = true;
            let walk_through: Vec<bool> = (0..relief.rows)
                .map(|y| {
                    clear &= names(y).all(|n| {
                        !is_full(n) && !["glass", "pane", "bars"].iter().any(|w| n.contains(w))
                    });
                    clear || names(y).any(|n| n.contains("door") && !n.contains("trapdoor"))
                })
                .collect();
            let top = (0..relief.rows)
                .rev()
                .find(|&y| !is_air(relief, face(y)))
                .map_or(0, |y| y + 1);
            let glass = |v: u16| name_of(relief, v).contains("glass");
            // How many layers from q's face back one can see past: a recess, a sill, a window.
            let seen = |y: usize| {
                (0..=-relief.d_min)
                    .take_while(|&j| !is_full(name_of(relief, relief.at(aq, y, -j))))
                    .count() as i32
            };
            // Beside the street and q's recess, not in p's own drawn recess, never past the depth.
            let own = |y: usize| {
                (0..=-relief.d_min)
                    .map(|j| relief.at(ap, y, -j))
                    .take_while(|&v| v != 0 && !is_full(name_of(relief, v)) && !glass(v))
                    .count() as i32
            };
            let deepest = (0..top).map(|y| k + seen(y) - 1).max().unwrap_or(k).max(k);
            for d in 1..=deepest.min(-relief.d_min) {
                let (x, z) = f.cell(p.c, p.t - d);
                // Over the eave a cell closes the parapet's end; deeper it stood as a strip.
                let top = if d > 1 {
                    top.min(relief.eave as usize)
                } else {
                    top
                };
                for (y, &walk) in walk_through.iter().enumerate().take(top) {
                    let (v, vq) = (face(y), relief.at(aq, y, 0));
                    let wy = base + y as i32;
                    let open = d < k || d - k < seen(y);
                    if (d > k && !open) || d < own(y) {
                        continue;
                    }
                    if is_full(name_of(relief, v)) {
                        put(&mut out, &mut set, (x, wy, z), turned(relief, v, f.q, 0));
                    } else if walk {
                        // Behind a door or an arch the way stays open.
                    } else if open || d >= 2 {
                        // In glass where a window runs on, else the wall's block: no inside shows.
                        let set_back = (relief.d_min..0)
                            .rev()
                            .map(|l| (-l, relief.at(ap, y, l)))
                            .find(|&(_, l)| !is_air(relief, l));
                        // Deeper than p's first set-back block any pane, q's too, shows the inside.
                        let behind = set_back.is_some_and(|(g, _)| d > g);
                        let pane = [Some(v), Some(vq), set_back.map(|s| s.1)]
                            .into_iter()
                            .flatten()
                            .find(|&g| glass(g) && !behind);
                        if air_at(&out, &set, x, wy, z) {
                            let block = match pane {
                                Some(g) => turned(relief, g, f.q, 0),
                                None => Some(relief.wall.clone()),
                            };
                            put(&mut out, &mut set, (x, wy, z), block);
                        }
                    }
                }
            }
            for d in 0..=relief.d_max {
                for y in 0..relief.rows {
                    let (vp, vq) = (relief.at(ap, y, d), relief.at(aq, y, d));
                    if is_air(relief, vp)
                        || is_air(relief, vq)
                        || run_along(relief, ap, y, d) < WRAP_MIN
                    {
                        continue;
                    }
                    let name = name_of(relief, vp);
                    if d == 0 && (is_full(name) || name.contains("glass") || name.contains("door"))
                    {
                        continue;
                    }
                    let extra = if name.contains("stairs") || name.contains("trapdoor") {
                        side
                    } else {
                        0
                    };
                    for t in q.t + d + 1..=p.t + d {
                        let (x, z) = f.cell(q.c, t);
                        let wy = base + y as i32;
                        if air_at(&out, &set, x, wy, z) {
                            put(
                                &mut out,
                                &mut set,
                                (x, wy, z),
                                turned(relief, vp, f.q, extra),
                            );
                        }
                    }
                }
            }
        }
        out
    }

    /// The raised parts whole on the block grid, at the column under their middle.
    fn raised(&self, base: i32) -> Laying {
        let relief = &*self.relief;
        let f = self.frame;
        let mut out = Vec::new();
        for (p, &(c, t)) in relief.parts.iter().zip(&self.parts) {
            let [nu, ny, nd] = p.size;
            let middle = p.u0 + (nu / 2) as i32;
            for iu in 0..nu {
                let wc = c + f.dir * (p.u0 + iu as i32 - middle);
                for l in 0..nd {
                    let (x, z) = f.cell(wc, t + p.d_front - (nd - 1 - l) as i32);
                    for y in 0..ny {
                        let v = p.at(iu, y, l);
                        if v != 0 {
                            out.push(((x, base + p.y0 + y as i32, z), turned(relief, v, f.q, 0)));
                        }
                    }
                }
            }
        }
        out
    }
}

/// How many solid cells of the relief run along the wall through strip column `a`.
fn run_along(relief: &Relief, a: usize, y: usize, d: i32) -> usize {
    let solid = |a: usize| !is_air(relief, relief.at(a, y, d));
    if !solid(a) {
        return 0;
    }
    let left = (0..a).rev().take_while(|&b| solid(b)).count();
    let right = (a + 1..relief.strip()).take_while(|&b| solid(b)).count();
    left + 1 + right
}

fn write(editor: &mut WorldEditor, laid: &Laying) {
    for ((x, y, z), block) in laid {
        match block {
            Some(b) => {
                editor.set_block_with_properties_absolute(b.clone(), *x, *y, *z, None, Some(&[]))
            }
            None => editor.set_block_absolute(AIR, *x, *y, *z, None, Some(&[])),
        }
    }
}

/// Panes, bars, fences and walls joined to the relief's own neighbours, other sides kept.
fn joined(laid: &Laying) -> Laying {
    use crate::element_processing::connected_blocks::{is_connectable, joined, joins};
    let at: FnvHashMap<(i32, i32, i32), &Option<BlockWithProperties>> =
        laid.iter().map(|(p, b)| (*p, b)).collect();
    let mut out = Vec::new();
    for (&(x, y, z), block) in &at {
        let Some(own) = block else { continue };
        if !is_connectable(own.block) {
            continue;
        }
        let kept = |side: &str| match own.properties.as_deref() {
            Some(Value::Compound(c)) => {
                matches!(c.get(side), Some(Value::String(v)) if v != "false" && v != "none")
            }
            _ => false,
        };
        let sides = [
            ("north", 0, -1),
            ("south", 0, 1),
            ("east", 1, 0),
            ("west", -1, 0),
        ]
        .map(|(side, dx, dz)| match at.get(&(x + dx, y, z + dz)) {
            Some(Some(n)) => joins(own.block, n.block) || crate::landmarks::sturdy(n.block),
            Some(None) => false,
            None => kept(side),
        });
        let mut fresh = joined(own.block, sides);
        crate::landmarks::keep_authored(&mut fresh, own);
        if state_of(&fresh) != state_of(own) {
            out.push(((x, y, z), Some(fresh)));
        }
    }
    out.sort_by_key(|(p, _)| *p);
    out
}

/// A block as `minecraft:name[key=value,...]`, its states in order.
fn state_of(b: &BlockWithProperties) -> String {
    let mut s = format!("minecraft:{}", b.block.name());
    if let Some(Value::Compound(c)) = b.properties.as_deref() {
        let mut kv: Vec<String> = c
            .iter()
            .filter_map(|(k, v)| match v {
                Value::String(v) => Some(format!("{k}={v}")),
                _ => None,
            })
            .collect();
        kv.sort();
        if !kv.is_empty() {
            s = format!("{s}[{}]", kv.join(","));
        }
    }
    s
}
