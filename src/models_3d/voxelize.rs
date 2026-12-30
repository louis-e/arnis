//! Triangles → voxels via dda-voxelize.

use crate::block_definitions::Block;
use dda_voxelize::DdaVoxelizer;
use std::cell::Cell;

/// Composed vertex transform: intrinsic model step, then world placement step.
#[derive(Clone, Copy, Debug)]
pub struct WorldTransform {
    intrinsic_scale: f32,
    intrinsic_rot_cos: f32,
    intrinsic_rot_sin: f32,
    intrinsic_tx: f32,
    intrinsic_ty: f32,
    intrinsic_tz: f32,
    world_scale: [f32; 3],
    world_rot_cos: f32,
    world_rot_sin: f32,
    world_tx: f32,
    world_ty: f32,
    world_tz: f32,
}

impl WorldTransform {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        intrinsic_yaw_degrees: f64,
        intrinsic_scale: f64,
        intrinsic_translation: [f64; 3],
        world_scale: f64,
        world_yaw_degrees: f64,
        anchor_x: f32,
        anchor_y: f32,
        anchor_z: f32,
    ) -> Self {
        let s = world_scale as f32;
        Self::with_world_scale_xyz(
            intrinsic_yaw_degrees,
            intrinsic_scale,
            intrinsic_translation,
            [s, s, s],
            world_yaw_degrees,
            anchor_x,
            anchor_y,
            anchor_z,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_world_scale_xyz(
        intrinsic_yaw_degrees: f64,
        intrinsic_scale: f64,
        intrinsic_translation: [f64; 3],
        world_scale: [f32; 3],
        world_yaw_degrees: f64,
        anchor_x: f32,
        anchor_y: f32,
        anchor_z: f32,
    ) -> Self {
        let it = (intrinsic_yaw_degrees as f32).to_radians();
        let wt = (world_yaw_degrees as f32).to_radians();
        Self {
            intrinsic_scale: intrinsic_scale as f32,
            intrinsic_rot_cos: it.cos(),
            intrinsic_rot_sin: it.sin(),
            intrinsic_tx: intrinsic_translation[0] as f32,
            intrinsic_ty: intrinsic_translation[1] as f32,
            intrinsic_tz: intrinsic_translation[2] as f32,
            world_scale,
            world_rot_cos: wt.cos(),
            world_rot_sin: wt.sin(),
            world_tx: anchor_x,
            world_ty: anchor_y,
            world_tz: anchor_z,
        }
    }

    #[inline]
    pub(crate) fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        let sx = p[0] * self.intrinsic_scale;
        let sy = p[1] * self.intrinsic_scale;
        let sz = p[2] * self.intrinsic_scale;
        let r1x = sx * self.intrinsic_rot_cos - sz * self.intrinsic_rot_sin + self.intrinsic_tx;
        let r1y = sy + self.intrinsic_ty;
        let r1z = sx * self.intrinsic_rot_sin + sz * self.intrinsic_rot_cos + self.intrinsic_tz;

        let mx = r1x * self.world_scale[0];
        let my = r1y * self.world_scale[1];
        let mz = r1z * self.world_scale[2];
        let r2x = mx * self.world_rot_cos - mz * self.world_rot_sin + self.world_tx;
        let r2y = my + self.world_ty;
        let r2z = mx * self.world_rot_sin + mz * self.world_rot_cos + self.world_tz;
        [r2x, r2y, r2z]
    }

    /// The transform about a cell near a model that stands far out, and that cell: past 2^24 an f32 cannot take the voxelizer's steps.
    pub(crate) fn framed(mut self) -> (WorldTransform, [i32; 3]) {
        let mut cell = [0i32; 3];
        let moved = [&mut self.world_tx, &mut self.world_ty, &mut self.world_tz];
        for (t, c) in moved.into_iter().zip(&mut cell) {
            if t.is_finite() && t.abs() >= FRAME {
                *c = t.floor() as i32;
                *t -= *c as f32;
            }
        }
        (self, cell)
    }
}

/// From how far out a model is drawn about a cell of its own, and how far a triangle may reach to be drawn.
const FRAME: f32 = 1_048_576.0;
const FAR: f32 = 8_388_608.0;

fn out_of_frame(cell: [i32; 3], frame: [i32; 3]) -> [i32; 3] {
    [0, 1, 2].map(|i| cell[i].saturating_add(frame[i]))
}

