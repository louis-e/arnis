//! glTF (.glb) → triangles → voxels via dda-voxelize.

use crate::block_definitions::{Block, GLASS, STONE_BRICKS};
use crate::block_palette::closest_block;
use dda_voxelize::DdaVoxelizer;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex};

/// Pure magenta (#FF00FF) in model colors becomes GLASS instead of palette-mapping.
const GLASS_SENTINEL: [f32; 3] = [1.0, 0.0, 1.0];
const GLASS_SENTINEL_TOL: f32 = 1e-3;

#[inline]
fn is_glass_sentinel(c: [f32; 3]) -> bool {
    (c[0] - GLASS_SENTINEL[0]).abs() < GLASS_SENTINEL_TOL
        && (c[1] - GLASS_SENTINEL[1]).abs() < GLASS_SENTINEL_TOL
        && (c[2] - GLASS_SENTINEL[2]).abs() < GLASS_SENTINEL_TOL
}

/// Composed vertex transform: intrinsic glTF/3DMR step, then world placement step.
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

/// True when baseColorFactor matches glTF's default-white (≈1,1,1).
fn is_default_white(c: [f32; 4]) -> bool {
    (c[0] - 1.0).abs() < 1e-3 && (c[1] - 1.0).abs() < 1e-3 && (c[2] - 1.0).abs() < 1e-3
}

/// Multiplies a 4×4 column-major matrix by a position vector (homogeneous w=1).
#[inline]
fn transform_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

#[inline]
fn mat_mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            out[i][j] =
                a[0][j] * b[i][0] + a[1][j] * b[i][1] + a[2][j] * b[i][2] + a[3][j] * b[i][3];
        }
    }
    out
}

const IDENT: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// Samples falling into one voxel: coverage-weighted sRGB plus tallies.
#[derive(Clone, Copy, Default)]
struct VoxelAccum {
    rgb: [f32; 3],
    weight: f32,
    /// Sum of per-sample coverage, normalised so 0.5 is the material's cutoff.
    coverage: f32,
    samples: u16,
    /// Best mean coverage of any one triangle here, so a see-through surface
    /// crossing an opaque one cannot thin it out.
    occupancy: f32,
    /// Coverage of samples that are glass, and of samples with no colour.
    glass: f32,
    uncolored: f32,
}

impl VoxelAccum {
    fn add(mut self, s: &VoxelAccum) -> Self {
        for i in 0..3 {
            self.rgb[i] += s.rgb[i];
        }
        self.weight += s.weight;
        self.coverage += s.coverage;
        self.samples = self.samples.saturating_add(s.samples);
        self.occupancy = self.occupancy.max(s.occupancy);
        self.glass += s.glass;
        self.uncolored += s.uncolored;
        self
    }

    /// This one triangle's samples, closed off so their mean is its occupancy.
    fn of_triangle(mut self) -> Self {
        self.occupancy = self.coverage / self.samples.max(1) as f32;
        self
    }
}

/// What a voxel gets painted with, before it is matched to a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VoxelPaint {
    Rgb((u8, u8, u8)),
    Glass,
    /// No material colour at all.
    Uncolored,
}

impl VoxelPaint {
    pub fn block_with(self, pick: impl Fn((u8, u8, u8)) -> Block) -> Block {
        match self {
            VoxelPaint::Rgb(c) => pick(c),
            VoxelPaint::Glass => GLASS,
            VoxelPaint::Uncolored => STONE_BRICKS,
        }
    }
}

/// Blended materials keep a voxel once this much of it is opaque.
const BLEND_CUTOFF: f32 = 0.25;
/// Texture samples per side across a voxel's slice of a triangle, spaced
/// `FOOTPRINT_SPAN / FOOTPRINT_STEPS` apart; the span covers a diagonal slice.
const FOOTPRINT_STEPS: usize = 6;
const FOOTPRINT_SPAN: f32 = 1.5;
/// Textures are box-filtered down to this before sampling; finer detail is
/// far below a block anyway.
const MAX_TEXTURE_SIDE: usize = 512;

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// One mip level, premultiplied linear RGB plus alpha.
struct MipLevel {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl MipLevel {
    fn half(&self) -> MipLevel {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let mut acc = [0.0f32; 4];
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let sx = (2 * x + dx).min(self.w - 1);
                    let sy = (2 * y + dy).min(self.h - 1);
                    let p = self.px[sy * self.w + sx];
                    for i in 0..4 {
                        acc[i] += p[i] * 0.25;
                    }
                }
                px.push(acc);
            }
        }
        MipLevel { w, h, px }
    }
}

/// A base colour texture as a mip chain, so one sample stands for a whole voxel.
#[derive(Clone, Copy)]
struct MipTexture<'a> {
    levels: &'a [MipLevel],
    wrap: [gltf::texture::WrappingMode; 2],
}

/// Width and height of a chain's first level for a picture of `w` by `h`.
fn first_level(w: usize, h: usize) -> (usize, usize, usize) {
    let mut f = 1;
    while (w / f).max(h / f) > MAX_TEXTURE_SIDE {
        f *= 2;
    }
    ((w / f).max(1), (h / f).max(1), f)
}

/// Bytes a picture's whole chain takes.
fn chain_bytes(w: usize, h: usize) -> u64 {
    let (mut w, mut h, _) = first_level(w, h);
    let mut texels = (w * h) as u64;
    while w > 1 || h > 1 {
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
        texels += (w * h) as u64;
    }
    texels * 16
}

/// The chain of `pixels`, `stride` bytes each. `use_alpha` is false for opaque materials, whose
/// texture alpha glTF ignores; premultiplying would lose the colour under transparent texels.
fn mip_chain(pixels: &[u8], w: usize, h: usize, stride: usize, use_alpha: bool) -> Vec<MipLevel> {
    let has_alpha = stride == 4;
    let mut lut = [0.0f32; 256];
    for (i, v) in lut.iter_mut().enumerate() {
        *v = srgb_to_linear(i as f32 / 255.0);
    }
    let texel = |i: usize| {
        let c = &pixels[i * stride..];
        let a = if has_alpha && use_alpha {
            c[3] as f32 / 255.0
        } else {
            1.0
        };
        [
            lut[c[0] as usize] * a,
            lut[c[1] as usize] * a,
            lut[c[2] as usize] * a,
            a,
        ]
    };
    // Box-filtered straight from the bytes, so a large texture never exists at full size in f32.
    let (lw, lh, f) = first_level(w, h);
    let norm = 1.0 / (f * f) as f32;
    let mut px = Vec::with_capacity(lw * lh);
    for y in 0..lh {
        for x in 0..lw {
            let mut acc = [0.0f32; 4];
            for sy in y * f..y * f + f {
                for sx in x * f..x * f + f {
                    let p = texel(sy.min(h - 1) * w + sx.min(w - 1));
                    for i in 0..4 {
                        acc[i] += p[i];
                    }
                }
            }
            px.push(acc.map(|v| v * norm));
        }
    }
    let mut levels = vec![MipLevel { w: lw, h: lh, px }];
    while let Some(last) = levels.last().filter(|l| l.w > 1 || l.h > 1) {
        let next = last.half();
        levels.push(next);
    }
    levels
}

impl MipTexture<'_> {
    fn size(&self) -> (f32, f32) {
        (self.levels[0].w as f32, self.levels[0].h as f32)
    }

    /// Bilinear sample at the level where one texel spans about one voxel.
    fn sample(&self, uv: [f32; 2], texels_per_voxel: f32) -> [f32; 4] {
        let lod = texels_per_voxel.max(1.0).log2().round() as usize;
        let lvl = &self.levels[lod.min(self.levels.len() - 1)];
        let fx = uv[0] * lvl.w as f32 - 0.5;
        let fy = uv[1] * lvl.h as f32 - 0.5;
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let at = |x: f32, y: f32| {
            let xi = wrap_index(x as i64, lvl.w, self.wrap[0]);
            let yi = wrap_index(y as i64, lvl.h, self.wrap[1]);
            lvl.px[yi * lvl.w + xi]
        };
        let (a, b, c, d) = (
            at(x0, y0),
            at(x0 + 1.0, y0),
            at(x0, y0 + 1.0),
            at(x0 + 1.0, y0 + 1.0),
        );
        let mut out = [0.0f32; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bottom = c[i] + (d[i] - c[i]) * tx;
            out[i] = top + (bottom - top) * ty;
        }
        out
    }
}

fn wrap_index(i: i64, n: usize, mode: gltf::texture::WrappingMode) -> usize {
    use gltf::texture::WrappingMode;
    let n = n as i64;
    match mode {
        WrappingMode::ClampToEdge => i.clamp(0, n - 1) as usize,
        WrappingMode::Repeat => i.rem_euclid(n) as usize,
        WrappingMode::MirroredRepeat => {
            let m = i.rem_euclid(2 * n);
            (if m < n { m } else { 2 * n - 1 - m }) as usize
        }
    }
}

/// Per-primitive shading inputs.
struct Material<'a> {
    /// Linear base colour factor, alpha included.
    factor: [f32; 4],
    texture: Option<MipTexture<'a>>,
    tex_coord: u32,
    /// Coverage below which a sample counts as see-through; None when opaque.
    cutoff: Option<f32>,
    uncolored: bool,
}

/// Most triangles a model may hold: fourteen times the largest of the catalogue's files.
pub const MAX_TRIANGLES: usize = 2_000_000;
/// Most nodes walked, and most waiting to be: a file whose nodes loop or fan out is refused.
const MAX_NODES: usize = 65_536;
/// Most textures a model may use.
const MAX_TEXTURES: usize = 256;
/// Most bytes of decoded pictures and their mip chains alive in the process at once.
const TEXTURE_ROOM: u64 = 256 << 20;
/// Most bytes a file's document may take: parsed, it grows a hundredfold.
const MAX_DOCUMENT: usize = 1 << 20;
/// Steps one pass over a model may take: ten times what the costliest file at hand takes.
pub const WORK: u64 = 17_000_000_000;
/// What a node, a primitive or a material costs, and a corner, index or texel read.
const NODE_COST: u64 = 64;
const READ_COST: u64 = 8;
/// What a cell a triangle is drawn into costs, and how much more under a texture's samples.
const CELL_COST: u64 = 256;
const TEXTURED: u64 = 3;
/// What a cell touched for the first time costs: its keeping, and the gate's look round it.
const VOXEL_COST: u64 = 4096;

