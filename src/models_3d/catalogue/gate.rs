//! R7: the checks a voxelised catalogue model must pass to be placed.

use std::collections::{HashMap, HashSet, VecDeque};

const MAX_FLOATING: f32 = 0.02;
const MAX_SPECKS: f32 = 0.01;
const SPECK_BLOCKS: usize = 8;
const MAX_OUTSIDE: f32 = 0.15;
const MAX_UNMAPPED: f32 = 0.2;
/// Least share of an ordinary building's wall cells that must lie near a window.
const MIN_OPENINGS: f32 = 0.5;
/// How far past the mapped outline a column still counts as inside it: eaves and the grid.
const OUTLINE_TOLERANCE: f64 = 2.0;
/// Layers above the lowest that count as standing on the ground.
const GROUND_LAYERS: f32 = 2.0;

/// Blocks per metre across and up. The gate's distances and sizes are set in blocks at scale 1
/// and follow it, so any world judges a model as the bake did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub across: f32,
    pub up: f32,
}

impl Scale {
    #[cfg(test)]
    pub const ONE: Scale = Scale {
        across: 1.0,
        up: 1.0,
    };

    /// `blocks` at scale 1 across, here; at least one.
    pub fn across_blocks(&self, blocks: f32) -> i32 {
        ((blocks * self.across).round() as i32).max(1)
    }

    pub fn up_blocks(&self, blocks: f32) -> i32 {
        ((blocks * self.up).round() as i32).max(1)
    }
}

/// What the voxels of one model measure.
#[derive(Debug, Default)]
pub struct Measures {
    /// Voxels whose material the table does not know.
    pub unmapped: usize,
    /// Whether the model has glass and whether any of it became a block.
    pub glass_in_model: bool,
    pub glass_blocks: usize,
    /// Cells with open air beside them below each column's top, and those near a pane.
    pub wall_cells: usize,
    pub lit_wall_cells: usize,
    /// An ordinary building, which reads as blind without its windows.
    pub needs_openings: bool,
}

impl Measures {
    pub fn opening_share(&self) -> f32 {
        self.lit_wall_cells as f32 / self.wall_cells.max(1) as f32
    }
}

/// Why a model is not placed, if it is not.
pub fn check(
    voxels: &[[i32; 3]],
    outline: &[Vec<[f64; 2]>],
    m: &Measures,
    scale: Scale,
) -> Result<(), String> {
    let n = voxels.len().max(1) as f32;
    let (floating, specks) = loose_parts(voxels, scale);
    if floating as f32 / n > MAX_FLOATING {
        return Err(format!("{floating} of {} blocks float", voxels.len()));
    }
    if specks as f32 / n > MAX_SPECKS {
        return Err(format!("{specks} of {} blocks are specks", voxels.len()));
    }
    if let Some(share) = outside_share(voxels, outline, scale) {
        if share > MAX_OUTSIDE {
            return Err(format!("{:.0}% stands outside the outline", share * 100.0));
        }
    }
    if m.unmapped as f32 / n > MAX_UNMAPPED {
        return Err(format!("{} blocks of unknown material", m.unmapped));
    }
    if m.glass_in_model && m.glass_blocks == 0 {
        return Err("its glass is lost".into());
    }
    if m.needs_openings && m.opening_share() < MIN_OPENINGS {
        return Err(format!(
            "its walls are blind ({:.0}% near a window)",
            m.opening_share() * 100.0
        ));
    }
    Ok(())
}

