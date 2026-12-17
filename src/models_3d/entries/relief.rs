//! An entry's street front as columns, rows and depth layers, laid on the generator's wall.

mod lay;

pub(crate) use lay::Plan;
pub(super) use lay::{front_holds, off_grid, on_ring, wall_columns, MAX_ANGLE_DEG};

use crate::block_definitions::BlockWithProperties;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;

/// The relief file's own shape.
const FORMAT: u64 = 1;
/// Largest relief file taken, and most it unpacks to.
pub(super) const MAX_RELIEF_BYTES: u64 = 1024 * 1024;
const MAX_UNPACKED: u64 = 8 * 1024 * 1024;
const MAX_COLUMNS: usize = 256;
const MAX_ROWS: usize = 384;
/// Depth layers a relief may hold about its wall's plane.
const DEPTH: std::ops::RangeInclusive<i32> = -8..=12;
const MAX_MARGIN: usize = 4;
/// Most a column's plane may stand off its line, in cells.
const MAX_JOG: i32 = 8;

const MAX_PARTS: usize = 16;
const MAX_PART: [usize; 3] = [64, 256, 64];
/// Farthest a relief's block lies from its wall: layer, jog and a step out, or half a part along.
pub(super) const REACH: i32 = {
    let (out, along) = (*DEPTH.end() + MAX_JOG + 2, MAX_PART[0] as i32 / 2);
    if out > along {
        out
    } else {
        along
    }
};
const _: () = assert!(REACH >= MAX_MARGIN as i32);
/// Most rows over the ground a raised part reaches.
const MAX_PART_TOP: usize = 512;
/// Deepest a raised part reaches behind the wall's plane, so every cell stays in a tile's halo.
const MAX_PART_BEHIND: i32 = 16;
const MAX_STATES: usize = 256;
const MAX_OWNED: usize = 2_000_000;
pub(super) const MAX_FRONT_M: f64 = 1000.0;

#[derive(Deserialize)]
struct RawPart {
    u0: i32,
    y0: i32,
    d_front: i32,
    size: [usize; 3],
    cells: Vec<u32>,
}

#[derive(Deserialize)]
struct Raw {
    relief: u64,
    columns: usize,
    rows: usize,
    layers: [i32; 2],
    margin: usize,
    eave: usize,
    top: usize,
    wall: String,
    band: Option<(String, u32)>,
    flat: bool,
    front_m: f64,
    along_m: Vec<f64>,
    plane: Vec<i32>,
    jog: Vec<i32>,
    palette: Vec<String>,
    cells: Vec<u32>,
    #[serde(default)]
    parts: Vec<RawPart>,
}

/// A block of a relief's palette, as it is placed for a front facing south.
#[derive(Clone)]
pub(crate) struct Kind {
    /// `None` is air the relief owns: it clears the generator's cell.
    pub block: Option<BlockWithProperties>,
    /// The state as the file names it, without `minecraft:`.
    pub name: String,
}

/// A raised part (tower, belfry): a box laid whole on the block grid at its place along the wall.
pub(crate) struct Part {
    /// The relief column under its first column, its lowest row, the layer of its street face.
    pub u0: i32,
    pub y0: i32,
    pub d_front: i32,
    /// Columns, rows and layers; the last layer is the street's.
    pub size: [usize; 3],
    pub cells: Vec<u16>,
}

impl Part {
    pub fn at(&self, u: usize, y: usize, l: usize) -> u16 {
        self.cells[(u * self.size[1] + y) * self.size[2] + l]
    }
}