/// The length in blocks up to which a model of the other sources has one budget, and how many such lengths count.
const SPAN: f32 = 256.0;
const LONGEST: f32 = 16.0;

/// What is left of a budget that was overdrawn.
const SPENT: u64 = u64::MAX;

/// The work a pass over one model may still take, counted in every loop its file can lengthen.
pub struct Work {
    left: Cell<u64>,
}

impl Default for Work {
    fn default() -> Self {
        Work::of(WORK)
    }
}

impl Work {
    pub fn new() -> Work {
        Work::default()
    }

    /// For a conversion at `scale` blocks a metre, whose cells grow by its square.
    pub fn at_scale(scale: f32) -> Work {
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

    pub(crate) fn of(steps: u64) -> Work {
        Work {
            left: Cell::new(steps),
        }
    }

    /// Takes `steps` of what is left; once more is asked than there is, nothing is left.
    pub fn spend(&self, steps: u64) -> Result<(), String> {
        let left = match self.left.get() {
            SPENT => None,
            left => left.checked_sub(steps),
        };
        self.left.set(left.unwrap_or(SPENT));
        left.map(|_| ())
            .ok_or_else(|| "it takes too much work".into())
    }

    #[cfg(test)]
    pub(crate) fn left(&self) -> u64 {
        self.left.get()
    }
}

/// The budget for a .glb of the other sources placed by `transform` at `scale`: by the length of what its triangles draw.
pub fn work_as_placed(
    glb_bytes: &[u8],
    transform: &WorldTransform,
    scale: f32,
) -> Result<Work, String> {
    let (transform, _) = transform.framed();
    let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for t in glb_triangles(glb_bytes, &Work::new())? {
        let t = t.map(|p| transform.apply(p));
        if drawable(&t[0], &t[1], &t[2]) {
            for p in t {
                for i in 0..3 {
                    (min[i], max[i]) = (min[i].min(p[i]), max[i].max(p[i]));
                }
            }
        }
    }
    let longest = (0..3).map(|i| max[i] - min[i]).fold(0.0, f32::max);
    Ok(Work::for_span(longest, scale))
}

/// A conversion run so that whatever a model's file does to it, the run goes on without the model.
pub fn guarded<T>(convert: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(convert))
        .unwrap_or_else(|_| Err("it could not be converted".into()))
}

/// Bytes of the process's texture room, held until dropped.
struct Room(u64);

static ROOM_TAKEN: Mutex<u64> = Mutex::new(0);
static ROOM_FREED: Condvar = Condvar::new();

impl Room {
    /// Waits its turn for `bytes`; `None` when they are more than the whole room.
    fn take(bytes: u64) -> Option<Room> {
        if bytes > TEXTURE_ROOM {
            return None;
        }
        let mut taken = ROOM_TAKEN.lock().unwrap_or_else(|e| e.into_inner());
        while *taken + bytes > TEXTURE_ROOM {
            taken = ROOM_FREED.wait(taken).unwrap_or_else(|e| e.into_inner());
        }
        *taken += bytes;
        Some(Room(bytes))
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        *ROOM_TAKEN.lock().unwrap_or_else(|e| e.into_inner()) -= self.0;
        ROOM_FREED.notify_all();
    }
}

/// Bytes of the document inside a .glb; the whole of a bare .gltf.
fn document_len(glb: &[u8]) -> usize {
    match glb.get(..16) {
        Some(head) if head.starts_with(b"glTF") => {
            u32::from_le_bytes([head[12], head[13], head[14], head[15]]) as usize
        }
        _ => glb.len(),
    }
}

/// A .glb's document and buffers, its images left undecoded.
fn open(glb_bytes: &[u8]) -> Result<(gltf::Document, Vec<gltf::buffer::Data>), String> {
    if document_len(glb_bytes) > MAX_DOCUMENT {
        return Err("glTF document is too long".into());
    }
    let gltf::Gltf { document, blob } =
        gltf::Gltf::from_slice(glb_bytes).map_err(|e| format!("glTF parse: {e}"))?;
    // An accessor without a buffer view reads as zeros, as many as it says.
    let fits = |a: gltf::Accessor| (a.count() as u64).saturating_mul(a.size() as u64);
    if document
        .accessors()
        .any(|a| fits(a) > glb_bytes.len() as u64)
    {
        return Err("glTF names more data than the file holds".into());
    }
    let buffers =
        gltf::import_buffers(&document, None, blob).map_err(|e| format!("glTF parse: {e}"))?;
    Ok((document, buffers))
}

type Drawn<'a> = (gltf::Mesh<'a>, [[f32; 4]; 4]);

/// Every mesh a scene draws with its world matrix, within the limits on nodes and triangles.
fn drawn_meshes<'a>(document: &'a gltf::Document, work: &Work) -> Result<Vec<Drawn<'a>>, String> {
    let loops = || "glTF nodes loop or do not end".to_string();
    let roots: Box<dyn Iterator<Item = gltf::Node<'a>>> = match document.default_scene() {
        Some(scene) => Box::new(scene.nodes()),
        None => Box::new(document.scenes().flat_map(|s| s.nodes())),
    };
    let mut stack: Vec<(gltf::Node, [[f32; 4]; 4])> = Vec::new();
    for root in roots {
        if stack.len() >= MAX_NODES {
            return Err(loops());
        }
        stack.push((root, IDENT));
    }
    let (mut out, mut walked, mut triangles) = (Vec::new(), 0usize, 0usize);
    while let Some((node, parent)) = stack.pop() {
        walked += 1;
        work.spend(NODE_COST)?;
        let world = mat_mul(&parent, &node.transform().matrix());
        for child in node.children() {
            stack.push((child, world));
            if walked + stack.len() > MAX_NODES {
                return Err(loops());
            }
        }
        let Some(mesh) = node.mesh() else {
            continue;
        };
        for primitive in mesh.primitives() {
            work.spend(NODE_COST)?;
            let corners = primitive
                .indices()
                .or_else(|| primitive.get(&gltf::Semantic::Positions));
            triangles += corners.map_or(0, |a| a.count()) / 3;
        }
        if triangles > MAX_TRIANGLES {
            return Err(format!("it has more than {MAX_TRIANGLES} triangles"));
        }
        out.push((mesh, world));
    }
    Ok(out)
}

/// What reading `of` a primitive costs.
fn read_cost(of: &[Option<gltf::Accessor>]) -> u64 {
    let counts = of.iter().flatten().map(|a| a.count() as u64);
    NODE_COST + READ_COST * counts.sum::<u64>()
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

/// A model's mip chains, by image and by whether its alpha counts, and the room they hold.
struct Textures {
    chains: HashMap<(usize, bool), Vec<MipLevel>>,
    _room: Option<Room>,
}

/// A picture a base colour uses: where it lies encoded, and its size and bytes a texel.
struct Picture<'a> {
    index: usize,
    encoded: &'a [u8],
    format: image::ImageFormat,
    size: (usize, usize),
    stride: usize,
    /// Whether a chain is wanted without and with its alpha.
    wanted: [bool; 2],
}

fn decoder<'a>(
    encoded: &'a [u8],
    format: image::ImageFormat,
) -> Result<impl image::ImageDecoder + 'a, String> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(encoded), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(TEXTURE_ROOM);
    reader.limits(limits);
    reader
        .into_decoder()
        .map_err(|_| "glTF image cannot be read".to_string())
}

/// The mip chains of the pictures base colours use, each built once. Sizes and kinds come from
/// the headers first: a picture the shading cannot use is not decoded.
fn textures(
    document: &gltf::Document,
    buffers: &[gltf::buffer::Data],
    work: &Work,
) -> Result<Textures, String> {
    use image::ImageDecoder;
    let mut wanted: HashMap<usize, [bool; 2]> = HashMap::new();
    for m in document.materials() {
        work.spend(NODE_COST)?;
        if let Some(t) = m.pbr_metallic_roughness().base_color_texture() {
            let alpha = m.alpha_mode() != gltf::material::AlphaMode::Opaque;
            wanted.entry(t.texture().source().index()).or_default()[usize::from(alpha)] = true;
        }
    }
    if wanted.len() > MAX_TEXTURES {
        return Err(format!("it has more than {MAX_TEXTURES} textures"));
    }
    let unread = || "glTF image cannot be read".to_string();
    let mut pictures: Vec<Picture> = Vec::new();
    let (mut largest, mut chains) = (0u64, 0u64);
    for image in document.images() {
        let Some(&wanted) = wanted.get(&image.index()) else {
            continue;
        };
        let gltf::image::Source::View { view, mime_type } = image.source() else {
            return Err(unread());
        };
        let format = match mime_type {
            "image/png" => image::ImageFormat::Png,
            "image/jpeg" => image::ImageFormat::Jpeg,
            _ => return Err(unread()),
        };
        let encoded = buffers
            .get(view.buffer().index())
            .and_then(|b| b.get(view.offset()..view.offset().checked_add(view.length())?))
            .ok_or_else(unread)?;
        let header = decoder(encoded, format)?;
        let (w, h) = header.dimensions();
        let stride = match header.color_type() {
            image::ColorType::Rgb8 => 3,
            image::ColorType::Rgba8 => 4,
            _ => continue,
        };
        if w == 0 || h == 0 {
            continue;
        }
        let (w, h) = (w as usize, h as usize);
        let texels = (w as u64).saturating_mul(h as u64);
        let variants = wanted.iter().filter(|&&v| v).count() as u64;
        work.spend(texels.saturating_mul(READ_COST * (1 + variants)))?;
        largest = largest.max(texels.saturating_mul(stride as u64));
        chains += chain_bytes(w, h) * variants;
        pictures.push(Picture {
            index: image.index(),
            encoded,
            format,
            size: (w, h),
            stride,
            wanted,
        });
    }
    // One picture is decoded at a time, beside the chains made so far.
    let room = match pictures.is_empty() {
        true => None,
        false => {
            Some(Room::take(largest.saturating_add(chains)).ok_or("its textures are too large")?)
        }
    };
    let mut out = HashMap::new();
    for p in pictures {
        let decoded = image::DynamicImage::from_decoder(decoder(p.encoded, p.format)?)
            .map_err(|_| unread())?;
        let pixels = decoded.into_bytes();
        let (w, h) = p.size;
        if pixels.len() < w * h * p.stride {
            continue;
        }
        for alpha in [false, true] {
            if p.wanted[usize::from(alpha)] {
                out.insert((p.index, alpha), mip_chain(&pixels, w, h, p.stride, alpha));
            }
        }
    }
    Ok(Textures {
        chains: out,
        _room: room,
    })
}