/// Blocks in parts that do not reach the ground, and in parts too small to read.
fn loose_parts(voxels: &[[i32; 3]], scale: Scale) -> (usize, usize) {
    let Some(low) = voxels.iter().map(|p| p[1]).min() else {
        return (0, 0);
    };
    let ground_layers = scale.up_blocks(GROUND_LAYERS);
    // A speck is judged by its size in the model, not in blocks of this world.
    let speck = SPECK_BLOCKS as f32 * scale.across * scale.across * scale.up;
    let set: HashSet<[i32; 3]> = voxels.iter().copied().collect();
    let mut seen: HashSet<[i32; 3]> = HashSet::with_capacity(set.len());
    let (mut floating, mut specks) = (0, 0);
    for &start in voxels {
        if !seen.insert(start) {
            continue;
        }
        let (mut size, mut grounded) = (0usize, false);
        let mut queue = VecDeque::from([start]);
        while let Some(p) = queue.pop_front() {
            size += 1;
            grounded |= p[1] < low + ground_layers;
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let q = [p[0] + dx, p[1] + dy, p[2] + dz];
                        if set.contains(&q) && seen.insert(q) {
                            queue.push_back(q);
                        }
                    }
                }
            }
        }
        if !grounded {
            floating += size;
        }
        if (size as f32) < speck {
            specks += size;
        }
    }
    (floating, specks)
}

/// Share of the model's columns farther than the tolerance outside every outline ring.
fn outside_share(voxels: &[[i32; 3]], outline: &[Vec<[f64; 2]>], scale: Scale) -> Option<f32> {
    let rings: Vec<&Vec<[f64; 2]>> = outline.iter().filter(|r| r.len() >= 3).collect();
    if rings.is_empty() {
        return None;
    }
    let tolerance = (OUTLINE_TOLERANCE * f64::from(scale.across)).max(1.0);
    let columns: HashMap<(i32, i32), ()> = voxels.iter().map(|p| ((p[0], p[2]), ())).collect();
    let outside = columns
        .keys()
        .filter(|&&(x, z)| {
            let p = [x as f64 + 0.5, z as f64 + 0.5];
            !rings
                .iter()
                .any(|r| contains(r, p) || edge_distance(r, p) <= tolerance)
        })
        .count();
    Some(outside as f32 / columns.len().max(1) as f32)
}