/// A relief as read: every block passed by a drawing's rules, every size bounded.
pub(crate) struct Relief {
    pub columns: usize,
    pub rows: usize,
    pub d_min: i32,
    pub d_max: i32,
    /// Columns past either end that own only what stands before the plane.
    pub margin: usize,
    /// The row the generator's walls end at.
    pub eave: i32,
    /// The block the shell's own walls are rebuilt in, and its band every n-th row.
    pub wall: BlockWithProperties,
    pub band: Option<(BlockWithProperties, i32)>,
    pub flat: bool,
    /// The length of the front it was made for.
    pub front_m: f64,
    /// Per column: its place along the front, its plane against the first's, against its own line.
    pub along: Vec<f64>,
    /// Metres along the front its columns cover, which its wall's columns are counted over.
    pub span: (f64, f64),
    pub plane: Vec<i32>,
    pub jog: Vec<i32>,
    /// Index 0 is no cell of the relief's; k is `palette[k - 1]`.
    pub palette: Vec<Kind>,
    /// The strip: (column + margin, row, layer) with the layer fastest.
    pub cells: Vec<u16>,
    pub parts: Vec<Part>,
    /// Whether a block of it lies beyond the generator's table.
    pub beyond_table: bool,
}

impl Relief {
    pub fn layers(&self) -> usize {
        (self.d_max - self.d_min + 1) as usize
    }

    /// Strip columns, the margins included.
    pub fn strip(&self) -> usize {
        self.columns + 2 * self.margin
    }

    /// The cell of strip column `a`, row `y`, layer `d` (about the plane).
    pub fn at(&self, a: usize, y: usize, d: i32) -> u16 {
        let l = (d - self.d_min) as usize;
        self.cells[(a * self.rows + y) * self.layers() + l]
    }

    pub fn kind(&self, v: u16) -> Option<&Kind> {
        (v > 0).then(|| &self.palette[usize::from(v) - 1])
    }

    /// Reads a gzipped relief; without `named` one holding a block beyond the table is refused.
    pub fn read(gz: &[u8], named: bool) -> Result<Relief, String> {
        if gz.len() as u64 > MAX_RELIEF_BYTES {
            return Err("its file is too large".to_string());
        }
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(gz)
            .take(MAX_UNPACKED + 1)
            .read_to_end(&mut raw)
            .map_err(|_| "its file is not gzipped".to_string())?;
        if raw.len() as u64 > MAX_UNPACKED {
            return Err("its file unpacks to more than a relief may".to_string());
        }
        let raw: Raw =
            serde_json::from_slice(&raw).map_err(|_| "its file is no relief".to_string())?;
        Relief::check(raw, named)
    }