/// Steps one pass over a model may take: ten times what the costliest file at hand takes.
const WORK: u64 = 17_000_000_000;
/// What a column under a triangle's box costs.
const READ_COST: u64 = 8;

/// The length in blocks up to which a model has one budget, and how many such lengths count.
const SPAN: f32 = 256.0;
const LONGEST: f32 = 16.0;

/// What is left of a budget that was overdrawn.
const SPENT: u64 = u64::MAX;

/// The work a pass over one model may still take, counted in every loop its file can lengthen.
pub struct Work {
    left: Cell<u64>,
}

impl Work {
    /// For a conversion at `scale` blocks a metre, whose cells grow by its square.
    fn at_scale(scale: f32) -> Work {
        let s = f64::from(scale.max(1.0));
        Work::of(((WORK as f64 * s * s) as u64).min(u64::MAX / 2))
    }

    /// For a model `blocks` long as placed at `scale`: by the scale, or by its length over `SPAN` if longer.
    pub fn for_span(blocks: f32, scale: f32) -> Work {
        let long = if blocks.is_finite() {
            blocks / SPAN
        } else {
            0.0
        };
        Work::at_scale(scale.max(long.min(LONGEST)))
    }

    fn of(steps: u64) -> Work {
        Work {
            left: Cell::new(steps),
        }
    }

    /// Takes `steps` of what is left; once more is asked than there is, nothing is left.
    fn spend(&self, steps: u64) -> Result<(), String> {
        let left = match self.left.get() {
            SPENT => None,
            left => left.checked_sub(steps),
        };
        self.left.set(left.unwrap_or(SPENT));
        left.map(|_| ())
            .ok_or_else(|| "it takes too much work".into())
    }

    #[cfg(test)]
    fn left(&self) -> u64 {
        self.left.get()
    }
}

/// A conversion run so that whatever a model's file does to it, the run goes on without the model.
pub fn guarded<T>(convert: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(convert))
        .unwrap_or_else(|_| Err("it could not be converted".into()))
}