/// The order a primitive's corners are drawn in; `None` when it names indices that cannot be read.
fn corner_order<'a, 's, F>(
    primitive: &gltf::Primitive<'a>,
    reader: &gltf::mesh::Reader<'a, 's, F>,
    corners: usize,
) -> Option<Vec<u32>>
where
    F: Clone + Fn(gltf::Buffer<'a>) -> Option<&'s [u8]>,
{
    match (primitive.indices(), reader.read_indices()) {
        (_, Some(indices)) => Some(indices.into_u32().collect()),
        (Some(_), None) => None,
        (None, None) => Some((0..corners as u32).collect()),
    }
}

/// Every triangle of a .glb in the model's own space, node transforms applied.
pub fn glb_triangles(glb_bytes: &[u8], work: &Work) -> Result<Vec<[[f32; 3]; 3]>, String> {
    let (document, buffers) = open(glb_bytes)?;
    let mut out = Vec::new();
    for (mesh, world) in drawn_meshes(&document, work)? {
        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                work.spend(NODE_COST)?;
                continue;
            }
            let corners = primitive.get(&gltf::Semantic::Positions);
            work.spend(read_cost(&[corners, primitive.indices()]))?;
            let reader = primitive.reader(|b| Some(&buffers[b.index()]));
            let Some(positions) = reader.read_positions() else {
                continue;
            };
            let positions: Vec<[f32; 3]> = positions.map(|p| transform_point(&world, p)).collect();
            let Some(indices) = corner_order(&primitive, &reader, positions.len()) else {
                continue;
            };
            for &[a, b, c] in indices.as_chunks::<3>().0 {
                let at = |i: u32| positions.get(i as usize).copied();
                if let (Some(a), Some(b), Some(c)) = (at(a), at(b), at(c)) {
                    out.push([a, b, c]);
                }
            }
        }
    }
    Ok(out)
}

/// World-space bbox of all triangle vertices in a .glb.
pub fn glb_model_bbox(glb_bytes: &[u8], work: &Work) -> Result<([f32; 3], [f32; 3]), String> {
    let (document, buffers) = open(glb_bytes)?;
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut any = false;
    for (mesh, world) in drawn_meshes(&document, work)? {
        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                work.spend(NODE_COST)?;
                continue;
            }
            work.spend(read_cost(&[primitive.get(&gltf::Semantic::Positions)]))?;
            let reader = primitive.reader(|b| Some(&buffers[b.index()]));
            let Some(positions) = reader.read_positions() else {
                continue;
            };
            for v in positions {
                let p = transform_point(&world, v);
                for i in 0..3 {
                    if p[i].is_finite() {
                        if p[i] < min[i] {
                            min[i] = p[i];
                        }
                        if p[i] > max[i] {
                            max[i] = p[i];
                        }
                        any = true;
                    }
                }
            }
        }
    }
    if !any {
        return Err("glTF has no finite vertices".into());
    }
    Ok((min, max))
}

/// Voxelizes a .glb model and returns each occupied voxel with its chosen Minecraft block.
pub fn voxelize_glb(
    glb_bytes: &[u8],
    transform: WorldTransform,
    work: &Work,
) -> Result<Vec<([i32; 3], Block)>, String> {
    Ok(voxelize_glb_paint(glb_bytes, transform, work)?
        .into_iter()
        .map(|(pos, paint)| (pos, paint.block_with(closest_block)))
        .collect())
}

/// Coverage each material leaves in a voxel, by voxel and glTF material index.
type MaterialVotes = HashMap<([i32; 3], u32), f32>;

/// Every voxel any triangle touches, with its shading samples; with `votes`, also how much of
/// each voxel every material covers.
fn accumulate_glb(
    glb_bytes: &[u8],
    transform: WorldTransform,
    votes: Option<&RefCell<MaterialVotes>>,
    work: &Work,
) -> Result<HashMap<[i32; 3], VoxelAccum>, String> {
    let (document, buffers) = open(glb_bytes)?;
    let meshes = drawn_meshes(&document, work)?;
    let textures = textures(&document, &buffers, work)?;
    let (transform, origin) = transform.framed();

    let accum: RefCell<HashMap<[i32; 3], VoxelAccum>> = RefCell::new(HashMap::new());
    // The last triangle to reach each cell, so a triangle shades a cell once.
    let mut visits: DdaVoxelizer<u32> = DdaVoxelizer::new();
    let mut tri_id: u32 = 0;

    for (mesh, world) in meshes {
        for primitive in mesh.primitives() {
            work.spend(NODE_COST)?;
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }

            let mat = primitive.material();
            let mat_index = mat.index().map_or(u32::MAX, |i| i as u32);
            let pbr = mat.pbr_metallic_roughness();
            let factor = pbr.base_color_factor();
            let tex_info = pbr.base_color_texture();
            let cutoff = match mat.alpha_mode() {
                gltf::material::AlphaMode::Opaque => None,
                gltf::material::AlphaMode::Mask => Some(mat.alpha_cutoff().unwrap_or(0.5)),
                gltf::material::AlphaMode::Blend => Some(BLEND_CUTOFF),
            };
            // The chain is the picture's, the sampler comes with the glTF texture.
            let texture = tex_info.as_ref().and_then(|info| {
                let tex = info.texture();
                let sampler = tex.sampler();
                let levels = textures
                    .chains
                    .get(&(tex.source().index(), cutoff.is_some()))?;
                Some(MipTexture {
                    levels,
                    wrap: [sampler.wrap_s(), sampler.wrap_t()],
                })
            });
            let material = Material {
                factor,
                texture,
                tex_coord: tex_info.as_ref().map_or(0, |i| i.tex_coord()),
                cutoff,
                uncolored: texture.is_none() && is_default_white(factor),
            };

            let uv_set = gltf::Semantic::TexCoords(material.tex_coord);
            work.spend(read_cost(&[
                primitive.get(&gltf::Semantic::Positions),
                primitive.indices(),
                primitive.get(&gltf::Semantic::Colors(0)),
                texture.and_then(|_| primitive.get(&uv_set)),
            ]))?;
            let reader = primitive.reader(|b| Some(&buffers[b.index()]));
            let Some(positions) = reader.read_positions() else {
                continue;
            };
            let positions: Vec<[f32; 3]> = positions.collect();
            let Some(indices) = corner_order(&primitive, &reader, positions.len()) else {
                continue;
            };
            // Taken as authored: 3D Builder, which made the stadium, writes them as sRGB.
            let vertex_colors: Option<Vec<[f32; 4]>> =
                reader.read_colors(0).map(|c| c.into_rgba_f32().collect());
            let uvs: Option<Vec<[f32; 2]>> = material.texture.and_then(|_| {
                reader
                    .read_tex_coords(material.tex_coord)
                    .map(|t| t.into_f32().collect())
            });

            for &[a0, b0, c0] in indices.as_chunks::<3>().0 {
                let (ia, ib, ic) = (a0 as usize, b0 as usize, c0 as usize);
                if ia.max(ib).max(ic) >= positions.len() {
                    continue;
                }
                let wa = transform.apply(transform_point(&world, positions[ia]));
                let wb = transform.apply(transform_point(&world, positions[ib]));
                let wc = transform.apply(transform_point(&world, positions[ic]));
                if !drawable(&wa, &wb, &wc) {
                    continue;
                }

                let vcol = vertex_colors.as_ref().and_then(|vc| {
                    let (a, b, c) = (vc.get(ia)?, vc.get(ib)?, vc.get(ic)?);
                    Some([0, 1, 2, 3].map(|i| (a[i] + b[i] + c[i]) / 3.0))
                });
                let tri_uv = uvs
                    .as_ref()
                    .and_then(|t| Some([*t.get(ia)?, *t.get(ib)?, *t.get(ic)?]));
                let tri = levelled([wa, wb, wc]);
                let texels_per_voxel = match (material.texture, tri_uv) {
                    (Some(tex), Some(uv)) => texel_density(tex.size(), &uv, tri),
                    _ => 1.0,
                };
                // Only a textured triangle needs its frame; untextured ones
                // are one colour throughout.
                let frame = tri_uv.and(TriFrame::new(&tri));
                let a_cell = CELL_COST * if frame.is_some() { TEXTURED } else { 1 };
                work.spend(a_cell.saturating_mul(cells_of(&tri)))?;
                // The DDA picks the cells; its weights drift on diagonal
                // lines, so each cell is shaded from its own footprint.
                tri_id = tri_id.wrapping_add(1);
                let id = tri_id;
                let shade = |prev: Option<&u32>, cell: [i32; 3], _: [f32; 3]| {
                    #[cfg(test)]
                    tests::step();
                    if prev == Some(&id) {
                        return id;
                    }
                    let s = match &frame {
                        Some(frame) => shade_footprint(
                            &material,
                            frame,
                            tri_uv.as_ref(),
                            texels_per_voxel,
                            vcol,
                            cell,
                        ),
                        None => shade_sample(
                            &material,
                            tri_uv.as_ref(),
                            texels_per_voxel,
                            vcol,
                            [1.0 / 3.0; 3],
                        ),
                    }
                    .of_triangle();
                    let cell = out_of_frame(cell, origin);
                    if let Some(votes) = votes {
                        *votes.borrow_mut().entry((cell, mat_index)).or_default() += s.coverage;
                    }
                    accum
                        .borrow_mut()
                        .entry(cell)
                        .and_modify(|a| *a = a.add(&s))
                        .or_insert_with(|| {
                            // Seen once the triangle is drawn: the voxelizer cannot be stopped.
                            let _ = work.spend(VOXEL_COST);
                            s
                        });
                    id
                };
                visits.add_triangle(&tri, &shade);
                work.spend(0)?;
            }
        }
    }

    Ok(accum.into_inner())
}