    fn check(raw: Raw, named: bool) -> Result<Relief, String> {
        let bad = |what: &str| Err(format!("its {what} does not hold"));
        if raw.relief != FORMAT {
            return Err(format!("it is a relief of format {}", raw.relief));
        }
        let [d_min, d_max] = raw.layers;
        let (columns, rows) = (raw.columns, raw.rows);
        if !(1..=MAX_COLUMNS).contains(&columns) || !(1..=MAX_ROWS).contains(&rows) {
            return bad("size");
        }
        if !DEPTH.contains(&d_min) || !DEPTH.contains(&d_max) || d_min > 0 || d_max < 0 {
            return bad("depth");
        }
        if raw.margin > MAX_MARGIN || !(1..=rows).contains(&raw.eave) || raw.top > rows {
            return bad("eave or top");
        }
        let front_m = raw.front_m;
        if !(front_m.is_finite() && (1.0..=MAX_FRONT_M).contains(&front_m)) {
            return bad("front");
        }
        let along = &raw.along_m;
        let in_front = |a: &f64| a.is_finite() && (-1.0..=front_m + 1.0).contains(a);
        if along.len() != columns
            || !along.iter().all(in_front)
            || along.windows(2).any(|w| w[1] < w[0])
        {
            return bad("columns' places");
        }
        let jogs = |v: &Vec<i32>| v.len() == columns && v.iter().all(|j| j.abs() <= MAX_JOG);
        if !jogs(&raw.plane) || !jogs(&raw.jog) {
            return bad("planes");
        }
        if raw.palette.is_empty() || raw.palette.len() > MAX_STATES {
            return bad("palette");
        }
        let mut beyond_table = false;
        let mut palette = Vec::with_capacity(raw.palette.len());
        let mut falling = vec![false];
        let mut bearing = vec![false];
        for state in &raw.palette {
            let taken = crate::structures::schematic::relief_block(state, named)?;
            beyond_table |= taken.as_ref().is_some_and(|t| t.1);
            falling.push(taken.as_ref().is_some_and(|t| t.2));
            bearing.push(taken.as_ref().is_some_and(|t| t.3));
            let name = state.strip_prefix("minecraft:").unwrap_or(state);
            palette.push(Kind {
                block: taken.map(|t| t.0),
                name: name.to_string(),
            });
        }
        let mut solid = |state: &str| -> Result<BlockWithProperties, String> {
            match crate::structures::schematic::relief_block(state, named)? {
                Some((block, beyond, false, true)) => {
                    beyond_table |= beyond;
                    Ok(block)
                }
                _ => Err("its wall is no block a wall is built of".to_string()),
            }
        };
        let wall = solid(&raw.wall)?;
        let band = match &raw.band {
            Some((block, every)) if (2..=64).contains(every) => {
                Some((solid(block)?, *every as i32))
            }
            Some(_) => return bad("band"),
            None => None,
        };
        let layers = (d_max - d_min + 1) as usize;
        let strip = columns + 2 * raw.margin;
        let mut owned = 0usize;
        let cells = runs(&raw.cells, strip * rows * layers, palette.len(), &mut owned)?;
        if raw.parts.len() > MAX_PARTS {
            return bad("raised parts");
        }
        let mut parts = Vec::with_capacity(raw.parts.len());
        for p in raw.parts {
            let sized = p
                .size
                .iter()
                .zip(MAX_PART)
                .all(|(s, m)| (1..=m).contains(s));
            let (m, wide) = (raw.margin as i32, columns as i32);
            let placed = p.u0 >= -m
                && p.u0 + p.size[0] as i32 <= wide + m
                && p.y0 >= 0
                && p.y0 as usize + p.size[1] <= MAX_PART_TOP
                && DEPTH.contains(&p.d_front)
                && p.d_front - p.size[2] as i32 + 1 >= -MAX_PART_BEHIND;
            if !sized || !placed {
                return bad("raised parts");
            }
            let volume: usize = p.size.iter().product();
            // A part's box counts whole against the bound, its empty cells too.
            owned += volume;
            if owned > MAX_OWNED {
                return Err("it holds more cells than a relief may".to_string());
            }
            let mut none = 0;
            let cells = runs(&p.cells, volume, palette.len(), &mut none)?;
            parts.push(Part {
                u0: p.u0,
                y0: p.y0,
                d_front: p.d_front,
                size: p.size,
                cells,
            });
        }
        let relief = Relief {
            columns,
            rows,
            d_min,
            d_max,
            margin: raw.margin,
            eave: raw.eave as i32,
            wall,
            band,
            flat: raw.flat,
            front_m,
            span: (raw.along_m[0] - 0.5, raw.along_m[columns - 1] + 0.5),
            along: raw.along_m,
            plane: raw.plane,
            jog: raw.jog,
            palette,
            cells,
            parts,
            beyond_table,
        };
        if !relief.borne(&falling, &bearing) {
            return Err("a block in it would fall".to_string());
        }
        if relief.beyond_table && !named {
            return Err(crate::landmarks::BEYOND_TABLE.to_string());
        }
        Ok(relief)
    }

    /// Whether every block that falls has one under it that bears it, or the ground.
    fn borne(&self, falling: &[bool], bearing: &[bool]) -> bool {
        let layers = self.layers();
        let strip = (0..self.strip()).all(|a| {
            (0..self.rows).all(|y| {
                (0..layers).all(|l| {
                    let d = self.d_min + l as i32;
                    let v = usize::from(self.at(a, y, d));
                    !falling[v] || y == 0 || bearing[usize::from(self.at(a, y - 1, d))]
                })
            })
        });
        let parts = self.parts.iter().all(|p| {
            (0..p.size[0]).all(|u| {
                (0..p.size[1]).all(|y| {
                    (0..p.size[2]).all(|l| {
                        let v = usize::from(p.at(u, y, l));
                        !falling[v] || (y > 0 && bearing[usize::from(p.at(u, y - 1, l))])
                    })
                })
            })
        });
        strip && parts
    }
}