pub(super) fn contains(ring: &[[f64; 2]], p: [f64; 2]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (a, b) = (ring[i], ring[j]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub(super) fn edge_distance(ring: &[[f64; 2]], p: [f64; 2]) -> f64 {
    if ring.len() < 3 {
        return f64::INFINITY;
    }
    ring.windows(2)
        .chain(std::iter::once(&[ring[ring.len() - 1], ring[0]][..]))
        .map(|e| {
            let (a, b) = (e[0], e[1]);
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let len2 = dx * dx + dz * dz;
            let t = if len2 > 0.0 {
                (((p[0] - a[0]) * dx + (p[1] - a[1]) * dz) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ((p[0] - a[0] - t * dx).powi(2) + (p[1] - a[1] - t * dz).powi(2)).sqrt()
        })
        .fold(f64::INFINITY, f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(x0: i32, y0: i32, z0: i32, s: i32) -> Vec<[i32; 3]> {
        let mut v = Vec::new();
        for x in x0..x0 + s {
            for y in y0..y0 + s {
                for z in z0..z0 + s {
                    v.push([x, y, z]);
                }
            }
        }
        v
    }

    fn square(x0: f64, z0: f64, s: f64) -> Vec<[f64; 2]> {
        vec![[x0, z0], [x0 + s, z0], [x0 + s, z0 + s], [x0, z0 + s]]
    }

    fn ok(_: usize) -> Measures {
        Measures::default()
    }

    #[test]
    fn a_solid_model_on_its_outline_passes() {
        let v = cube(0, 0, 0, 10);
        assert!(check(&v, &[square(0.0, 0.0, 10.0)], &ok(v.len()), Scale::ONE).is_ok());
        assert!(
            check(&v, &[], &ok(v.len()), Scale::ONE).is_ok(),
            "no outline, no outline test"
        );
    }

    #[test]
    fn floating_parts_specks_and_overflow_fail() {
        let mut v = cube(0, 0, 0, 10);
        v.extend(cube(0, 30, 0, 3));
        assert!(check(&v, &[], &ok(v.len()), Scale::ONE)
            .unwrap_err()
            .contains("float"));
        let mut v = cube(0, 0, 0, 10);
        v.extend((0..20).map(|i| [20 + 3 * i, 0, 20]));
        assert!(check(&v, &[], &ok(v.len()), Scale::ONE)
            .unwrap_err()
            .contains("speck"));
        let v = cube(0, 0, 0, 10);
        let small = square(0.0, 0.0, 5.0);
        assert!(check(&v, &[small], &ok(v.len()), Scale::ONE)
            .unwrap_err()
            .contains("outside"));
    }

    #[test]
    fn unknown_materials_and_lost_glass_fail() {
        let v = cube(0, 0, 0, 10);
        let unmapped = Measures {
            unmapped: v.len() / 2,
            ..ok(v.len())
        };
        assert!(check(&v, &[], &unmapped, Scale::ONE)
            .unwrap_err()
            .contains("unknown"));
        let lost = Measures {
            glass_in_model: true,
            ..ok(v.len())
        };
        assert!(check(&v, &[], &lost, Scale::ONE)
            .unwrap_err()
            .contains("glass"));
        let kept = Measures {
            glass_in_model: true,
            glass_blocks: 3,
            ..ok(v.len())
        };
        assert!(check(&v, &[], &kept, Scale::ONE).is_ok());
    }

    #[test]
    fn an_empty_or_short_outline_ring_is_skipped() {
        let v = cube(0, 0, 0, 4);
        let outline = vec![vec![], vec![[0.0, 0.0], [4.0, 0.0]], square(0.0, 0.0, 4.0)];
        assert!(check(&v, &outline, &ok(v.len()), Scale::ONE).is_ok());
        assert!(check(&v, &[vec![]], &ok(v.len()), Scale::ONE).is_ok());
    }

    #[test]
    fn distances_follow_the_world_scale() {
        // A 4-block part standing apart is a speck at scale 1; at scale 2 the same part is
        // 32 blocks and still a speck, while a 32-block part at scale 1 is not.
        let mut small = cube(0, 0, 0, 4);
        small.extend(cube(20, 0, 0, 2).into_iter().take(4));
        let n = small.len();
        assert!(check(&small, &[], &ok(n), Scale::ONE)
            .unwrap_err()
            .contains("speck"));
        let mut big = cube(0, 0, 0, 8);
        big.extend(cube(40, 0, 0, 4).into_iter().take(32));
        let two = Scale {
            across: 2.0,
            up: 2.0,
        };
        let n = big.len();
        assert!(check(&big, &[], &ok(n), two).unwrap_err().contains("speck"));
        assert!(check(&big, &[], &ok(n), Scale::ONE).is_ok());
        // Eaves up to 4 blocks past the outline are within tolerance at scale 2, not at 1.
        let wide = cube(-4, 0, -4, 28);
        let outline = vec![square(0.0, 0.0, 20.0)];
        let n = wide.len();
        assert!(check(&wide, &outline, &ok(n), Scale::ONE).is_err());
        assert!(check(&wide, &outline, &ok(n), two).is_ok());
    }

    #[test]
    fn an_ordinary_building_with_blind_walls_fails_and_a_monument_does_not() {
        let v = cube(0, 0, 0, 10);
        let blind = Measures {
            wall_cells: 400,
            lit_wall_cells: 40,
            needs_openings: true,
            ..ok(v.len())
        };
        assert!(check(&v, &[], &blind, Scale::ONE)
            .unwrap_err()
            .contains("blind"));
        let windows = Measures {
            lit_wall_cells: 300,
            ..blind
        };
        assert!(check(&v, &[], &windows, Scale::ONE).is_ok());
        let monument = Measures {
            needs_openings: false,
            ..blind
        };
        assert!(check(&v, &[], &monument, Scale::ONE).is_ok());
    }
}