/// Voxelizes a .glb model, leaving the block choice to the caller. Textures are
/// sampled per voxel, so alpha-cut lattices and decals stay open and keep their
/// own colours rather than one average per material.
pub fn voxelize_glb_paint(
    glb_bytes: &[u8],
    transform: WorldTransform,
    work: &Work,
) -> Result<Vec<([i32; 3], VoxelPaint)>, String> {
    let accum = accumulate_glb(glb_bytes, transform, None, work)?;
    let kept = kept_voxels(&accum);
    let mut out = Vec::with_capacity(kept.len());
    for pos in kept {
        let acc = &accum[&pos];
        // Votes among the samples that are there, not the see-through ones.
        let n = acc.coverage.max(1e-6);
        let paint = if acc.glass * 2.0 >= n {
            VoxelPaint::Glass
        } else if acc.weight <= 0.0 || acc.uncolored * 2.0 > n {
            VoxelPaint::Uncolored
        } else {
            let c = acc
                .rgb
                .map(|v| ((v / acc.weight).clamp(0.0, 1.0) * 255.0).round() as u8);
            VoxelPaint::Rgb((c[0], c[1], c[2]))
        };
        out.push((pos, paint));
    }
    Ok(out)
}

/// A glTF material as authored: its name and base colour factor scaled to bytes as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct GlbMaterial {
    pub name: Option<String>,
    pub factor: (u8, u8, u8),
}

/// The voxels `voxelize_glb_paint` keeps, each with the coverage every material leaves in it
/// (indices into the returned materials; `u32::MAX` for a primitive without one).
#[allow(clippy::type_complexity)]
pub fn voxelize_glb_materials(
    glb_bytes: &[u8],
    transform: WorldTransform,
    work: &Work,
) -> Result<(Vec<([i32; 3], Vec<(u32, f32)>)>, Vec<GlbMaterial>), String> {
    let votes = RefCell::new(MaterialVotes::new());
    let accum = accumulate_glb(glb_bytes, transform, Some(&votes), work)?;
    let mut by_cell: HashMap<[i32; 3], Vec<(u32, f32)>> = HashMap::new();
    for ((cell, material), share) in votes.into_inner() {
        by_cell.entry(cell).or_default().push((material, share));
    }
    let mut kept: Vec<[i32; 3]> = kept_voxels(&accum).into_iter().collect();
    kept.sort_unstable();
    let voxels = kept
        .into_iter()
        .map(|p| {
            let mut shares = by_cell.remove(&p).unwrap_or_default();
            shares.sort_unstable_by_key(|&(material, _)| material);
            (p, shares)
        })
        .collect();
    let gltf = gltf::Gltf::from_slice(glb_bytes).map_err(|e| format!("glTF parse: {e}"))?;
    let materials = gltf
        .materials()
        .map(|m| {
            let f = m.pbr_metallic_roughness().base_color_factor();
            // Read as sRGB, not linear: catalogue files store sRGB bytes over 255 (lm_black 53,53,60).
            let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
            GlbMaterial {
                name: m.name().map(str::to_string),
                factor: (byte(f[0]), byte(f[1]), byte(f[2])),
            }
        })
        .collect();
    Ok((voxels, materials))
}

/// Base-level texels per world block across a triangle.
fn texel_density(size: (f32, f32), uv: &[[f32; 2]; 3], p: [[f32; 3]; 3]) -> f32 {
    let (du1, dv1) = (
        (uv[1][0] - uv[0][0]) * size.0,
        (uv[1][1] - uv[0][1]) * size.1,
    );
    let (du2, dv2) = (
        (uv[2][0] - uv[0][0]) * size.0,
        (uv[2][1] - uv[0][1]) * size.1,
    );
    let uv_area = (du1 * dv2 - du2 * dv1).abs();
    let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
    let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
    let cx = e1[1] * e2[2] - e1[2] * e2[1];
    let cy = e1[2] * e2[0] - e1[0] * e2[2];
    let cz = e1[0] * e2[1] - e1[1] * e2[0];
    let world_area = (cx * cx + cy * cy + cz * cz).sqrt();
    if world_area <= 1e-6 || !uv_area.is_finite() {
        return 1.0;
    }
    (uv_area / world_area).sqrt()
}

/// Share of a voxel's samples that count as solid, 0.5 at the material cutoff.
fn coverage_of(acc: &VoxelAccum) -> f32 {
    acc.occupancy
}

/// Touched voxels that become blocks. Half covered is solid. A strip thinner
/// than a block that straddles two cells on one layer goes to the stronger
/// cell, so girders stay unbroken; partial voxels left with no neighbour are
/// dropped as speckle.
fn kept_voxels(accum: &HashMap<[i32; 3], VoxelAccum>) -> HashSet<[i32; 3]> {
    let cov = |p: &[i32; 3]| accum.get(p).map(coverage_of);
    let rescued = |p: [i32; 3], c: f32| {
        let mut best = 0.0f32;
        for (dx, dz) in LAYER_NEIGHBOURS {
            let q = [p[0] + dx, p[1], p[2] + dz];
            let Some(cq) = cov(&q).filter(|&cq| cq < 0.5) else {
                continue;
            };
            if cq > c || (cq == c && q < p) {
                return false;
            }
            best = best.max(cq);
        }
        c + best >= 0.5
    };
    let kept: HashSet<[i32; 3]> = accum
        .iter()
        .filter(|(&p, acc)| {
            let c = coverage_of(acc);
            c >= 0.5 || (c >= RESCUE_MIN && rescued(p, c))
        })
        .map(|(&p, _)| p)
        .collect();
    let lone = |p: &[i32; 3]| {
        cov(p).is_some_and(|c| c < 0.999)
            && !(-1..=1).any(|dx| {
                (-1..=1).any(|dy| {
                    (-1..=1).any(|dz| {
                        (dx, dy, dz) != (0, 0, 0)
                            && kept.contains(&[p[0] + dx, p[1] + dy, p[2] + dz])
                    })
                })
            })
    };
    let specks: Vec<[i32; 3]> = kept.iter().filter(|p| lone(p)).copied().collect();
    let mut kept = kept;
    for p in specks {
        kept.remove(&p);
    }
    kept
}

/// Partly covered voxels below this never come back as part of a strip.
const RESCUE_MIN: f32 = 0.25;
const LAYER_NEIGHBOURS: [(i32, i32); 8] = [
    (-1, -1),
    (-1, 0),
    (-1, 1),
    (0, -1),
    (0, 1),
    (1, -1),
    (1, 0),
    (1, 1),
];

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn unit3(a: [f32; 3]) -> Option<[f32; 3]> {
    let len = dot3(a, a).sqrt();
    (len > 1e-9 && len.is_finite()).then(|| a.map(|v| v / len))
}

/// A triangle's plane: an in-plane basis and exact barycentrics.
struct TriFrame {
    p0: [f32; 3],
    e1: [f32; 3],
    e2: [f32; 3],
    /// Unnormalised normal over its squared length, for barycentrics.
    n_scaled: [f32; 3],
    n: [f32; 3],
    u: [f32; 3],
    v: [f32; 3],
}

impl TriFrame {
    /// None only for a triangle with no area at all. Barycentrics come from
    /// cross products: the Gram determinant cancels to zero in f32 on slivers.
    fn new(t: &[[f32; 3]; 3]) -> Option<Self> {
        let e1 = sub3(t[1], t[0]);
        let e2 = sub3(t[2], t[0]);
        let normal = cross3(e1, e2);
        let len2 = dot3(normal, normal);
        if !(len2 > 0.0 && len2.is_finite()) {
            return None;
        }
        let n = unit3(normal)?;
        let u = unit3(e1)?;
        Some(Self {
            p0: t[0],
            e1,
            e2,
            n_scaled: normal.map(|c| c / len2),
            n,
            u,
            v: cross3(n, u),
        })
    }

    fn barycentric(&self, p: [f32; 3]) -> [f32; 3] {
        let d = sub3(p, self.p0);
        let b1 = dot3(cross3(d, self.e2), self.n_scaled);
        let b2 = dot3(cross3(self.e1, d), self.n_scaled);
        [1.0 - b1 - b2, b1, b2]
    }
}

/// Shades the part of a triangle inside one voxel from a grid of samples, so a
/// thin opaque strip counts by the area it covers rather than by luck of one
/// sample point.
fn shade_footprint(
    mat: &Material,
    frame: &TriFrame,
    uv: Option<&[[f32; 2]; 3]>,
    texels_per_voxel: f32,
    vcol: Option<[f32; 4]>,
    cell: [i32; 3],
) -> VoxelAccum {
    let c = cell.map(|v| v as f32);
    let off = dot3(sub3(c, frame.p0), frame.n);
    let q = [0, 1, 2].map(|i| c[i] - frame.n[i] * off);
    let step = FOOTPRINT_SPAN / FOOTPRINT_STEPS as f32;
    let texels = texels_per_voxel * step;
    let mut acc: Option<VoxelAccum> = None;
    for i in 0..FOOTPRINT_STEPS {
        let s = (i as f32 + 0.5) * step - FOOTPRINT_SPAN / 2.0;
        for j in 0..FOOTPRINT_STEPS {
            let t = (j as f32 + 0.5) * step - FOOTPRINT_SPAN / 2.0;
            let p = [0, 1, 2].map(|k| q[k] + frame.u[k] * s + frame.v[k] * t);
            if (0..3).any(|k| (p[k] - c[k]).abs() > 0.5) {
                continue;
            }
            let w = frame.barycentric(p);
            if w.iter().any(|&x| x < -1e-4) {
                continue;
            }
            let sample = shade_sample(mat, uv, texels, vcol, w);
            acc = Some(acc.map_or(sample, |a| a.add(&sample)));
        }
    }
    // A sliver between the samples still gets one, at its nearest point.
    acc.unwrap_or_else(|| {
        let w = frame.barycentric(q).map(|x| x.max(0.0));
        let sum = (w[0] + w[1] + w[2]).max(1e-6);
        shade_sample(mat, uv, texels_per_voxel, vcol, w.map(|x| x / sum))
    })
}