/// Run-length cells over exactly `volume` cells, each value 0 or a palette entry's.
fn runs(
    pairs: &[u32],
    volume: usize,
    states: usize,
    owned: &mut usize,
) -> Result<Vec<u16>, String> {
    let bad = || Err("its cells do not hold".to_string());
    if !pairs.len().is_multiple_of(2) || pairs.len() / 2 > volume {
        return bad();
    }
    let mut cells = Vec::with_capacity(volume);
    for pair in pairs.as_chunks::<2>().0 {
        let (count, value) = (pair[0] as usize, pair[1] as usize);
        if count == 0 || value > states || cells.len() + count > volume {
            return bad();
        }
        if value > 0 {
            *owned += count;
            if *owned > MAX_OWNED {
                return Err("it holds more cells than a relief may".to_string());
            }
        }
        cells.extend(std::iter::repeat_n(value as u16, count));
    }
    if cells.len() != volume {
        return bad();
    }
    Ok(cells)
}

/// The plans of a run, by the id of the ring the generator builds, and the run's number.
type Plans = (u64, Option<HashMap<u64, Arc<Plan>>>);

#[cfg(not(test))]
fn with_plans<R>(f: impl FnOnce(&mut Plans) -> R) -> R {
    static PLANS: std::sync::Mutex<Plans> = std::sync::Mutex::new((0, None));
    f(&mut PLANS.lock().unwrap_or_else(|e| e.into_inner()))
}

#[cfg(not(test))]
fn current_run() -> u64 {
    crate::net::run_number()
}

// Each test thread its own plans and runs, whatever runs other tests begin.
#[cfg(test)]
thread_local! {
    static TEST_PLANS: std::cell::RefCell<Plans> = const { std::cell::RefCell::new((0, None)) };
    static TEST_RUN: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

#[cfg(test)]
fn with_plans<R>(f: impl FnOnce(&mut Plans) -> R) -> R {
    TEST_PLANS.with(|p| f(&mut p.borrow_mut()))
}

#[cfg(test)]
fn current_run() -> u64 {
    TEST_RUN.with(|r| r.get())
}

#[cfg(test)]
pub(super) fn next_run() {
    TEST_RUN.with(|r| r.set(r.get() + 1));
}

/// The front relief the generator lays on the ring it builds under `way`, if any.
pub(crate) fn plan_for(way: u64) -> Option<Arc<Plan>> {
    with_plans(|plans| match plans.0 == current_run() {
        true => plans.1.as_ref()?.get(&way).cloned(),
        false => None,
    })
}

pub(super) fn keep(way: u64, plan: Plan) {
    with_plans(|plans| {
        let run = current_run();
        if plans.0 != run {
            *plans = (run, None);
        }
        plans
            .1
            .get_or_insert_with(HashMap::new)
            .insert(way, Arc::new(plan));
    })
}

/// Per front relief of this run, the columns it lays and the block round them.
pub(crate) fn held_masks() -> Vec<crate::floodfill_cache::CoordinateBitmap> {
    let plans: Vec<Arc<Plan>> = with_plans(|plans| match plans.0 == current_run() {
        true => plans.1.iter().flat_map(|p| p.values().cloned()).collect(),
        false => Vec::new(),
    });
    let cells = plans.iter().map(|p| p.columns());
    cells
        .filter_map(|c| crate::landmarks::held_round(&c))
        .collect()
}

/// Lets the plans go, at a run's start and end.
pub(crate) fn forget() {
    with_plans(|plans| *plans = (0, None));
}

#[cfg(test)]
pub(super) mod tests;