/// Cells the voxelizer steps through for a triangle at most, from its area and its outline.
fn cells_of(t: &[[f32; 3]; 3]) -> u64 {
    let edge = |a: usize, b: usize| [0, 1, 2].map(|i| f64::from(t[b][i]) - f64::from(t[a][i]));
    let len = |v: [f64; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (u, v) = (edge(0, 1), edge(0, 2));
    let twice_area = len([
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]);
    ((twice_area + len(u) + len(v) + len(edge(1, 2))) as u64).saturating_add(2)
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Voxelizes triangles in one block. A closed mesh comes out solid: a surface
/// shell only one voxel thick shows daylight through every diagonal step.
pub fn voxelize_solid_triangles(
    triangles: &[[[f32; 3]; 3]],
    transform: WorldTransform,
    block: Block,
    work: &Work,
) -> Result<Vec<([i32; 3], Block)>, String> {
    let (transform, frame) = transform.framed();
    let world: Vec<[[f32; 3]; 3]> = triangles
        .iter()
        .map(|t| t.map(|v| transform.apply(v)))
        .filter(|t| drawable(&t[0], &t[1], &t[2]))
        .map(levelled)
        .collect();
    let mut voxelizer: DdaVoxelizer<()> = DdaVoxelizer::new();
    let shader = |_: Option<&()>, _: [i32; 3], _: [f32; 3]| {
        #[cfg(test)]
        tests::step();
    };
    for t in &world {
        work.spend(SOLID_CELL_COST.saturating_mul(cells_of(t)))?;
        voxelizer.add_triangle(t, &shader);
    }
    let mut cells: std::collections::HashSet<[i32; 3]> = voxelizer.finalize().into_keys().collect();
    for ([x, z], hits) in column_crossings(&world, work)? {
        // An odd count means the mesh leaks here; leave that column as a shell.
        if hits.len() % 2 != 0 {
            continue;
        }
        for &[enter, leave] in hits.as_chunks::<2>().0 {
            let (low, high) = (enter.ceil() as i32, leave.floor() as i32);
            work.spend(SOLID_CELL_COST * u64::from(high.abs_diff(low)))?;
            for y in low..=high {
                cells.insert([x, y, z]);
            }
        }
    }
    let placed = cells
        .into_iter()
        .map(|pos| (out_of_frame(pos, frame), block));
    Ok(placed.collect())
}

/// What a cell of a model costs.
const SOLID_CELL_COST: u64 = 64;

type Crossings = std::collections::HashMap<[i32; 2], Vec<f32>>;

/// Where a vertical ray through each voxel column (voxel centres sit on integers,
/// as in dda-voxelize) crosses the mesh, sorted bottom up.
fn column_crossings(tris: &[[[f32; 3]; 3]], work: &Work) -> Result<Crossings, String> {
    // Off-centre, so a ray never runs exactly along a shared edge and counts it twice.
    const JX: f32 = 0.0123;
    const JZ: f32 = 0.0371;
    let mut out = Crossings::new();
    for t in tris {
        let (ax, az, bx, bz, cx, cz) = (t[0][0], t[0][2], t[1][0], t[1][2], t[2][0], t[2][2]);
        let den = (bz - cz) * (ax - cx) + (cx - bx) * (az - cz);
        if den.abs() < 1e-9 {
            continue;
        }
        let x0 = (ax.min(bx).min(cx) - JX).ceil() as i32;
        let x1 = (ax.max(bx).max(cx) - JX).floor() as i32;
        let z0 = (az.min(bz).min(cz) - JZ).ceil() as i32;
        let z1 = (az.max(bz).max(cz) - JZ).floor() as i32;
        let span = |lo: i32, hi: i32| u64::from(hi.abs_diff(lo)) + 1;
        work.spend(READ_COST.saturating_mul(span(x0, x1).saturating_mul(span(z0, z1))))?;
        for x in x0..=x1 {
            for z in z0..=z1 {
                let (px, pz) = (x as f32 + JX, z as f32 + JZ);
                let w0 = ((bz - cz) * (px - cx) + (cx - bx) * (pz - cz)) / den;
                let w1 = ((cz - az) * (px - cx) + (ax - cx) * (pz - cz)) / den;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let y = w0 * t[0][1] + w1 * t[1][1] + w2 * t[2][1];
                out.entry([x, z]).or_default().push(y);
            }
        }
    }
    for hits in out.values_mut() {
        hits.sort_by(f32::total_cmp);
    }
    Ok(out)
}

/// Corners closer along an axis than this share of the triangle's size are put level.
const LEVEL_SHARE: f32 = 1e-5;

/// Corners a hair apart along an axis put level: the voxelizer's step over that gap overflows f32.
fn levelled(mut t: [[f32; 3]; 3]) -> [[f32; 3]; 3] {
    let span = |i: usize| {
        let (lo, hi) = (
            t[0][i].min(t[1][i]).min(t[2][i]),
            t[0][i].max(t[1][i]).max(t[2][i]),
        );
        hi - lo
    };
    let hair = span(0).max(span(1)).max(span(2)) * LEVEL_SHARE;
    for axis in 0..3 {
        let mut u = t;
        for (a, b) in [(0, 1), (0, 2), (1, 2)] {
            if (u[a][axis] - u[b][axis]).abs() < hair {
                u[b][axis] = u[a][axis];
            }
        }
        // A sliver keeps the axis that would flatten it to a line.
        if cross3(sub3(u[1], u[0]), sub3(u[2], u[0])) != [0.0; 3] {
            t = u;
        }
    }
    t
}

/// Whether every corner is a number the voxelizer can step from.
#[inline]
fn drawable(a: &[f32; 3], b: &[f32; 3], c: &[f32; 3]) -> bool {
    [a, b, c].iter().all(|v| v.iter().all(|x| x.abs() <= FAR))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_definitions::STONE_BRICKS;

    fn make_identity() -> WorldTransform {
        WorldTransform::new(0.0, 1.0, [0.0, 0.0, 0.0], 1.0, 0.0, 0.0, 0.0, 0.0)
    }

    thread_local! {
        /// Cells the voxelizer may still be given on this thread before a test fails.
        static STEPS: Cell<u64> = const { Cell::new(u64::MAX) };
    }

    pub(super) fn step() {
        STEPS.with(|s| {
            assert!(s.get() > 0, "the voxelizer does not end");
            s.set(s.get() - 1);
        });
    }

    #[test]
    fn a_model_far_from_the_origin_is_drawn_as_at_it_and_its_drawing_ends() {
        // Fails by the steps, not by never ending.
        STEPS.with(|s| s.set(2_000_000));
        let wall: Vec<[[f32; 3]; 3]> = vec![
            [[0.2, 0.0, 0.3], [9.7, 0.0, 0.3], [9.7, 7.5, 2.1]],
            [[0.2, 0.0, 0.3], [9.7, 7.5, 2.1], [0.2, 7.5, 2.1]],
        ];
        let at = |x: f32, z: f32| WorldTransform::new(0.0, 1.0, [0.0; 3], 1.0, 0.0, x, 0.0, z);
        let solid = |x: f32, z: f32| {
            let mut cells: Vec<[i32; 3]> =
                voxelize_solid_triangles(&wall, at(x, z), STONE_BRICKS, &Work::of(WORK))
                    .unwrap()
                    .into_iter()
                    .map(|(p, _)| [p[0] - x as i32, p[1], p[2] - z as i32])
                    .collect();
            cells.sort_unstable();
            cells
        };
        let near = solid(0.0, 0.0);
        assert!(near.len() > 50);
        // Up to a million blocks out a model is drawn where it stands; beyond, about its own cell.
        for far in [30_000_000.0, 16_777_218.0, 1_048_576.0] {
            assert_eq!(solid(far, -far), near, "{far}");
            assert_eq!(solid(-far, far), near, "{far}");
        }
        // A corner too far from the rest to step to is not drawn.
        let stray = [[[0.0, 0.0, 0.0], [3.0e7, 0.0, 0.0], [3.0e7, 0.0, 1.0e-3]]];
        let drawn =
            voxelize_solid_triangles(&stray, at(0.0, 0.0), STONE_BRICKS, &Work::of(u64::MAX / 2));
        assert_eq!(drawn.unwrap().len(), 0);
        STEPS.with(|s| s.set(u64::MAX));
    }

    #[test]
    fn a_triangle_too_large_to_count_costs_the_whole_budget() {
        let huge = [[0.0; 3], [f32::MAX, 0.0, 0.0], [0.0, f32::MAX, 0.0]];
        assert_eq!(cells_of(&huge), u64::MAX);
        let long = [[
            [-2.0e9, 0.0, -2.0e9],
            [2.0e9, 0.0, -2.0e9],
            [0.0, 1.0, 2.0e9],
        ]];
        assert!(column_crossings(&long, &Work::of(WORK)).is_err());
    }

    #[test]
    fn the_budget_of_a_model_follows_its_length_as_placed() {
        assert_eq!(Work::for_span(12.0, 1.0).left(), WORK);
        assert_eq!(Work::for_span(256.0, 1.0).left(), WORK);
        assert_eq!(Work::for_span(512.0, 1.0).left(), 4 * WORK);
        // A short model in a larger world has that world's budget, as before.
        assert_eq!(Work::for_span(24.0, 2.0).left(), 4 * WORK);
        assert_eq!(Work::for_span(1024.0, 2.0).left(), 16 * WORK);
        // No length buys more than sixteen spans' worth.
        assert_eq!(Work::for_span(1.0e30, 1.0).left(), 256 * WORK);
        for none in [f32::NAN, f32::INFINITY] {
            assert_eq!(Work::for_span(none, 1.0).left(), WORK);
        }
    }

    #[test]
    fn no_loop_a_file_can_lengthen_outruns_the_budget() {
        // The cells of a triangle, and the columns under a sliver's box.
        let sliver = [[
            [0.0, 0.0, 0.0],
            [3000.0, 1.0, 3000.0],
            [3000.0, 0.0, 2999.0],
        ]];
        let solid = |steps| {
            voxelize_solid_triangles(&sliver, make_identity(), STONE_BRICKS, &Work::of(steps))
        };
        assert!(solid(3000 * 3000 * READ_COST).unwrap_err().contains("work"));
        assert!(solid(WORK).is_ok());
    }

    #[test]
    fn corners_a_hair_apart_are_put_level_and_a_sliver_is_not_flattened() {
        // A wall triangle of a church: its feet 5e-11 apart in height.
        let wall = [
            [478.22293, 0.0, 591.1732],
            [478.24802, 5.21283e-11, 590.72406],
            [478.24805, 5.8486733, 590.7241],
        ];
        let l = levelled(wall);
        assert_eq!((l[1][1], l[2][0]), (0.0, l[1][0]));
        let cells =
            voxelize_solid_triangles(&[wall], make_identity(), STONE_BRICKS, &Work::of(WORK))
                .unwrap();
        assert!(!cells.is_empty());
        for (c, _) in &cells {
            assert!(
                (478..=479).contains(&c[0])
                    && (0..=6).contains(&c[1])
                    && (590..=592).contains(&c[2]),
                "a block at {c:?}"
            );
        }
        let sound = [[0.0, 0.0, 0.0], [4.0, 0.001, 0.0], [4.0, 6.0, 1.0]];
        assert_eq!(levelled(sound), sound);
        // Level along x; along z it would become a line.
        let sliver = [[0.0, 0.0, 0.0], [1e-6, 3.0, 0.0], [0.0, 6.0, 1e-6]];
        let l = levelled(sliver);
        assert_eq!([l[0][0], l[1][0], l[2][0]], [0.0; 3]);
        assert_eq!(l[2][2], 1e-6);
    }

    #[test]
    fn world_transform_identity() {
        let t = make_identity();
        let out = t.apply([1.0, 2.0, 3.0]);
        assert!((out[0] - 1.0).abs() < 1e-5);
        assert!((out[1] - 2.0).abs() < 1e-5);
        assert!((out[2] - 3.0).abs() < 1e-5);
    }

    #[test]
    fn world_transform_world_yaw_90() {
        let t = WorldTransform::new(0.0, 1.0, [0.0, 0.0, 0.0], 1.0, 90.0, 0.0, 0.0, 0.0);
        let out = t.apply([1.0, 0.0, 0.0]);
        assert!(out[0].abs() < 1e-5, "got {out:?}");
        assert!((out[2] - 1.0).abs() < 1e-5, "got {out:?}");
    }

    #[test]
    fn world_transform_intrinsic_yaw_90() {
        let t = WorldTransform::new(90.0, 1.0, [0.0, 0.0, 0.0], 1.0, 0.0, 0.0, 0.0, 0.0);
        let out = t.apply([1.0, 0.0, 0.0]);
        assert!(out[0].abs() < 1e-5, "got {out:?}");
        assert!((out[2] - 1.0).abs() < 1e-5, "got {out:?}");
    }

    #[test]
    fn world_transform_scale_translate() {
        let t = WorldTransform::new(0.0, 1.0, [0.0, 0.0, 0.0], 2.0, 0.0, 10.0, 20.0, 30.0);
        let out = t.apply([1.0, 1.0, 1.0]);
        assert_eq!(out, [12.0, 22.0, 32.0]);
    }

    #[test]
    fn world_transform_intrinsic_scale_and_translation() {
        let t = WorldTransform::new(0.0, 2.0, [5.0, 0.0, 0.0], 1.0, 0.0, 0.0, 0.0, 0.0);
        let out = t.apply([1.0, 0.0, 0.0]);
        assert_eq!(out, [7.0, 0.0, 0.0]);
    }

    #[test]
    fn world_transform_nonuniform_xyz_scale() {
        let t = WorldTransform::with_world_scale_xyz(
            0.0,
            1.0,
            [0.0, 0.0, 0.0],
            [3.0, 5.0, 7.0],
            0.0,
            0.0,
            0.0,
            0.0,
        );
        let out = t.apply([1.0, 1.0, 1.0]);
        assert_eq!(out, [3.0, 5.0, 7.0]);
    }

    /// The STL files under `ARNIS_MODEL_FILES` (folders and files, `:` between them), with their triangles.
    fn files_at_hand() -> Vec<(String, Vec<[[f32; 3]; 3]>)> {
        let places = std::env::var_os("ARNIS_MODEL_FILES").unwrap_or_default();
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        for place in std::env::split_paths(&places) {
            match std::fs::read_dir(&place) {
                Ok(dir) => files.extend(dir.flatten().map(|e| e.path())),
                Err(_) => files.push(place),
            }
        }
        files.retain(|f| f.extension().is_some_and(|e| e == "stl" || e == "bin"));
        files.sort();
        let read = |f: &std::path::PathBuf| {
            let bytes = std::fs::read(f).unwrap();
            let tris = crate::models_3d::wikidata::stl::parse_triangles(&bytes).unwrap();
            (f.file_name().unwrap().to_string_lossy().into_owned(), tris)
        };
        files.iter().map(read).collect()
    }

    fn extents(tris: &[[[f32; 3]; 3]]) -> [f32; 3] {
        let (lo, hi) = crate::models_3d::wikidata::stl::bbox(tris).unwrap();
        [0, 1, 2].map(|i| hi[i] - lo[i])
    }

    /// What a pass over every file at hand costs, fitted to the largest building allowed, and
    /// that its budget changes nothing, at one and at four blocks a metre.
    #[test]
    #[ignore]
    fn the_work_of_the_files_at_hand() {
        for (name, tris) in files_at_hand() {
            let [x, y, z] = extents(&tris);
            let size = (225.0 / x.max(z)).min(600.0 / y);
            for scale in [1.0f32, 4.0] {
                let fit = WorldTransform::new(
                    0.0,
                    f64::from(size),
                    [0.0; 3],
                    f64::from(scale),
                    0.0,
                    0.0,
                    0.0,
                    0.0,
                );
                let free = Work::of(u64::MAX / 2);
                let within = Work::for_span(x.max(y).max(z) * size * scale, scale);
                let started = std::time::Instant::now();
                let all = voxelize_solid_triangles(&tris, fit, STONE_BRICKS, &free).unwrap();
                println!(
                    "{name} at scale {scale}: {} steps, {} triangles, {} blocks, {:?}",
                    u64::MAX / 2 - free.left(),
                    tris.len(),
                    all.len(),
                    started.elapsed()
                );
                let same = voxelize_solid_triangles(&tris, fit, STONE_BRICKS, &within);
                assert!(same.is_ok_and(|v| v.len() == all.len()), "{name}");
            }
        }
    }

    /// For every file at hand the triangles that, drawn as before corners were put level, throw
    /// cells past their own box, at a few sizes and places in a world.
    #[test]
    #[ignore]
    fn the_triangles_that_threw_blocks_across_the_world() {
        let anchors = [
            [0.0f32, 0.0],
            [93.0, 94.0],
            [509.0, 588.0],
            [1500.0, 2200.0],
        ];
        // How far past its own box a triangle's cells reach.
        let thrown = |t: &[[f32; 3]; 3]| {
            let far = Cell::new(0i32);
            let mut one: DdaVoxelizer<()> = DdaVoxelizer::new();
            one.add_triangle(t, &|_: Option<&()>, c: [i32; 3], _: [f32; 3]| {
                for i in 0..3 {
                    let lo = t.iter().map(|p| p[i]).fold(f32::MAX, f32::min).floor() as i32 - 1;
                    let hi = t.iter().map(|p| p[i]).fold(f32::MIN, f32::max).ceil() as i32 + 1;
                    far.set(far.get().max(lo - c[i]).max(c[i] - hi));
                }
            });
            far.get()
        };
        for (name, tris) in files_at_hand() {
            let widest = f64::from(extents(&tris).into_iter().fold(0.0, f32::max));
            let (mut hit, mut most, mut farthest, mut levelled_hit) = (0, 0, 0, 0);
            for size in [12.0, 25.0, 40.0, 60.0, 93.0, 150.0, 225.0] {
                for yaw in [0.0, 30.0, 90.0] {
                    for [x, z] in anchors {
                        let at =
                            WorldTransform::new(0.0, size / widest, [0.0; 3], 1.0, yaw, x, 0.0, z);
                        let world = tris.iter().map(|t| t.map(|v| at.apply(v)));
                        let world: Vec<_> =
                            world.filter(|t| drawable(&t[0], &t[1], &t[2])).collect();
                        let before: Vec<i32> =
                            world.iter().map(&thrown).filter(|&d| d > 0).collect();
                        hit += usize::from(!before.is_empty());
                        most = most.max(before.len());
                        farthest = farthest.max(before.into_iter().max().unwrap_or(0));
                        levelled_hit += world.iter().filter(|t| thrown(&levelled(**t)) > 0).count();
                    }
                }
            }
            println!(
                "{name}: {} triangles; in {hit} places triangles threw cells, {most} at most, \
                 {farthest} cells at the farthest; levelled {levelled_hit}",
                tris.len()
            );
        }
    }
}