/// One sample at barycentric weights `w`, colour in sRGB.
fn shade_sample(
    mat: &Material,
    uv: Option<&[[f32; 2]; 3]>,
    texels_per_voxel: f32,
    vcol: Option<[f32; 4]>,
    w: [f32; 3],
) -> VoxelAccum {
    let mut lin = [mat.factor[0], mat.factor[1], mat.factor[2]];
    let mut alpha = mat.factor[3];
    if let (Some(tex), Some(uv)) = (mat.texture, uv) {
        let p = [0, 1].map(|i| uv[0][i] * w[0] + uv[1][i] * w[1] + uv[2][i] * w[2]);
        let t = tex.sample(p, texels_per_voxel);
        if t[3] > 1e-4 {
            for i in 0..3 {
                lin[i] *= t[i] / t[3];
            }
        }
        alpha *= t[3];
    }
    let mut rgb = lin.map(linear_to_srgb);
    if let Some(vc) = vcol {
        for i in 0..3 {
            rgb[i] *= vc[i];
        }
        alpha *= vc[3];
    }
    let coverage = match mat.cutoff {
        None => 1.0,
        Some(cut) => (alpha / (2.0 * cut.max(1e-3))).min(1.0),
    };
    let uncolored = mat.uncolored && vcol.is_none();
    let weight = if uncolored { 0.0 } else { coverage };
    VoxelAccum {
        rgb: rgb.map(|c| c * weight),
        weight,
        coverage,
        samples: 1,
        occupancy: 0.0,
        glass: if is_glass_sentinel(rgb) {
            coverage
        } else {
            0.0
        },
        uncolored: if uncolored { coverage } else { 0.0 },
    }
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

/// What a cell of a solid model costs, which is neither shaded nor judged.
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
pub(crate) fn numbers() -> String {
    let cover = (BLEND_CUTOFF, FOOTPRINT_STEPS, FOOTPRINT_SPAN, RESCUE_MIN);
    let file = (MAX_TRIANGLES, MAX_NODES, MAX_DOCUMENT, MAX_TEXTURES);
    let draw = (CELL_COST, TEXTURED, VOXEL_COST, SOLID_CELL_COST);
    let work = (WORK, NODE_COST, READ_COST, draw, TEXTURE_ROOM);
    format!("{:?}", (LEVEL_SHARE, cover, MAX_TEXTURE_SIDE, file, work))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_identity() -> WorldTransform {
        WorldTransform::new(0.0, 1.0, [0.0, 0.0, 0.0], 1.0, 0.0, 0.0, 0.0, 0.0)
    }

    /// A .glb of `doc` and its binary part.
    fn pack(doc: serde_json::Value, bin: &[u8]) -> Vec<u8> {
        let mut json = serde_json::to_vec(&doc).unwrap();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut bin = bin.to_vec();
        bin.resize(bin.len().next_multiple_of(4), 0);
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend((28 + json.len() as u32 + bin.len() as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(0x4E4F_534Au32.to_le_bytes());
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(0x004E_4942u32.to_le_bytes());
        out.extend(bin);
        out
    }

    /// One triangle drawn by `nodes`, with `more` fields beside them.
    fn one_triangle(nodes: serde_json::Value, more: serde_json::Value) -> Vec<u8> {
        let corners: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
        let bin: Vec<u8> = corners
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let mut doc = serde_json::json!({"asset": {"version": "2.0"}, "scene": 0,
            "scenes": [{"nodes": [0]}], "nodes": nodes,
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
            "buffers": [{"byteLength": bin.len()}],
            "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": bin.len()}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0, 0, 0], "max": [4, 4, 0]}]});
        for (k, v) in more.as_object().unwrap() {
            doc[k] = v.clone();
        }
        pack(doc, &bin)
    }

    fn all_refuse(glb: &[u8], why: &str) {
        let said = [
            glb_triangles(glb, &Work::new()).err(),
            glb_model_bbox(glb, &Work::new()).err(),
            voxelize_glb_materials(glb, make_identity(), &Work::new()).err(),
        ];
        for e in said {
            assert!(e.as_deref().is_some_and(|e| e.contains(why)), "{e:?}");
        }
    }

    #[test]
    fn a_file_whose_nodes_loop_or_fan_out_is_refused() {
        let sound = one_triangle(serde_json::json!([{"mesh": 0}]), serde_json::json!({}));
        assert_eq!(glb_triangles(&sound, &Work::new()).unwrap().len(), 1);
        let own_child = one_triangle(
            serde_json::json!([{"mesh": 0, "children": [0]}]),
            serde_json::json!({}),
        );
        all_refuse(&own_child, "nodes");
        // Two nodes that each list both: the walk doubles at every step.
        let both = serde_json::json!([{"mesh": 0, "children": [0, 1]}, {"children": [0, 1]}]);
        all_refuse(&one_triangle(both, serde_json::json!({})), "nodes");
    }

    #[test]
    fn an_accessor_that_names_more_than_the_file_holds_is_refused() {
        // Sparse over no buffer view: it reads as two thousand million zeros.
        let zeros = serde_json::json!({"accessors": [{"componentType": 5126,
            "count": 2_000_000_000u32, "type": "VEC3", "min": [0, 0, 0], "max": [0, 0, 0],
            "sparse": {"count": 1, "indices": {"bufferView": 0, "componentType": 5125},
                "values": {"bufferView": 0}}}]});
        all_refuse(
            &one_triangle(serde_json::json!([{"mesh": 0}]), zeros),
            "more data",
        );
    }

    #[test]
    fn a_primitive_whose_indices_cannot_be_read_is_skipped() {
        let nodes = || serde_json::json!([{"mesh": 0}]);
        // Six corners, and an index accessor of more indices than its buffer view holds.
        let six = |indices: bool| {
            let mut glb = serde_json::json!({
                "accessors": [{"bufferView": 0, "componentType": 5126, "count": 6, "type": "VEC3",
                    "min": [0, 0, 0], "max": [4, 4, 0]},
                    {"bufferView": 0, "componentType": 5125, "count": 30, "type": "SCALAR"}],
                "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}]});
            if indices {
                glb["meshes"][0]["primitives"][0]["indices"] = 1.into();
            }
            let corners: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0]];
            let bin: Vec<u8> = (corners.iter().chain(&corners).flatten())
                .flat_map(|v| v.to_le_bytes())
                .collect();
            glb["buffers"] = serde_json::json!([{"byteLength": bin.len()}]);
            glb["bufferViews"] =
                serde_json::json!([{"buffer": 0, "byteOffset": 0, "byteLength": bin.len()}]);
            let mut doc = serde_json::json!({"asset": {"version": "2.0"}, "scene": 0,
                "scenes": [{"nodes": [0]}], "nodes": nodes()});
            for (k, v) in glb.as_object().unwrap() {
                doc[k] = v.clone();
            }
            pack(doc, &bin)
        };
        assert_eq!(glb_triangles(&six(false), &Work::new()).unwrap().len(), 2);
        assert_eq!(glb_triangles(&six(true), &Work::new()).unwrap().len(), 0);
        let drawn = |glb: &[u8]| voxelize_glb_materials(glb, make_identity(), &Work::new());
        assert!(!drawn(&six(false)).unwrap().0.is_empty());
        assert!(drawn(&six(true)).unwrap().0.is_empty());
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
                voxelize_solid_triangles(&wall, at(x, z), STONE_BRICKS, &Work::new())
                    .unwrap()
                    .into_iter()
                    .map(|(p, _)| [p[0] - x as i32, p[1], p[2] - z as i32])
                    .collect();
            cells.sort_unstable();
            cells
        };
        let glb = one_triangle(serde_json::json!([{"mesh": 0}]), serde_json::json!({}));
        let shell = |x: f32, z: f32| {
            let (cells, _) = voxelize_glb_materials(&glb, at(x, z), &Work::new()).unwrap();
            let moved = cells.into_iter();
            moved
                .map(|(p, v)| ([p[0] - x as i32, p[1], p[2] - z as i32], v))
                .collect::<Vec<_>>()
        };
        let (near, near_shell) = (solid(0.0, 0.0), shell(0.0, 0.0));
        assert!(near.len() > 50 && !near_shell.is_empty());
        // Up to a million blocks out a model is drawn where it stands; beyond, about its own cell.
        for far in [30_000_000.0, 16_777_218.0, 1_048_576.0] {
            assert_eq!(solid(far, -far), near, "{far}");
            assert_eq!(shell(-far, far), near_shell, "{far}");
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
        assert!(column_crossings(&long, &Work::new()).is_err());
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
        // A corner no triangle uses does not lengthen the model.
        let stray = {
            let corners: [[f32; 3]; 4] = [[0.0; 3], [4.0, 0.0, 0.0], [0.0, 4.0, 0.0], [1.0e30; 3]];
            let mut bin: Vec<u8> = corners
                .iter()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            bin.extend([0u32, 1, 2].iter().flat_map(|i| i.to_le_bytes()));
            let doc = serde_json::json!({"asset": {"version": "2.0"}, "scene": 0,
                "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
                "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
                "buffers": [{"byteLength": bin.len()}],
                "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": 48},
                    {"buffer": 0, "byteOffset": 48, "byteLength": 12}],
                "accessors": [{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
                    "min": [0, 0, 0], "max": [1e30, 1e30, 1e30]},
                    {"bufferView": 1, "componentType": 5125, "count": 3, "type": "SCALAR"}]});
            pack(doc, &bin)
        };
        assert_eq!(glb_model_bbox(&stray, &Work::new()).unwrap().1[0], 1.0e30);
        let budget = work_as_placed(&stray, &make_identity(), 1.0).unwrap();
        assert_eq!(budget.left(), WORK);
        let enlarged = WorldTransform::new(0.0, 256.0, [0.0; 3], 1.0, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(
            work_as_placed(&stray, &enlarged, 1.0).unwrap().left(),
            16 * WORK
        );
    }

    #[test]
    fn a_model_of_too_many_triangles_is_refused() {
        // 1,000 triangles drawn by 2,001 nodes.
        let bin: Vec<u8> = [0.0f32; 9].iter().flat_map(|v| v.to_le_bytes()).collect();
        let children: Vec<usize> = (1..=MAX_TRIANGLES / 1000 + 1).collect();
        let mut nodes = vec![serde_json::json!({"children": children})];
        nodes.extend(children.iter().map(|_| serde_json::json!({"mesh": 0})));
        let doc = serde_json::json!({"asset": {"version": "2.0"}, "scene": 0,
            "scenes": [{"nodes": [0]}], "nodes": nodes,
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0}, "indices": 1}]}],
            "buffers": [{"byteLength": bin.len() + 3000}],
            "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": bin.len()},
                {"buffer": 0, "byteOffset": bin.len(), "byteLength": 3000}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
                "min": [0, 0, 0], "max": [0, 0, 0]},
                {"bufferView": 1, "componentType": 5121, "count": 3000, "type": "SCALAR"}]});
        let mut data = bin;
        data.resize(data.len() + 3000, 0);
        all_refuse(&pack(doc, &data), "triangles");
    }

    fn png(side: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(side, side)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// `picture` with another size written into its header.
    fn claiming(mut picture: Vec<u8>, side: u32) -> Vec<u8> {
        picture[16..20].copy_from_slice(&side.to_be_bytes());
        picture[20..24].copy_from_slice(&side.to_be_bytes());
        let mut crc = u32::MAX;
        for &byte in &picture[12..29] {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        picture[29..33].copy_from_slice(&(!crc).to_be_bytes());
        picture
    }

    /// A square of `side` metres at y 0, drawn `times` over by each of `nodes` nodes under
    /// `materials` of one `picture` each, with `spare` corners no triangle uses and `idle`
    /// primitives of two corners.
    fn sheet(
        side: f32,
        times: usize,
        nodes: usize,
        spare: usize,
        idle: usize,
        picture: Option<(&[u8], usize)>,
    ) -> Vec<u8> {
        let corners = [
            [0.0, 0.0, 0.0],
            [side, 0.0, 0.0],
            [side, 0.0, side],
            [0.0, 0.0, side],
        ];
        let uvs = [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let mut bin: Vec<u8> = Vec::new();
        bin.extend(corners.iter().flatten().flat_map(|v: &f32| v.to_le_bytes()));
        bin.resize(bin.len() + 12 * spare, 0);
        let at_uvs = bin.len();
        bin.extend(uvs.iter().flatten().flat_map(|v| v.to_le_bytes()));
        bin.resize(bin.len() + 8 * spare, 0);
        let at_indices = bin.len();
        bin.extend([0u8, 2, 1, 0, 3, 2].iter().cycle().take(6 * times));
        bin.resize(bin.len().next_multiple_of(4), 0);
        let at_picture = bin.len();
        let (encoded, materials) = picture.unwrap_or((&[], 0));
        bin.extend(encoded);
        let n = 4 + spare;
        let mut drawn = serde_json::json!({"attributes": {"POSITION": 0, "TEXCOORD_0": 1},
            "indices": 2});
        if materials > 0 {
            drawn["material"] = 0.into();
        }
        let mut primitives = vec![drawn];
        primitives.resize(1 + idle, serde_json::json!({"attributes": {"POSITION": 3}}));
        let each =
            |f: &dyn Fn(usize) -> serde_json::Value| (0..materials).map(f).collect::<Vec<_>>();
        let mut views = vec![
            serde_json::json!({"buffer": 0, "byteOffset": 0, "byteLength": at_uvs}),
            serde_json::json!({"buffer": 0, "byteOffset": at_uvs,
                "byteLength": at_indices - at_uvs}),
            serde_json::json!({"buffer": 0, "byteOffset": at_indices, "byteLength": 6 * times}),
        ];
        if !encoded.is_empty() {
            views.push(serde_json::json!({"buffer": 0, "byteOffset": at_picture,
                "byteLength": encoded.len()}));
        }
        let children: Vec<usize> = (1..=nodes).collect();
        let mut tree = vec![serde_json::json!({"children": children})];
        tree.resize(1 + nodes, serde_json::json!({"mesh": 0}));
        let doc = serde_json::json!({"asset": {"version": "2.0"}, "scene": 0,
            "scenes": [{"nodes": [0]}], "nodes": tree,
            "meshes": [{"primitives": primitives}],
            "materials": each(&|i| serde_json::json!({"pbrMetallicRoughness":
                {"baseColorTexture": {"index": i}}})),
            "textures": each(&|i| serde_json::json!({"source": i})),
            "images": each(&|_| serde_json::json!({"bufferView": 3, "mimeType": "image/png"})),
            "buffers": [{"byteLength": bin.len()}],
            "bufferViews": views,
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": n, "type": "VEC3",
                    "min": [0, 0, 0], "max": [side, 0, side]},
                {"bufferView": 1, "componentType": 5126, "count": n, "type": "VEC2"},
                {"bufferView": 2, "componentType": 5121, "count": 6 * times, "type": "SCALAR"},
                {"bufferView": 0, "componentType": 5126, "count": 2, "type": "VEC3",
                    "min": [0, 0, 0], "max": [side, 0, side]}]});
        pack(doc, &bin)
    }

    fn convert(glb: &[u8], work: &Work) -> Result<usize, String> {
        voxelize_glb_materials(glb, make_identity(), work).map(|v| v.0.len())
    }

    #[test]
    fn textures_are_decoded_only_when_used_and_only_within_bounds() {
        let small = png(4);
        let textured = |picture: &[u8], n: usize| sheet(4.0, 1, 1, 0, 0, Some((picture, n)));
        assert_eq!(convert(&textured(&small, 2), &Work::new()), Ok(25));
        let many = convert(&textured(&small, MAX_TEXTURES + 1), &Work::new());
        assert!(many.unwrap_err().contains("textures"));
        // A picture that says it is larger than the process's room is refused by its header.
        let huge = claiming(small.clone(), 9000);
        let heavy = convert(&textured(&huge, 1), &Work::new());
        assert!(heavy.unwrap_err().contains("too large"));
        // Sixteen bits a channel the shading cannot use: such a picture is not decoded at all.
        let mut deep = std::io::Cursor::new(Vec::new());
        image::ImageBuffer::<image::Rgba<u16>, Vec<u16>>::new(4, 4)
            .write_to(&mut deep, image::ImageFormat::Png)
            .unwrap();
        let deep = claiming(deep.into_inner(), 9000);
        assert_eq!(convert(&textured(&deep, 1), &Work::new()), Ok(25));
        // What only measures a model reads no picture at all.
        let broken = textured(b"not a picture", 1);
        assert_eq!(glb_triangles(&broken, &Work::new()).unwrap().len(), 2);
        assert!(glb_model_bbox(&broken, &Work::new()).is_ok());
        assert!(convert(&broken, &Work::new()).is_err());
    }

    #[test]
    fn the_texture_room_is_the_processes_and_a_conversion_waits_its_turn_for_it() {
        assert!(Room::take(TEXTURE_ROOM + 1).is_none());
        let held = Room::take(TEXTURE_ROOM / 2 + 1).unwrap();
        let (said, heard) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            let room = Room::take(TEXTURE_ROOM / 2 + 1);
            said.send(()).unwrap();
            drop(room);
        });
        let wait = std::time::Duration::from_millis(100);
        assert!(
            heard.recv_timeout(wait).is_err(),
            "no room for both at once"
        );
        drop(held);
        other.join().unwrap();
        assert!(heard.try_recv().is_ok());
    }

    #[test]
    fn a_mip_chain_is_built_once_for_a_picture_however_many_draw_with_it() {
        let picture = png(256);
        let cost = |nodes: usize| {
            let work = Work::new();
            convert(&sheet(0.1, 1, nodes, 0, 0, Some((&picture, 1))), &work).unwrap();
            WORK - work.left()
        };
        let (once, often) = (cost(1), cost(41));
        let chain = READ_COST * 256 * 256;
        assert!(once > 2 * chain && often - once < chain, "{once} {often}");
    }

    #[test]
    fn no_loop_a_file_can_lengthen_outruns_the_budget() {
        let refused = |glb: &[u8], steps: u64, why: &str| {
            let said = [
                glb_triangles(glb, &Work::of(steps)).err(),
                glb_model_bbox(glb, &Work::of(steps)).err(),
                convert(glb, &Work::of(steps)).err(),
            ];
            for e in said {
                assert!(e.as_deref().is_some_and(|e| e.contains(why)), "{e:?}");
            }
        };
        // A scene that lists one node seventy thousand times.
        let mut roots = serde_json::json!({"scenes": [{"nodes": vec![0; 70_000]}]});
        let listed = one_triangle(serde_json::json!([{"mesh": 0}]), roots.take());
        refused(&listed, WORK, "nodes");
        // A thousand primitives that draw nothing, under two hundred nodes.
        let idle = sheet(4.0, 1, 200, 0, 1000, None);
        assert_eq!(convert(&idle, &Work::new()), Ok(25));
        refused(&idle, 100 * 1000 * NODE_COST, "work");
        // Thirty thousand corners no triangle uses, read by each of two hundred nodes.
        let spare = sheet(4.0, 1, 200, 30_000, 0, None);
        assert_eq!(convert(&spare, &Work::new()), Ok(25));
        refused(&spare, 100 * 30_000 * READ_COST, "work");
        // A picture's texels, filtered once.
        let picture = png(256);
        let textured = sheet(4.0, 1, 1, 0, 0, Some((&picture, 1)));
        let short = convert(&textured, &Work::of(256 * 256 * READ_COST));
        assert!(short.unwrap_err().contains("work"));
        // The cells of triangles drawn over and over, and of one larger than any world.
        let drawn = sheet(100.0, 50, 1, 0, 0, None);
        assert!(convert(&drawn, &Work::of(400_000_000)).is_ok());
        let short = convert(&drawn, &Work::of(150_000_000));
        assert!(short.unwrap_err().contains("work"));
        let vast = sheet(30_000.0, 1, 1, 0, 0, None);
        assert_eq!(glb_triangles(&vast, &Work::new()).unwrap().len(), 2);
        assert!(convert(&vast, &Work::new()).unwrap_err().contains("work"));
        // Cells touched for the first time, which the gate goes round one by one.
        let wide = sheet(100.0, 1, 1, 0, 0, None);
        let whole = Work::new();
        let blocks = convert(&wide, &whole).unwrap();
        let cost = WORK - whole.left();
        assert!(blocks > 10_000 && cost > blocks as u64 * VOXEL_COST);
        assert_eq!(convert(&wide, &Work::of(cost)), Ok(blocks));
        let short = convert(&wide, &Work::of(blocks as u64 * VOXEL_COST));
        assert!(short.unwrap_err().contains("work"));
        // A solid model: its cells, and the columns under a sliver's box.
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
    fn a_document_longer_than_any_model_needs_is_refused_before_it_is_parsed() {
        let mut nodes = serde_json::json!({"extras": "x".repeat(MAX_DOCUMENT)});
        let long = one_triangle(serde_json::json!([{"mesh": 0}]), nodes.take());
        all_refuse(&long, "too long");
        assert_eq!(document_len(b"{\"asset\": {}}"), 13);
    }

    /// What a step of the budget takes at worst, by the loop it is spent in.
    #[test]
    #[ignore]
    fn the_time_a_step_takes() {
        let free = || Work::of(u64::MAX / 2);
        let timed = |what: &str, glb: &[u8]| {
            let (work, started) = (free(), std::time::Instant::now());
            let blocks = convert(glb, &work).unwrap();
            let (steps, took) = (u64::MAX / 2 - work.left(), started.elapsed());
            println!(
                "{what}: {steps} steps in {took:?}, {:.3} ns a step, {blocks} blocks; a whole budget {:.1} s",
                took.as_nanos() as f64 / steps as f64,
                took.as_secs_f64() * WORK as f64 / steps as f64
            );
        };
        timed(
            "cells drawn again and again",
            &sheet(900.0, 60, 1, 0, 0, None),
        );
        let picture = png(256);
        timed(
            "cells under a texture",
            &sheet(900.0, 6, 1, 0, 0, Some((&picture, 1))),
        );
        timed(
            "corners read by every node",
            &sheet(4.0, 1, 2000, 50_000, 0, None),
        );
        timed(
            "primitives that draw nothing",
            &sheet(4.0, 1, 20_000, 0, 2000, None),
        );
        let large = png(4096);
        timed("texels", &sheet(4.0, 1, 1, 0, 0, Some((&large, 1))));
        timed("cells touched once", &sheet(1000.0, 1, 1, 0, 0, None));
    }

    #[test]
    fn corners_a_hair_apart_are_put_level_and_a_sliver_is_not_flattened() {
        // A wall triangle of a catalogue church: its feet 5e-11 apart in height.
        let wall = [
            [478.22293, 0.0, 591.1732],
            [478.24802, 5.21283e-11, 590.72406],
            [478.24805, 5.8486733, 590.7241],
        ];
        let l = levelled(wall);
        assert_eq!((l[1][1], l[2][0]), (0.0, l[1][0]));
        let cells =
            voxelize_solid_triangles(&[wall], make_identity(), STONE_BRICKS, &Work::new()).unwrap();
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

    #[test]
    fn glass_sentinel_matches_pure_magenta() {
        assert!(is_glass_sentinel([1.0, 0.0, 1.0]));
        assert!(is_glass_sentinel([0.9995, 0.0005, 0.9998]));
        assert!(!is_glass_sentinel([1.0, 0.0, 0.9]));
        assert!(!is_glass_sentinel([1.0, 0.1, 1.0]));
        assert!(!is_glass_sentinel([0.9, 0.0, 1.0]));
        // Reddish-pink shouldn't trigger.
        assert!(!is_glass_sentinel([1.0, 0.5, 0.8]));
    }

    #[test]
    fn default_white_detection() {
        assert!(is_default_white([1.0, 1.0, 1.0, 1.0]));
        assert!(is_default_white([1.0, 1.0, 1.0, 0.5]));
        assert!(!is_default_white([0.5, 0.5, 0.5, 1.0]));
        assert!(!is_default_white([1.0, 0.5, 1.0, 1.0]));
    }

    fn partial(c: f32) -> VoxelAccum {
        VoxelAccum {
            coverage: c,
            samples: 1,
            ..Default::default()
        }
        .of_triangle()
    }

    #[test]
    fn strip_split_between_cells_stays_unbroken() {
        // A vertical strip under a block wide, halved between x 0 and 1 on odd layers.
        let mut accum = HashMap::new();
        for y in 0..6 {
            if y % 2 == 0 {
                accum.insert([0, y, 0], partial(0.8));
            } else {
                accum.insert([0, y, 0], partial(0.4));
                accum.insert([1, y, 0], partial(0.4));
            }
            accum.insert([4, y, 0], partial(0.1));
        }
        let kept = kept_voxels(&accum);
        for y in 0..6 {
            let n = [[0, y, 0], [1, y, 0]]
                .iter()
                .filter(|p| kept.contains(*p))
                .count();
            assert_eq!(n, 1, "layer {y} should keep exactly one strip cell");
            assert!(!kept.contains(&[4, y, 0]));
        }
    }

    #[test]
    fn lone_partial_voxel_is_dropped_but_lone_solid_kept() {
        let mut accum = HashMap::new();
        accum.insert([0, 0, 0], partial(0.6));
        accum.insert([10, 0, 0], partial(1.0));
        let kept = kept_voxels(&accum);
        assert!(!kept.contains(&[0, 0, 0]));
        assert!(kept.contains(&[10, 0, 0]));
    }

    #[test]
    fn see_through_surface_does_not_erase_an_opaque_one() {
        let opaque = VoxelAccum {
            coverage: 1.0,
            samples: 1,
            ..Default::default()
        }
        .of_triangle();
        let clear = VoxelAccum {
            coverage: 0.0,
            samples: 16,
            ..Default::default()
        }
        .of_triangle();
        let mut accum = HashMap::new();
        accum.insert([0, 0, 0], opaque.add(&clear));
        assert!(kept_voxels(&accum).contains(&[0, 0, 0]));
    }

    #[test]
    fn sliver_triangles_keep_their_frame() {
        let frame = TriFrame::new(&[[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [100.0, 0.01, 0.0]])
            .expect("a thin but real triangle");
        let w = frame.barycentric([100.0, 0.01, 0.0]);
        assert!((w[2] - 1.0).abs() < 1e-3, "{w:?}");
        assert!(TriFrame::new(&[[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]).is_none());
    }

    #[test]
    fn opaque_texture_keeps_colour_under_zero_alpha() {
        let wrap = [gltf::texture::WrappingMode::Repeat; 2];
        let sample = |use_alpha: bool| {
            let levels = mip_chain(&[255, 0, 0, 0], 1, 1, 4, use_alpha);
            let texture = MipTexture {
                levels: &levels,
                wrap,
            };
            texture.sample([0.5, 0.5], 1.0)
        };
        assert_eq!(sample(false), [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(sample(true)[3], 0.0);
    }

    #[test]
    fn footprint_measures_area_inside_voxel() {
        // A plane at y 0 covering x >= -0.25: three quarters of voxel (0,0,0) are inside.
        let tri = [[-0.25, 0.0, -5.0], [-0.25, 0.0, 5.0], [10.0, 0.0, 0.0]];
        let frame = TriFrame::new(&tri).unwrap();
        let mat = Material {
            factor: [0.5, 0.5, 0.5, 1.0],
            texture: None,
            tex_coord: 0,
            cutoff: None,
            uncolored: false,
        };
        let acc = shade_footprint(&mat, &frame, None, 1.0, None, [0, 0, 0]);
        assert_eq!(
            acc.samples,
            3 * 4,
            "a 4x4 grid spans the cube, 3 of its 4 columns inside"
        );
        let w = frame.barycentric([3.0, 0.0, 1.0]);
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(w.iter().all(|&x| x >= 0.0));
    }

    /// Every model file under `ARNIS_MODEL_FILES` (folders and files, `:` between them): what
    /// a pass over it costs, that the budget refuses none, and that it converts as without one.
    #[test]
    #[ignore]
    fn the_work_of_the_files_at_hand() {
        use rayon::prelude::*;
        let Some(places) = std::env::var_os("ARNIS_MODEL_FILES") else {
            return;
        };
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        for place in std::env::split_paths(&places) {
            match std::fs::read_dir(&place) {
                Ok(dir) => files.extend(dir.flatten().map(|e| e.path())),
                Err(_) => files.push(place),
            }
        }
        files.retain(|f| f.extension().is_some_and(|e| e == "glb" || e == "bin"));
        files.sort();
        let free = || Work::of(u64::MAX / 2);
        let spent = |w: &Work| u64::MAX / 2 - w.left();
        // The blocks a model converts to, for comparing one build with another.
        let digest = |mut blocks: Vec<String>| {
            use sha2::{Digest, Sha256};
            blocks.sort();
            let sum = Sha256::digest(blocks.join(";").as_bytes());
            sum.iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        // The same conversion in a world four times as large: a 3DMR model by its record, a
        // solid at its largest size, any other as it is; whether it is the same within its budget.
        let enlarged = |path: &std::path::Path| -> (usize, bool) {
            let bytes = std::fs::read(path).unwrap();
            if !bytes.starts_with(b"glTF") {
                let tris = crate::models_3d::wikidata::stl::parse_triangles(&bytes).unwrap();
                let (lo, hi) = crate::models_3d::wikidata::stl::bbox(&tris).unwrap();
                let [x, y, z] = [0, 1, 2].map(|i| hi[i] - lo[i]);
                let size = (225.0 / x.max(z)).min(600.0 / y);
                let fit =
                    WorldTransform::new(0.0, f64::from(size), [0.0; 3], 4.0, 0.0, 0.0, 0.0, 0.0);
                let within = Work::for_span(x.max(y).max(z) * size * 4.0, 4.0);
                let all = voxelize_solid_triangles(&tris, fit, STONE_BRICKS, &free()).unwrap();
                let same = voxelize_solid_triangles(&tris, fit, STONE_BRICKS, &within)
                    .is_ok_and(|v| v.len() == all.len());
                return (all.len(), same);
            }
            let info = std::fs::read(path.with_extension("json")).ok();
            let info = info.and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok());
            let (at, within) = match &info {
                Some(info) => {
                    let id = info["id"].as_u64().unwrap_or(0);
                    let (fit, yaw) = crate::models_3d::three_dmr::extra_fit(id);
                    let scale = info["scale"].as_f64().unwrap_or(1.0) * fit;
                    let turn = info["rotation"].as_f64().unwrap_or(0.0);
                    let moved = [0, 1, 2].map(|i| info["translation"][i].as_f64().unwrap_or(0.0));
                    let at = WorldTransform::new(turn, scale, moved, 4.0, yaw, 0.0, 0.0, 0.0);
                    (at, work_as_placed(&bytes, &at, 4.0).unwrap())
                }
                None => {
                    let at = WorldTransform::new(0.0, 1.0, [0.0; 3], 4.0, 0.0, 0.0, 0.0, 0.0);
                    (at, Work::at_scale(4.0))
                }
            };
            let all = voxelize_glb_materials(&bytes, at, &free()).map(|v| v.0);
            let same = voxelize_glb_materials(&bytes, at, &within).map(|v| v.0) == all;
            (all.as_ref().map_or(0, Vec::len), same && all.is_ok())
        };
        let rows: Vec<(u64, String, usize, usize)> = files
            .par_iter()
            .enumerate()
            .map(|(file, path)| {
                let bytes = std::fs::read(path).unwrap();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                let started = std::time::Instant::now();
                if !bytes.starts_with(b"glTF") {
                    // Solid models are fitted to their building: here to the largest one allowed.
                    let tris = crate::models_3d::wikidata::stl::parse_triangles(&bytes).unwrap();
                    let (lo, hi) = crate::models_3d::wikidata::stl::bbox(&tris).unwrap();
                    let [x, y, z] = [0, 1, 2].map(|i| hi[i] - lo[i]);
                    let size = (225.0 / x.max(z)).min(600.0 / y);
                    let fit =
                        WorldTransform::new(0.0, f64::from(size), [0.0; 3], 1.0, 0.0, 0.0, 0.0, 0.0);
                    let (w, within) = (free(), Work::for_span(x.max(y).max(z) * size, 1.0));
                    let all = voxelize_solid_triangles(&tris, fit, STONE_BRICKS, &w).unwrap();
                    let same = voxelize_solid_triangles(&tris, fit, STONE_BRICKS, &within)
                        .is_ok_and(|v| v.len() == all.len());
                    let took = started.elapsed();
                    let blocks = digest(all.iter().map(|(p, _)| format!("{p:?}")).collect());
                    let line = format!(
                        "{name} solid: {} steps, {} triangles, {} blocks {blocks}, {took:?}, within the budget and the same: {same}",
                        spent(&w),
                        tris.len(),
                        all.len(),
                    );
                    return (spent(&w), line, file, all.len() * 64);
                }
                // A 3DMR model lies beside its record and is placed by it; any other as it is.
                let info = std::fs::read(path.with_extension("json")).ok();
                let info = info.and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok());
                let (at, placed) = match &info {
                    Some(info) => {
                        let id = info["id"].as_u64().unwrap_or(0);
                        let (fit, yaw) = crate::models_3d::three_dmr::extra_fit(id);
                        let scale = info["scale"].as_f64().unwrap_or(1.0) * fit;
                        let turn = info["rotation"].as_f64().unwrap_or(0.0);
                        let moved = [0, 1, 2].map(|i| info["translation"][i].as_f64().unwrap_or(0.0));
                        let at = WorldTransform::new(turn, scale, moved, 1.0, yaw, 0.0, 0.0, 0.0);
                        (at, format!(" placed at {scale}"))
                    }
                    None => (make_identity(), String::new()),
                };
                let budget = || match &info {
                    Some(_) => work_as_placed(&bytes, &at, 1.0).unwrap(),
                    None => Work::new(),
                };
                let w = free();
                let tris = glb_triangles(&bytes, &w).unwrap();
                let read = spent(&w);
                let _ = glb_model_bbox(&bytes, &w);
                let before = spent(&w);
                let all = voxelize_glb_materials(&bytes, at, &w).map(|v| v.0);
                let took = started.elapsed();
                let converting = spent(&w) - before;
                // What the estimate charges against the cells the voxelizer really steps through.
                let (mut charged, mut stepped) = (0u64, 0u64);
                for t in tris.iter().filter(|t| drawable(&t[0], &t[1], &t[2])) {
                    let t = levelled(*t);
                    let n = Cell::new(0u64);
                    let mut one: DdaVoxelizer<()> = DdaVoxelizer::new();
                    one.add_triangle(&t, &|_: Option<&()>, _: [i32; 3], _: [f32; 3]| {
                        n.set(n.get() + 1)
                    });
                    charged += cells_of(&t);
                    stepped += n.get();
                }
                let painted = voxelize_glb_paint(&bytes, at, &free());
                let painted = painted.unwrap_or_default().into_iter();
                let blocks = digest(painted.map(|v| format!("{v:?}")).collect());
                let within = budget();
                let same = glb_triangles(&bytes, &within).is_ok()
                    && glb_model_bbox(&bytes, &within).is_ok() == all.is_ok()
                    && voxelize_glb_materials(&bytes, at, &within).map(|v| v.0) == all
                    && all.is_ok();
                let line = format!(
                    "{name}{placed}: {} steps ({read} to read, {converting} to convert), {} triangles, cells {charged} charged {stepped} stepped, \
                     {} blocks {blocks}, document {} bytes, {took:?}, within the budget and the same: {same}",
                    spent(&w),
                    tris.len(),
                    all.as_ref().map_or(0, Vec::len),
                    document_len(&bytes),
                );
                let blocks = all.as_ref().map_or(0, Vec::len) * 16;
                (spent(&w), line, file, blocks)
            })
            .collect();
        let mut rows = rows;
        rows.sort();
        for (_, line, ..) in &rows {
            println!("{line}");
        }
        // One after the other, and none that would take more room than this machine has.
        let largest = rows.iter().rev().filter(|r| r.3 <= 8_000_000).take(10);
        for (_, _, file, _) in largest {
            let name = files[*file].file_name().unwrap().to_string_lossy();
            let (blocks, same) = enlarged(&files[*file]);
            println!("{name} at scale 4: {blocks} blocks, within the budget and the same: {same}");
            assert!(same, "{name}");
        }
        let most = rows.last().map_or(0, |r| r.0);
        println!(
            "{} files; the costliest takes {most} steps, the budget is {WORK} ({:.1} times)",
            rows.len(),
            WORK as f64 / most.max(1) as f64
        );
        assert!(rows.iter().all(|r| r.1.ends_with("the same: true")));
    }

    /// Every model file under `ARNIS_MODEL_FILES`: the triangles that, drawn as before corners
    /// were put level, throw cells past their own box, at a few places in a world.
    #[test]
    #[ignore]
    fn the_triangles_that_threw_blocks_across_the_world() {
        use rayon::prelude::*;
        let Some(places) = std::env::var_os("ARNIS_MODEL_FILES") else {
            return;
        };
        let mut files: Vec<std::path::PathBuf> = Vec::new();
        for place in std::env::split_paths(&places) {
            match std::fs::read_dir(&place) {
                Ok(dir) => files.extend(dir.flatten().map(|e| e.path())),
                Err(_) => files.push(place),
            }
        }
        files.retain(|f| f.extension().is_some_and(|e| e == "glb" || e == "bin"));
        files.sort();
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
        let rows: Vec<String> = files
            .par_iter()
            .map(|path| {
                let bytes = std::fs::read(path).unwrap();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                // A solid model is fitted to its building: tried at several sizes.
                let (tris, sizes) = if bytes.starts_with(b"glTF") {
                    let tris = glb_triangles(&bytes, &Work::of(u64::MAX / 2)).unwrap();
                    (tris, vec![1.0f64])
                } else {
                    let tris = crate::models_3d::wikidata::stl::parse_triangles(&bytes).unwrap();
                    let (lo, hi) = crate::models_3d::wikidata::stl::bbox(&tris).unwrap();
                    let widest = f64::from((0..3).map(|i| hi[i] - lo[i]).fold(0.0, f32::max));
                    let sizes = [12.0, 25.0, 40.0, 60.0, 93.0, 150.0, 225.0];
                    (tris, sizes.iter().map(|s| s / widest).collect())
                };
                let (mut places, mut hit, mut most, mut farthest, mut levelled_hit) =
                    (0, 0, 0, 0, 0);
                for &scale in &sizes {
                    for yaw in [0.0, 30.0, 90.0] {
                        for [x, z] in anchors {
                            let at = WorldTransform::new(0.0, scale, [0.0; 3], 1.0, yaw, x, 0.0, z);
                            let world = tris.iter().map(|t| t.map(|v| at.apply(v)));
                            let world: Vec<_> =
                                world.filter(|t| drawable(&t[0], &t[1], &t[2])).collect();
                            let before: Vec<i32> =
                                world.iter().map(&thrown).filter(|&d| d > 0).collect();
                            let after = world.iter().filter(|t| thrown(&levelled(**t)) > 0).count();
                            places += 1;
                            hit += usize::from(!before.is_empty());
                            most = most.max(before.len());
                            farthest = farthest.max(before.into_iter().max().unwrap_or(0));
                            levelled_hit += after;
                        }
                    }
                }
                format!(
                    "{name}: {} triangles; in {hit} of {places} places triangles threw cells, \
                     {most} at most, {farthest} cells at the farthest; levelled {levelled_hit}",
                    tris.len()
                )
            })
            .collect();
        for row in rows {
            println!("{row}");
        }
    }
}
