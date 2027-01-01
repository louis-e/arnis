// Top-down map preview rendered from the in-memory world during save.

use crate::block_definitions::Block;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::world_editor::{BlockStorage, RegionToModify, SectionToModify};
use fnv::FnvHashMap;
use image::{Rgb, Rgba, RgbaImage};
use once_cell::sync::Lazy;
use std::cmp::Reverse;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Longest allowed output image side; larger worlds are box-averaged down.
const MAX_OUTPUT_SIDE: u32 = 4096;
const COLOR_LUT_LIMIT: u16 = 512;
/// Narrowest elevation band the shading spreads over. A bbox with no relief would otherwise
/// split into two tones at the terrain base, with every roof pinned to the bright end.
const MIN_SHADING_BAND: i32 = 128;

/// Shared name->color table for the LUT builder and the out-of-range fallback.
static BLOCK_COLORS: Lazy<FnvHashMap<&'static str, Rgb<u8>>> = Lazy::new(get_block_colors);
/// Per-block-id color; None = transparent (top-block search looks below).
static COLOR_LUT: Lazy<Vec<Option<Rgb<u8>>>> = Lazy::new(build_color_lut);

fn build_color_lut() -> Vec<Option<Rgb<u8>>> {
    (0..COLOR_LUT_LIMIT)
        .map(|id| {
            let block = Block::from_raw_id(id);
            let name = block.try_name()?;
            if is_transparent_block(name) {
                return None;
            }
            Some(
                BLOCK_COLORS
                    .get(name)
                    .copied()
                    .unwrap_or_else(|| get_fallback_color(name)),
            )
        })
        .collect()
}

#[inline]
fn lut_color(block: Block) -> Option<Rgb<u8>> {
    if let Some(color) = COLOR_LUT.get(block.id() as usize) {
        return *color;
    }

    let name = block.try_name()?;
    if is_transparent_block(name) {
        return None;
    }
    Some(
        BLOCK_COLORS
            .get(name)
            .copied()
            .unwrap_or_else(|| get_fallback_color(name)),
    )
}

const CLEAR: Rgba<u8> = Rgba([255, 255, 255, 0]);

/// At full resolution a pixel belongs to exactly one column of one region.
/// Only downsampled pixels need sums and a count across region boundaries.
enum Frame {
    Pixels(RgbaImage),
    Sums(Vec<[u16; 4]>),
}

impl Frame {
    fn new(width: u32, height: u32, step: u32) -> Self {
        if step == 1 {
            Self::Pixels(RgbaImage::from_pixel(width, height, CLEAR))
        } else {
            Self::Sums(vec![[0; 4]; width as usize * height as usize])
        }
    }

    fn sample(&mut self, i: usize, color: Rgb<u8>) {
        let [r, g, b] = color.0;
        match self {
            Self::Pixels(image) => {
                image.as_mut()[4 * i..4 * i + 4].copy_from_slice(&[r, g, b, 255])
            }
            Self::Sums(sums) => {
                let cell = &mut sums[i];
                cell[0] += u16::from(r);
                cell[1] += u16::from(g);
                cell[2] += u16::from(b);
                cell[3] += 1;
            }
        }
    }

    fn into_image(self, width: u32, height: u32) -> RgbaImage {
        match self {
            Self::Pixels(image) => image,
            Self::Sums(sums) => {
                let mut image = RgbaImage::new(width, height);
                for (pixel, [r, g, b, n]) in image.pixels_mut().zip(sums) {
                    *pixel = if let Some(n) = std::num::NonZeroU16::new(n) {
                        Rgba([(r / n) as u8, (g / n) as u8, (b / n) as u8, 255])
                    } else {
                        CLEAR
                    };
                }
                image
            }
        }
    }
}

/// Collects top-block colors per region during save, averaged into the preview PNG.
pub struct PreviewAccumulator {
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    /// Blocks per output pixel along each axis.
    step: u32,
    /// Column sampling interval per box; caps samples at 256 so u16 sums can't overflow.
    stride: u32,
    out_w: u32,
    out_h: u32,
    /// Elevation band the shading normalises over: terrain base, half the terrain's own span.
    shade_base: i32,
    shade_half_band: f32,
    /// Region writers finish before the first reader takes the frame.
    frame: Mutex<Option<Frame>>,
    image: OnceLock<RgbaImage>,
    /// Highest sampled Y per output pixel (see HEIGHT_ZERO), for the relief.
    heights: Option<Mutex<Vec<u16>>>,
    /// A drawn outline: columns outside it stay unsampled, so the rectangle around it stays clear.
    outline: Option<XZBBox>,
}

impl PreviewAccumulator {
    pub fn new(xzbbox: &XZBBox) -> Self {
        Self::new_capped(xzbbox, MAX_OUTPUT_SIDE)
    }

    pub fn new_capped(xzbbox: &XZBBox, max_side: u32) -> Self {
        Self::with_relief(xzbbox, max_side, true)
    }

    /// Map items and local signs use the flat colors. No height buffer is needed.
    pub(crate) fn for_maps(xzbbox: &XZBBox, max_side: u32) -> Self {
        Self::with_relief(xzbbox, max_side, false)
    }

    fn with_relief(xzbbox: &XZBBox, max_side: u32, relief: bool) -> Self {
        let width = (xzbbox.max_x() - xzbbox.min_x() + 1) as u32;
        let height = (xzbbox.max_z() - xzbbox.min_z() + 1) as u32;
        let step = width.max(height).div_ceil(max_side.max(1)).max(1);
        let out_w = width.div_ceil(step);
        let out_h = height.div_ceil(step);
        // Read once: the scaler has settled long before the first region is written, and the
        // band has to be the same for every sample that lands in the frame.
        let shade_base = crate::world_editor::base_chunk_y();
        let shade_band = crate::world_editor::common::terrain_top_y()
            .saturating_sub(shade_base)
            .max(MIN_SHADING_BAND);
        Self {
            min_x: xzbbox.min_x(),
            max_x: xzbbox.max_x(),
            min_z: xzbbox.min_z(),
            max_z: xzbbox.max_z(),
            step,
            stride: step.div_ceil(16),
            out_w,
            out_h,
            shade_base,
            shade_half_band: shade_band as f32 / 2.0,
            frame: Mutex::new(Some(Frame::new(out_w, out_h, step))),
            image: OnceLock::new(),
            heights: relief.then(|| Mutex::new(vec![0; out_w as usize * out_h as usize])),
            outline: xzbbox.outline().is_some().then(|| xzbbox.clone()),
        }
    }

    /// Accumulates one region's top-block colors; halo columns outside the bounds are clipped.
    pub(crate) fn ingest_region(&self, region_x: i32, region_z: i32, region: &RegionToModify) {
        let base_x = region_x * 512;
        let base_z = region_z * 512;
        let x0 = base_x.max(self.min_x);
        let z0 = base_z.max(self.min_z);
        let x1 = (base_x + 511).min(self.max_x);
        let z1 = (base_z + 511).min(self.max_z);
        if x0 > x1 || z0 > z1 {
            return;
        }
        // Local partial for this region's pixel window, merged under one short lock at the end.
        let px0 = (x0 - self.min_x) as u32 / self.step;
        let pz0 = (z0 - self.min_z) as u32 / self.step;
        let pw = ((x1 - self.min_x) as u32 / self.step - px0 + 1) as usize;
        let ph = ((z1 - self.min_z) as u32 / self.step - pz0 + 1) as usize;
        let mut local = Frame::new(pw as u32, ph as u32, self.step);
        let mut tops = self.heights.as_ref().map(|_| vec![0u16; pw * ph]);

        for ((chunk_x, chunk_z), chunk) in region.chunks.iter() {
            let cbx = base_x + chunk_x * 16;
            let cbz = base_z + chunk_z * 16;
            if cbx + 15 < x0 || cbx > x1 || cbz + 15 < z0 || cbz > z1 {
                continue;
            }
            let mut sections: Vec<(i8, &SectionToModify)> = chunk.sections.iter().collect();
            if sections.is_empty() {
                continue;
            }
            sections.sort_unstable_by_key(|(y, _)| Reverse(*y));
            for lz in 0..16 {
                let wz = cbz + lz;
                if wz < z0
                    || wz > z1
                    || !((wz - self.min_z) as u32 % self.step).is_multiple_of(self.stride)
                {
                    continue;
                }
                for lx in 0..16 {
                    let wx = cbx + lx;
                    if wx < x0
                        || wx > x1
                        || !((wx - self.min_x) as u32 % self.step).is_multiple_of(self.stride)
                        || self
                            .outline
                            .as_ref()
                            .is_some_and(|o| !o.contains(&XZPoint::new(wx, wz)))
                    {
                        continue;
                    }
                    if let Some((color, y)) = top_block_color(&sections, lx as u8, lz as u8) {
                        let c = apply_elevation_shading(
                            color,
                            y,
                            self.shade_base,
                            self.shade_half_band,
                        );
                        let px = (wx - self.min_x) as u32 / self.step;
                        let pz = (wz - self.min_z) as u32 / self.step;
                        let i = (pz - pz0) as usize * pw + (px - px0) as usize;
                        local.sample(i, c);
                        if let Some(tops) = &mut tops {
                            tops[i] = tops[i].max((y + HEIGHT_ZERO).clamp(0, 65535) as u16);
                        }
                    }
                }
            }
        }

        if let (Some(heights), Some(tops)) = (&self.heights, tops) {
            let mut heights = heights.lock().unwrap();
            for (row, src) in tops.chunks_exact(pw).enumerate() {
                let start = (pz0 as usize + row) * self.out_w as usize + px0 as usize;
                for (dst, src) in heights[start..start + pw].iter_mut().zip(src) {
                    *dst = (*dst).max(*src);
                }
            }
        }

        let mut frame = self.frame.lock().unwrap();
        let dst = frame.as_mut().expect("preview already rendered");
        let row_start = |row| (pz0 as usize + row) * self.out_w as usize + px0 as usize;
        match (dst, local) {
            (Frame::Pixels(image), Frame::Pixels(tile)) => {
                for (row, src) in tile.as_raw().chunks_exact(pw * 4).enumerate() {
                    let start = row_start(row) * 4;
                    image.as_mut()[start..start + src.len()].copy_from_slice(src);
                }
            }
            (Frame::Sums(sums), Frame::Sums(tile)) => {
                for (row, src) in tile.chunks_exact(pw).enumerate() {
                    let start = row_start(row);
                    for (dst, src) in sums[start..start + pw].iter_mut().zip(src) {
                        for i in 0..4 {
                            dst[i] += src[i];
                        }
                    }
                }
            }
            _ => unreachable!("region and preview use the same sampling step"),
        }
    }

    pub fn min_x(&self) -> i32 {
        self.min_x
    }

    pub fn min_z(&self) -> i32 {
        self.min_z
    }

    /// Blocks per preview pixel.
    pub fn step(&self) -> u32 {
        self.step
    }

    /// Called only after all region writers have joined. The map item, local
    /// signs and PNG share the final pixels, including transparent white gaps.
    pub fn render_image(&self) -> &RgbaImage {
        self.image.get_or_init(|| {
            let frame = self.frame.lock().unwrap().take().unwrap();
            frame.into_image(self.out_w, self.out_h)
        })
    }

    /// Shade only the exported pixels, leaving the shared image flat for in-game maps.
    /// The north-west neighbour is always sampled in the generated world's coordinates.
    fn shaded(&self, image: &RgbaImage, heights: Option<&[u16]>, x: u32, z: u32) -> Rgba<u8> {
        let mut px = *image.get_pixel(x, z);
        let Some(heights) = heights else { return px };
        if px[3] == 0 || x == 0 || z == 0 || image.get_pixel(x - 1, z - 1)[3] == 0 {
            return px;
        }
        let w = self.out_w as usize;
        let i = z as usize * w + x as usize;
        let previous = heights[i - w - 1];
        if heights[i] == previous {
            return px;
        }
        let rise = (f32::from(heights[i]) - f32::from(previous)) / self.step as f32;
        let light = 1.0 + (rise * 0.08).clamp(-0.28, 0.18);
        for c in &mut px.0[..3] {
            *c = (f32::from(*c) * light).min(255.0) as u8;
        }
        px
    }

    /// Averages the samples and writes the PNG; unsampled pixels stay transparent.
    pub fn finalize(&self, output_path: &Path) -> Result<PathBuf, String> {
        self.write_png(output_path, None)
    }

    /// Lay a rotated world's preview back onto its unturned area.
    pub fn finalize_turned(
        &self,
        output_path: &Path,
        angle: f64,
        pre: &XZBBox,
    ) -> Result<PathBuf, String> {
        self.write_png(output_path, Some((angle, pre)))
    }

    /// Write one scanline at a time. Neither shading nor unturning needs another
    /// full image. Keeping the samples intact also allows retrying a failed write.
    fn write_png(&self, path: &Path, turn: Option<(f64, &XZBBox)>) -> Result<PathBuf, String> {
        let file =
            std::fs::File::create(path).map_err(|e| format!("Failed to create map image: {e}"))?;
        let step = self.step as i32;
        let (w, h) = match turn {
            None => (self.out_w, self.out_h),
            Some((_, pre)) => (
                ((pre.max_x() - pre.min_x()) / step + 1) as u32,
                ((pre.max_z() - pre.min_z()) / step + 1) as u32,
            ),
        };
        let flat = self.render_image();
        let heights = self.heights.as_ref().map(|h| h.lock().unwrap());
        let heights = heights.as_deref().map(Vec::as_slice);
        let pixel = |u: u32, v: u32| {
            let Some((angle, pre)) = turn else {
                return self.shaded(flat, heights, u, v);
            };
            let x = pre.min_x() + u as i32 * step + step / 2;
            let z = pre.min_z() + v as i32 * step + step / 2;
            if !pre.contains(&XZPoint::new(x, z)) {
                return CLEAR;
            }
            let (rx, rz) = crate::map_transformation::rotate::rotate_xz_point(x, z, angle, pre);
            if rx < self.min_x || rz < self.min_z || rx > self.max_x || rz > self.max_z {
                return CLEAR;
            }
            self.shaded(
                flat,
                heights,
                ((rx - self.min_x) / step) as u32,
                ((rz - self.min_z) / step) as u32,
            )
        };
        encode_rows(file, w, h, pixel).map_err(|e| format!("Failed to save map image: {e}"))?;
        Ok(path.to_path_buf())
    }
}

fn encode_rows(
    file: impl Write,
    width: u32,
    height: u32,
    pixel: impl Fn(u32, u32) -> Rgba<u8>,
) -> Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // Adjacent rows of a top-down block map usually repeat. Delta-code against
    // the row above without trying every PNG filter for each scanline.
    encoder.set_filter(png::Filter::Up);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer()?;
    let mut row = vec![[0; 4]; width as usize];
    for v in 0..height {
        for (u, bytes) in row.iter_mut().enumerate() {
            *bytes = pixel(u as u32, v).0;
        }
        stream.write_all(row.as_flattened())?;
    }
    stream.finish()?;
    writer.finish()
}

/// Added to a world Y to keep it positive in the frame.
const HEIGHT_ZERO: i32 = 4096;

/// Topmost non-transparent block color and world Y, sections pre-sorted by Y descending.
fn top_block_color(sections: &[(i8, &SectionToModify)], x: u8, z: u8) -> Option<(Rgb<u8>, i32)> {
    for (section_y, section) in sections {
        match &section.storage {
            BlockStorage::Uniform(b) => {
                if let Some(c) = lut_color(*b) {
                    return Some((c, i32::from(*section_y) * 16 + 15));
                }
            }
            _ => {
                for y in (0..16u8).rev() {
                    let b = section.storage.get(SectionToModify::index(x, y, z));
                    if let Some(c) = lut_color(b) {
                        return Some((c, i32::from(*section_y) * 16 + i32::from(y)));
                    }
                }
            }
        }
    }
    None
}

/// Applies elevation-based shading to a color: higher is brighter, lower is darker.
/// The band is the terrain's own span, not the dimension's: the base sinks with the tall
/// datapack, and terrain fills only a slice of a 4000-block build range.
#[inline]
fn apply_elevation_shading(color: Rgb<u8>, y: i32, base: i32, half_band: f32) -> Rgb<u8> {
    let normalized = (((y - base) as f32 - half_band) / half_band).clamp(-1.0, 1.0);

    // Base 10% brightness boost, plus -20%..+20% for elevation.
    let multiplier = 1.10 + normalized * 0.20;

    Rgb([
        (color.0[0] as f32 * multiplier).clamp(0.0, 255.0) as u8,
        (color.0[1] as f32 * multiplier).clamp(0.0, 255.0) as u8,
        (color.0[2] as f32 * multiplier).clamp(0.0, 255.0) as u8,
    ])
}

/// Checks if a block should be considered transparent (look through it)
fn is_transparent_block(name: &str) -> bool {
    let short_name = name.strip_prefix("minecraft:").unwrap_or(name);
    matches!(
        short_name,
        "air"
            | "cave_air"
            | "void_air"
            | "glass"
            | "glass_pane"
            | "white_stained_glass"
            | "gray_stained_glass"
            | "light_gray_stained_glass"
            | "brown_stained_glass"
            | "tinted_glass"
            | "barrier"
            | "light"
            | "short_grass"
            | "tall_grass"
            | "dead_bush"
            | "poppy"
            | "dandelion"
            | "blue_orchid"
            | "azure_bluet"
            | "cornflower"
            | "oxeye_daisy"
            | "allium"
            | "lily_of_the_valley"
            | "red_tulip"
            | "orange_tulip"
            | "white_tulip"
            | "pink_tulip"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "sweet_berry_bush"
            | "fern"
            | "large_fern"
            | "brown_mushroom"
            | "red_mushroom"
            | "sugar_cane"
            | "iron_bars"
            | "ladder"
            | "scaffolding"
            | "rail"
            | "powered_rail"
            | "detector_rail"
            | "activator_rail"
    )
}

/// Returns a fallback color based on block name patterns
fn get_fallback_color(name: &str) -> Rgb<u8> {
    // Try to guess color from name
    if name.contains("stone") || name.contains("cobble") || name.contains("andesite") {
        return Rgb([128, 128, 128]);
    }
    if name.contains("dirt") || name.contains("mud") {
        return Rgb([139, 90, 43]);
    }
    if name.contains("sand") {
        return Rgb([219, 211, 160]);
    }
    if name.contains("grass") {
        return Rgb([86, 125, 70]);
    }
    if name.contains("water") {
        return Rgb([59, 86, 165]);
    }
    if name.contains("log") || name.contains("wood") {
        return Rgb([101, 76, 48]);
    }
    if name.contains("leaves") {
        return Rgb([55, 95, 36]);
    }
    if name.contains("planks") {
        return Rgb([162, 130, 78]);
    }
    if name.contains("brick") {
        return Rgb([150, 97, 83]);
    }
    if name.contains("concrete") {
        return Rgb([128, 128, 128]);
    }
    if name.contains("wool") || name.contains("carpet") {
        return Rgb([220, 220, 220]);
    }
    if name.contains("terracotta") {
        return Rgb([152, 94, 67]);
    }
    if name.contains("iron") {
        return Rgb([200, 200, 200]);
    }
    if name.contains("gold") {
        return Rgb([255, 215, 0]);
    }
    if name.contains("diamond") {
        return Rgb([97, 219, 213]);
    }
    if name.contains("emerald") {
        return Rgb([17, 160, 54]);
    }
    if name.contains("lapis") {
        return Rgb([38, 67, 156]);
    }
    if name.contains("redstone") {
        return Rgb([170, 0, 0]);
    }
    if name.contains("netherrack") || name.contains("nether") {
        return Rgb([111, 54, 53]);
    }
    if name.contains("end_stone") {
        return Rgb([219, 222, 158]);
    }
    if name.contains("obsidian") {
        return Rgb([15, 10, 24]);
    }
    if name.contains("deepslate") {
        return Rgb([72, 72, 73]);
    }
    if name.contains("blackstone") {
        return Rgb([42, 36, 41]);
    }
    if name.contains("quartz") {
        return Rgb([235, 229, 222]);
    }
    if name.contains("prismarine") {
        return Rgb([76, 128, 113]);
    }
    if name.contains("copper") {
        return Rgb([192, 107, 79]);
    }
    if name.contains("amethyst") {
        return Rgb([133, 97, 191]);
    }
    if name.contains("moss") {
        return Rgb([89, 109, 45]);
    }
    if name.contains("dripstone") {
        return Rgb([134, 107, 92]);
    }

    // Default gray for unknown blocks
    Rgb([160, 160, 160])
}

/// Returns a mapping of common block names to RGB colors (without minecraft: prefix)
fn get_block_colors() -> FnvHashMap<&'static str, Rgb<u8>> {
    FnvHashMap::from_iter([
        ("acacia_trapdoor", Rgb([160, 89, 54])),
        ("amethyst_cluster", Rgb([173, 136, 210])),
        ("andesite_slab", Rgb([137, 137, 138])),
        ("andesite_stairs", Rgb([137, 137, 138])),
        ("andesite_wall", Rgb([137, 138, 137])),
        ("bamboo_stairs", Rgb([196, 175, 82])),
        ("birch_fence_gate", Rgb([193, 179, 125])),
        ("brown_mushroom_block", Rgb([149, 112, 81])),
        ("budding_amethyst", Rgb([142, 105, 191])),
        ("cherry_slab", Rgb([227, 180, 174])),
        ("cherry_stairs", Rgb([227, 180, 174])),
        ("chiseled_bookshelf", Rgb([179, 146, 90])),
        ("chiseled_deepslate", Rgb([57, 57, 58])),
        ("chiseled_polished_blackstone", Rgb([57, 53, 62])),
        ("chiseled_tuff", Rgb([97, 101, 94])),
        ("chiseled_tuff_bricks", Rgb([113, 115, 108])),
        ("cobbled_deepslate_slab", Rgb([81, 81, 83])),
        ("cobbled_deepslate_stairs", Rgb([81, 81, 83])),
        ("crimson_slab", Rgb([105, 50, 73])),
        ("crimson_stairs", Rgb([105, 50, 73])),
        ("dark_oak_fence_gate", Rgb([69, 46, 21])),
        ("daylight_detector", Rgb([150, 136, 118])),
        ("decorated_pot", Rgb([152, 94, 68])),
        ("deepslate_brick_stairs", Rgb([75, 75, 75])),
        ("deepslate_coal_ore", Rgb([81, 81, 82])),
        ("deepslate_copper_ore", Rgb([101, 98, 93])),
        ("deepslate_diamond_ore", Rgb([91, 120, 118])),
        ("deepslate_gold_ore", Rgb([132, 114, 86])),
        ("deepslate_iron_ore", Rgb([117, 106, 99])),
        ("deepslate_lapis_ore", Rgb([87, 95, 127])),
        ("deepslate_tile_slab", Rgb([57, 57, 58])),
        ("deepslate_tile_stairs", Rgb([57, 57, 58])),
        ("deepslate_tile_wall", Rgb([60, 60, 60])),
        ("diorite_stairs", Rgb([192, 192, 193])),
        ("diorite_wall", Rgb([194, 194, 194])),
        ("dispenser", Rgb([114, 114, 114])),
        ("granite_stairs", Rgb([152, 106, 89])),
        ("jungle_fence", Rgb([161, 117, 83])),
        ("jungle_slab", Rgb([163, 118, 84])),
        ("jungle_stairs", Rgb([163, 118, 84])),
        ("jungle_trapdoor", Rgb([157, 114, 80])),
        ("large_amethyst_bud", Rgb([172, 139, 206])),
        ("lodestone", Rgb([149, 151, 156])),
        ("magma_block", Rgb([160, 77, 35])),
        ("mangrove_slab", Rgb([119, 57, 50])),
        ("mangrove_stairs", Rgb([119, 57, 50])),
        ("medium_amethyst_bud", Rgb([169, 130, 205])),
        ("nether_wart_block", Rgb([117, 9, 9])),
        ("oak_fence_gate", Rgb([167, 133, 81])),
        ("oxidized_copper_trapdoor", Rgb([85, 164, 134])),
        ("pale_oak_fence", Rgb([228, 219, 217])),
        ("pale_oak_trapdoor", Rgb([232, 223, 221])),
        ("pointed_dripstone", Rgb([138, 111, 95])),
        ("polished_andesite_slab", Rgb([134, 137, 136])),
        ("polished_andesite_stairs", Rgb([134, 137, 136])),
        ("polished_blackstone_slab", Rgb([55, 51, 61])),
        ("polished_deepslate_slab", Rgb([76, 76, 76])),
        ("polished_deepslate_stairs", Rgb([76, 76, 76])),
        ("polished_deepslate_wall", Rgb([76, 76, 77])),
        ("polished_diorite_slab", Rgb([197, 196, 198])),
        ("polished_diorite_stairs", Rgb([197, 196, 198])),
        ("polished_granite_slab", Rgb([156, 109, 92])),
        ("polished_granite_stairs", Rgb([156, 109, 92])),
        ("polished_tuff", Rgb([99, 105, 101])),
        ("red_glazed_terracotta", Rgb([184, 67, 59])),
        ("red_mushroom_block", Rgb([201, 57, 56])),
        ("scaffolding", Rgb([173, 137, 75])),
        ("sculk_catalyst", Rgb([20, 48, 54])),
        ("sculk_sensor", Rgb([20, 72, 86])),
        ("sculk_shrieker", Rgb([69, 82, 74])),
        ("sculk_vein", Rgb([11, 60, 69])),
        ("small_amethyst_bud", Rgb([136, 103, 195])),
        ("smooth_red_sandstone_slab", Rgb([182, 98, 32])),
        ("spore_blossom", Rgb([213, 102, 165])),
        ("spruce_fence_gate", Rgb([116, 87, 49])),
        ("stripped_warped_hyphae", Rgb([58, 151, 148])),
        ("tuff_bricks", Rgb([101, 105, 98])),
        ("vault", Rgb([64, 78, 86])),
        ("warped_slab", Rgb([45, 109, 104])),
        ("warped_stairs", Rgb([45, 109, 104])),
        ("warped_trapdoor", Rgb([48, 123, 116])),
        ("waxed_chiseled_copper", Rgb([186, 103, 77])),
        ("waxed_copper_block", Rgb([194, 109, 82])),
        ("waxed_copper_bulb", Rgb([164, 92, 65])),
        ("waxed_copper_grate", Rgb([194, 109, 81])),
        ("waxed_cut_copper", Rgb([193, 109, 83])),
        ("waxed_cut_copper_slab", Rgb([193, 109, 83])),
        ("waxed_cut_copper_stairs", Rgb([193, 109, 83])),
        ("waxed_exposed_chiseled_copper", Rgb([158, 120, 102])),
        ("waxed_exposed_copper", Rgb([163, 126, 105])),
        ("waxed_exposed_copper_bulb", Rgb([142, 110, 93])),
        ("waxed_exposed_copper_grate", Rgb([164, 127, 106])),
        ("waxed_exposed_cut_copper", Rgb([158, 123, 103])),
        ("waxed_exposed_cut_copper_slab", Rgb([158, 123, 103])),
        ("waxed_exposed_cut_copper_stairs", Rgb([158, 123, 103])),
        ("waxed_oxidized_chiseled_copper", Rgb([85, 165, 135])),
        ("waxed_oxidized_copper", Rgb([84, 165, 135])),
        ("waxed_oxidized_copper_bulb", Rgb([73, 139, 115])),
        ("waxed_oxidized_copper_grate", Rgb([84, 164, 134])),
        ("waxed_oxidized_copper_trapdoor", Rgb([85, 164, 134])),
        ("waxed_oxidized_cut_copper", Rgb([82, 157, 129])),
        ("waxed_oxidized_cut_copper_slab", Rgb([82, 157, 129])),
        ("waxed_oxidized_cut_copper_stairs", Rgb([82, 157, 129])),
        ("waxed_weathered_copper_bulb", Rgb([95, 132, 103])),
        ("waxed_weathered_cut_copper_slab", Rgb([111, 147, 110])),
        ("grass_block", Rgb([86, 125, 70])),
        ("poplar_planks", Rgb([151, 139, 128])),
        ("cinnabar_bricks", Rgb([151, 58, 56])),
        ("sulfur_bricks", Rgb([188, 171, 92])),
        ("polished_sulfur", Rgb([189, 173, 92])),
        ("resin_bricks", Rgb([208, 95, 29])),
        ("waxed_weathered_cut_copper", Rgb([111, 147, 110])),
        ("packed_mud", Rgb([143, 107, 80])),
        ("stripped_birch_log", Rgb([192, 173, 118])),
        ("stripped_poplar_log", Rgb([152, 140, 130])),
        ("stripped_jungle_log", Rgb([166, 124, 83])),
        ("stripped_oak_log", Rgb([162, 131, 79])),
        ("stripped_cherry_log", Rgb([221, 167, 160])),
        ("stripped_pale_oak_log", Rgb([236, 228, 226])),
        ("white_concrete_stairs", Rgb([207, 213, 214])),
        ("white_concrete_slab", Rgb([207, 213, 214])),
        ("light_gray_concrete_stairs", Rgb([125, 125, 115])),
        ("light_gray_concrete_slab", Rgb([125, 125, 115])),
        ("gray_concrete_stairs", Rgb([55, 58, 62])),
        ("gray_concrete_slab", Rgb([55, 58, 62])),
        ("black_concrete_stairs", Rgb([8, 10, 15])),
        ("black_concrete_slab", Rgb([8, 10, 15])),
        ("blue_concrete_stairs", Rgb([45, 47, 143])),
        ("blue_concrete_slab", Rgb([45, 47, 143])),
        ("light_blue_concrete_stairs", Rgb([36, 137, 199])),
        ("light_blue_concrete_slab", Rgb([36, 137, 199])),
        ("cyan_concrete_stairs", Rgb([21, 119, 136])),
        ("cyan_concrete_slab", Rgb([21, 119, 136])),
        ("green_concrete_stairs", Rgb([73, 91, 36])),
        ("green_concrete_slab", Rgb([73, 91, 36])),
        ("red_concrete_stairs", Rgb([142, 33, 33])),
        ("red_concrete_slab", Rgb([142, 33, 33])),
        ("brown_concrete_stairs", Rgb([96, 60, 32])),
        ("brown_concrete_slab", Rgb([96, 60, 32])),
        ("orange_concrete_stairs", Rgb([224, 97, 1])),
        ("orange_concrete_slab", Rgb([224, 97, 1])),
        ("yellow_concrete_stairs", Rgb([241, 175, 21])),
        ("yellow_concrete_slab", Rgb([241, 175, 21])),
        ("pink_concrete_stairs", Rgb([214, 101, 143])),
        ("pink_concrete_slab", Rgb([214, 101, 143])),
        ("lime_concrete_stairs", Rgb([94, 169, 25])),
        ("lime_concrete_slab", Rgb([94, 169, 25])),
        ("magenta_concrete_stairs", Rgb([169, 48, 159])),
        ("magenta_concrete_slab", Rgb([169, 48, 159])),
        ("purple_concrete_stairs", Rgb([100, 32, 156])),
        ("purple_concrete_slab", Rgb([100, 32, 156])),
        ("poplar_stairs", Rgb([151, 139, 128])),
        ("poplar_slab", Rgb([151, 139, 128])),
        ("cinnabar_brick_stairs", Rgb([151, 58, 56])),
        ("cinnabar_brick_slab", Rgb([151, 58, 56])),
        ("sulfur_brick_stairs", Rgb([188, 171, 92])),
        ("sulfur_brick_slab", Rgb([188, 171, 92])),
        ("polished_sulfur_stairs", Rgb([189, 173, 92])),
        ("polished_sulfur_slab", Rgb([189, 173, 92])),
        ("resin_brick_stairs", Rgb([208, 95, 29])),
        ("resin_brick_slab", Rgb([208, 95, 29])),
        ("acacia_stairs", Rgb([169, 91, 51])),
        ("acacia_slab", Rgb([169, 91, 51])),
        ("waxed_weathered_cut_copper_stairs", Rgb([111, 147, 110])),
        ("pale_oak_stairs", Rgb([229, 219, 218])),
        ("pale_oak_slab", Rgb([229, 219, 218])),
        ("smooth_red_sandstone_stairs", Rgb([182, 98, 32])),
        ("tuff_stairs", Rgb([111, 111, 105])),
        ("tuff_slab", Rgb([111, 111, 105])),
        ("tuff_brick_stairs", Rgb([101, 105, 98])),
        ("tuff_brick_slab", Rgb([101, 105, 98])),
        ("polished_tuff_stairs", Rgb([99, 105, 101])),
        ("short_grass", Rgb([86, 125, 70])),
        ("tall_grass", Rgb([86, 125, 70])),
        ("dirt", Rgb([138, 99, 70])),
        ("coarse_dirt", Rgb([125, 90, 63])),
        ("podzol", Rgb([95, 65, 24])),
        ("rooted_dirt", Rgb([144, 103, 76])),
        ("mud", Rgb([60, 57, 61])),
        ("stone", Rgb([128, 128, 128])),
        ("granite", Rgb([152, 106, 89])),
        ("polished_granite", Rgb([156, 109, 92])),
        ("diorite", Rgb([192, 192, 193])),
        ("polished_diorite", Rgb([197, 196, 198])),
        ("andesite", Rgb([136, 136, 137])),
        ("polished_andesite", Rgb([132, 135, 134])),
        ("deepslate", Rgb([89, 89, 91])),
        ("cobbled_deepslate", Rgb([81, 81, 83])),
        ("polished_deepslate", Rgb([76, 76, 76])),
        ("deepslate_bricks", Rgb([75, 75, 75])),
        ("deepslate_tiles", Rgb([57, 57, 58])),
        ("calcite", Rgb([223, 224, 220])),
        ("tuff", Rgb([111, 111, 105])),
        ("polished_tuff_slab", Rgb([98, 104, 100])),
        ("dripstone_block", Rgb([136, 110, 94])),
        ("sand", Rgb([219, 208, 164])),
        ("red_sand", Rgb([190, 102, 33])),
        ("gravel", Rgb([131, 127, 126])),
        ("clay", Rgb([160, 166, 179])),
        ("bedrock", Rgb([95, 95, 95])),
        ("water", Rgb([59, 86, 165])),
        ("ice", Rgb([145, 183, 253])),
        ("packed_ice", Rgb([141, 180, 250])),
        ("blue_ice", Rgb([116, 167, 253])),
        ("snow", Rgb([249, 254, 254])),
        ("snow_block", Rgb([249, 254, 254])),
        ("powder_snow", Rgb([248, 253, 253])),
        ("oak_log", Rgb([156, 126, 76])),
        ("oak_planks", Rgb([165, 133, 81])),
        ("oak_slab", Rgb([165, 133, 81])),
        ("oak_stairs", Rgb([165, 133, 81])),
        ("oak_fence", Rgb([162, 130, 78])),
        ("oak_door", Rgb([162, 130, 78])),
        ("spruce_log", Rgb([111, 82, 48])),
        ("spruce_planks", Rgb([115, 85, 49])),
        ("spruce_slab", Rgb([115, 85, 49])),
        ("spruce_stairs", Rgb([115, 85, 49])),
        ("spruce_fence", Rgb([115, 85, 49])),
        ("spruce_door", Rgb([115, 85, 49])),
        ("birch_log", Rgb([197, 183, 143])),
        ("birch_planks", Rgb([196, 179, 123])),
        ("birch_slab", Rgb([196, 179, 123])),
        ("birch_stairs", Rgb([196, 179, 123])),
        ("birch_fence", Rgb([192, 176, 122])),
        ("birch_door", Rgb([196, 179, 123])),
        ("stripped_birch_wood", Rgb([196, 176, 118])),
        ("bone_block", Rgb([210, 207, 180])),
        ("crimson_door", Rgb([126, 59, 85])),
        ("candle", Rgb([229, 206, 163])),
        ("red_candle", Rgb([155, 38, 38])),
        ("campfire", Rgb([110, 82, 52])),
        ("jungle_log", Rgb([155, 113, 76])),
        ("jungle_planks", Rgb([163, 118, 84])),
        ("acacia_log", Rgb([156, 89, 57])),
        ("acacia_planks", Rgb([168, 90, 50])),
        ("dark_oak_log", Rgb([69, 46, 23])),
        ("dark_oak_planks", Rgb([67, 43, 20])),
        ("dark_oak_slab", Rgb([67, 43, 20])),
        ("dark_oak_stairs", Rgb([67, 43, 20])),
        ("dark_oak_fence", Rgb([67, 43, 20])),
        ("dark_oak_door", Rgb([67, 43, 20])),
        ("mangrove_log", Rgb([104, 52, 43])),
        ("mangrove_wood", Rgb([85, 68, 41])),
        ("mangrove_planks", Rgb([119, 57, 50])),
        ("cherry_log", Rgb([202, 156, 150])),
        ("cherry_planks", Rgb([226, 178, 172])),
        ("pale_oak_planks", Rgb([227, 217, 216])),
        ("pale_oak_door", Rgb([227, 217, 216])),
        ("bamboo_block", Rgb([122, 129, 52])),
        ("bamboo_planks", Rgb([194, 175, 93])),
        ("bamboo_slab", Rgb([193, 173, 80])),
        ("crimson_stem", Rgb([92, 25, 29])),
        ("crimson_planks", Rgb([105, 50, 73])),
        ("warped_stem", Rgb([58, 58, 77])),
        ("warped_planks", Rgb([45, 109, 104])),
        ("oak_leaves", Rgb([55, 95, 36])),
        ("spruce_leaves", Rgb([61, 99, 61])),
        ("birch_leaves", Rgb([80, 106, 47])),
        ("jungle_leaves", Rgb([48, 113, 20])),
        ("acacia_leaves", Rgb([75, 104, 40])),
        ("dark_oak_leaves", Rgb([35, 82, 11])),
        ("mangrove_leaves", Rgb([69, 123, 38])),
        ("cherry_leaves", Rgb([228, 177, 197])),
        ("azalea_leaves", Rgb([71, 96, 37])),
        ("flowering_azalea_leaves", Rgb([100, 104, 62])),
        ("stone_bricks", Rgb([122, 122, 122])),
        ("stone_brick_slab", Rgb([122, 122, 122])),
        ("stone_brick_stairs", Rgb([122, 122, 122])),
        ("stone_brick_wall", Rgb([122, 122, 122])),
        ("mossy_stone_bricks", Rgb([118, 123, 110])),
        ("mossy_stone_brick_slab", Rgb([118, 123, 110])),
        ("mossy_stone_brick_stairs", Rgb([118, 123, 110])),
        ("mossy_stone_brick_wall", Rgb([119, 123, 115])),
        ("cracked_stone_bricks", Rgb([118, 117, 118])),
        ("chiseled_stone_bricks", Rgb([122, 121, 122])),
        ("cobblestone", Rgb([132, 131, 132])),
        ("cobblestone_slab", Rgb([132, 131, 132])),
        ("cobblestone_stairs", Rgb([132, 131, 132])),
        ("cobblestone_wall", Rgb([128, 127, 127])),
        ("mossy_cobblestone", Rgb([114, 121, 103])),
        ("mossy_cobblestone_slab", Rgb([114, 121, 103])),
        ("mossy_cobblestone_stairs", Rgb([114, 121, 103])),
        ("mossy_cobblestone_wall", Rgb([109, 118, 97])),
        ("stone_slab", Rgb([128, 128, 128])),
        ("stone_stairs", Rgb([128, 128, 128])),
        ("smooth_stone", Rgb([158, 158, 158])),
        ("smooth_stone_slab", Rgb([158, 158, 158])),
        ("bricks", Rgb([153, 101, 89])),
        ("brick_slab", Rgb([153, 101, 89])),
        ("brick_stairs", Rgb([153, 101, 89])),
        ("brick_wall", Rgb([153, 102, 89])),
        ("mud_bricks", Rgb([137, 103, 79])),
        ("mud_brick_slab", Rgb([137, 103, 79])),
        ("mud_brick_stairs", Rgb([137, 103, 79])),
        ("mud_brick_wall", Rgb([137, 103, 79])),
        ("terracotta", Rgb([152, 94, 67])),
        ("white_terracotta", Rgb([210, 178, 161])),
        ("orange_terracotta", Rgb([162, 84, 38])),
        ("magenta_terracotta", Rgb([149, 88, 109])),
        ("light_blue_terracotta", Rgb([113, 109, 138])),
        ("yellow_terracotta", Rgb([186, 133, 35])),
        ("lime_terracotta", Rgb([104, 118, 53])),
        ("pink_terracotta", Rgb([162, 78, 79])),
        ("gray_terracotta", Rgb([58, 42, 36])),
        ("light_gray_terracotta", Rgb([135, 107, 98])),
        ("cyan_terracotta", Rgb([87, 91, 91])),
        ("purple_terracotta", Rgb([118, 70, 86])),
        ("blue_terracotta", Rgb([74, 60, 91])),
        ("brown_terracotta", Rgb([77, 51, 36])),
        ("brown_glazed_terracotta", Rgb([137, 110, 96])),
        ("green_terracotta", Rgb([76, 83, 42])),
        ("red_terracotta", Rgb([143, 61, 47])),
        ("black_terracotta", Rgb([37, 23, 16])),
        ("white_concrete", Rgb([207, 213, 214])),
        ("orange_concrete", Rgb([224, 97, 0])),
        ("magenta_concrete", Rgb([169, 48, 159])),
        ("light_blue_concrete", Rgb([35, 137, 198])),
        ("yellow_concrete", Rgb([241, 175, 21])),
        ("lime_concrete", Rgb([94, 169, 24])),
        ("pink_concrete", Rgb([214, 101, 143])),
        ("gray_concrete", Rgb([55, 58, 62])),
        ("light_gray_concrete", Rgb([125, 125, 115])),
        ("cyan_concrete", Rgb([21, 119, 136])),
        ("purple_concrete", Rgb([100, 32, 156])),
        ("blue_concrete", Rgb([45, 47, 143])),
        ("brown_concrete", Rgb([96, 60, 32])),
        ("green_concrete", Rgb([73, 91, 36])),
        ("red_concrete", Rgb([142, 33, 33])),
        ("black_concrete", Rgb([8, 10, 15])),
        // Road surfaces: without these, GRAY_CONCRETE_POWDER falls back to stone's grey.
        ("white_concrete_powder", Rgb([226, 227, 228])),
        ("orange_concrete_powder", Rgb([227, 132, 32])),
        ("magenta_concrete_powder", Rgb([193, 84, 185])),
        ("light_blue_concrete_powder", Rgb([74, 181, 213])),
        ("yellow_concrete_powder", Rgb([233, 199, 55])),
        ("lime_concrete_powder", Rgb([125, 189, 42])),
        ("pink_concrete_powder", Rgb([229, 153, 181])),
        ("gray_concrete_powder", Rgb([77, 81, 85])),
        ("light_gray_concrete_powder", Rgb([155, 155, 148])),
        ("cyan_concrete_powder", Rgb([37, 148, 157])),
        ("purple_concrete_powder", Rgb([132, 56, 178])),
        ("blue_concrete_powder", Rgb([70, 73, 167])),
        ("brown_concrete_powder", Rgb([126, 85, 54])),
        ("green_concrete_powder", Rgb([97, 119, 45])),
        ("red_concrete_powder", Rgb([168, 54, 51])),
        ("black_concrete_powder", Rgb([25, 27, 32])),
        ("white_wool", Rgb([234, 236, 237])),
        ("orange_wool", Rgb([241, 119, 23])),
        ("magenta_wool", Rgb([190, 68, 179])),
        ("light_blue_wool", Rgb([58, 175, 217])),
        ("yellow_wool", Rgb([249, 198, 40])),
        ("lime_wool", Rgb([112, 185, 26])),
        ("pink_wool", Rgb([238, 141, 172])),
        ("gray_wool", Rgb([63, 68, 72])),
        ("light_gray_wool", Rgb([142, 142, 135])),
        ("cyan_wool", Rgb([21, 138, 145])),
        ("purple_wool", Rgb([122, 42, 173])),
        ("blue_wool", Rgb([53, 57, 157])),
        ("brown_wool", Rgb([114, 72, 41])),
        ("green_wool", Rgb([85, 110, 28])),
        ("red_wool", Rgb([161, 39, 35])),
        ("black_wool", Rgb([21, 21, 26])),
        ("sandstone", Rgb([223, 214, 170])),
        ("sandstone_slab", Rgb([223, 214, 170])),
        ("sandstone_stairs", Rgb([223, 214, 170])),
        ("sandstone_wall", Rgb([217, 205, 159])),
        ("chiseled_sandstone", Rgb([223, 214, 170])),
        ("cut_sandstone", Rgb([224, 214, 171])),
        ("cut_sandstone_slab", Rgb([224, 214, 171])),
        ("smooth_sandstone", Rgb([223, 214, 170])),
        ("smooth_sandstone_slab", Rgb([223, 214, 170])),
        ("smooth_sandstone_stairs", Rgb([223, 214, 170])),
        ("red_sandstone", Rgb([182, 98, 32])),
        ("red_sandstone_slab", Rgb([186, 99, 29])),
        ("red_sandstone_stairs", Rgb([186, 99, 29])),
        ("red_sandstone_wall", Rgb([186, 99, 29])),
        ("smooth_red_sandstone", Rgb([182, 98, 32])),
        ("netherrack", Rgb([99, 41, 41])),
        ("fire", Rgb([228, 140, 40])),
        ("cracked_deepslate_bricks", Rgb([69, 69, 70])),
        ("cracked_deepslate_tiles", Rgb([55, 55, 55])),
        ("cracked_polished_blackstone_bricks", Rgb([47, 43, 50])),
        ("cracked_nether_bricks", Rgb([43, 21, 25])),
        ("nether_bricks", Rgb([47, 23, 27])),
        ("nether_brick_slab", Rgb([47, 23, 27])),
        ("nether_brick_stairs", Rgb([47, 23, 27])),
        ("nether_brick_wall", Rgb([44, 21, 26])),
        ("nether_brick_fence", Rgb([44, 21, 26])),
        ("red_nether_bricks", Rgb([74, 11, 13])),
        ("red_nether_brick_slab", Rgb([74, 11, 13])),
        ("red_nether_brick_stairs", Rgb([74, 11, 13])),
        ("red_nether_brick_wall", Rgb([69, 7, 9])),
        ("soul_sand", Rgb([84, 65, 53])),
        ("soul_soil", Rgb([75, 57, 46])),
        ("basalt", Rgb([86, 86, 89])),
        ("polished_basalt", Rgb([103, 102, 103])),
        ("smooth_basalt", Rgb([75, 75, 79])),
        ("blackstone", Rgb([45, 40, 47])),
        ("blackstone_slab", Rgb([45, 40, 47])),
        ("blackstone_stairs", Rgb([45, 40, 47])),
        ("blackstone_wall", Rgb([45, 40, 46])),
        ("polished_blackstone", Rgb([55, 51, 61])),
        ("polished_blackstone_bricks", Rgb([51, 46, 55])),
        ("polished_blackstone_brick_slab", Rgb([48, 43, 50])),
        ("polished_blackstone_brick_stairs", Rgb([51, 46, 55])),
        ("polished_blackstone_brick_wall", Rgb([48, 43, 50])),
        ("glowstone", Rgb([183, 150, 110])),
        ("shroomlight", Rgb([240, 146, 70])),
        ("crying_obsidian", Rgb([50, 17, 92])),
        ("obsidian", Rgb([24, 17, 37])),
        ("end_stone", Rgb([219, 222, 158])),
        ("end_stone_bricks", Rgb([218, 224, 162])),
        ("end_stone_brick_slab", Rgb([218, 224, 162])),
        ("end_stone_brick_stairs", Rgb([218, 224, 162])),
        ("end_stone_brick_wall", Rgb([218, 224, 162])),
        ("purpur_block", Rgb([170, 126, 170])),
        ("purpur_pillar", Rgb([171, 129, 171])),
        ("purpur_slab", Rgb([170, 126, 170])),
        ("purpur_stairs", Rgb([170, 126, 170])),
        ("coal_ore", Rgb([111, 111, 110])),
        ("iron_ore", Rgb([140, 131, 124])),
        ("copper_ore", Rgb([129, 127, 122])),
        ("gold_ore", Rgb([153, 139, 116])),
        ("redstone_ore", Rgb([133, 107, 107])),
        ("emerald_ore", Rgb([108, 136, 115])),
        ("lapis_ore", Rgb([116, 121, 147])),
        ("diamond_ore", Rgb([126, 146, 145])),
        ("coal_block", Rgb([19, 18, 18])),
        ("iron_block", Rgb([220, 220, 220])),
        ("copper_block", Rgb([194, 109, 82])),
        ("gold_block", Rgb([247, 211, 69])),
        ("redstone_block", Rgb([170, 0, 0])),
        ("emerald_block", Rgb([42, 203, 88])),
        ("lapis_block", Rgb([31, 69, 141])),
        ("diamond_block", Rgb([97, 219, 213])),
        ("netherite_block", Rgb([68, 64, 66])),
        ("amethyst_block", Rgb([140, 103, 194])),
        ("raw_iron_block", Rgb([166, 136, 107])),
        ("raw_copper_block", Rgb([154, 105, 79])),
        ("raw_gold_block", Rgb([224, 176, 62])),
        ("quartz_block", Rgb([235, 229, 222])),
        ("quartz_slab", Rgb([235, 229, 222])),
        ("quartz_stairs", Rgb([235, 229, 222])),
        ("smooth_quartz", Rgb([235, 229, 222])),
        ("smooth_quartz_slab", Rgb([235, 229, 222])),
        ("smooth_quartz_stairs", Rgb([235, 229, 222])),
        ("quartz_bricks", Rgb([234, 229, 221])),
        ("quartz_pillar", Rgb([235, 230, 224])),
        ("chiseled_quartz_block", Rgb([231, 226, 218])),
        ("prismarine", Rgb([104, 164, 149])),
        ("prismarine_slab", Rgb([104, 164, 149])),
        ("prismarine_stairs", Rgb([104, 164, 149])),
        ("prismarine_wall", Rgb([76, 128, 113])),
        ("prismarine_bricks", Rgb([102, 173, 161])),
        ("prismarine_brick_slab", Rgb([102, 173, 161])),
        ("prismarine_brick_stairs", Rgb([102, 173, 161])),
        ("dark_prismarine", Rgb([53, 95, 78])),
        ("dark_prismarine_slab", Rgb([53, 95, 78])),
        ("dark_prismarine_stairs", Rgb([53, 95, 78])),
        ("sea_lantern", Rgb([172, 199, 190])),
        ("exposed_copper", Rgb([161, 125, 103])),
        ("weathered_copper", Rgb([109, 145, 107])),
        ("oxidized_copper", Rgb([82, 162, 132])),
        ("cut_copper", Rgb([191, 106, 80])),
        ("cut_copper_slab", Rgb([191, 106, 80])),
        ("cut_copper_stairs", Rgb([191, 106, 80])),
        ("exposed_cut_copper", Rgb([154, 121, 101])),
        ("exposed_cut_copper_slab", Rgb([154, 121, 101])),
        ("exposed_cut_copper_stairs", Rgb([154, 121, 101])),
        ("weathered_cut_copper", Rgb([109, 145, 107])),
        ("weathered_cut_copper_slab", Rgb([109, 145, 107])),
        ("weathered_cut_copper_stairs", Rgb([109, 145, 107])),
        ("oxidized_cut_copper", Rgb([82, 157, 129])),
        ("oxidized_cut_copper_slab", Rgb([79, 153, 126])),
        ("oxidized_cut_copper_stairs", Rgb([79, 153, 126])),
        ("glass", Rgb([200, 220, 230])),
        ("glass_pane", Rgb([200, 220, 230])),
        ("white_stained_glass", Rgb([255, 255, 255])),
        ("white_stained_glass_pane", Rgb([255, 255, 255])),
        ("orange_stained_glass", Rgb([216, 127, 51])),
        ("orange_stained_glass_pane", Rgb([216, 127, 51])),
        ("magenta_stained_glass", Rgb([178, 76, 216])),
        ("magenta_stained_glass_pane", Rgb([178, 76, 216])),
        ("light_blue_stained_glass", Rgb([102, 153, 216])),
        ("light_blue_stained_glass_pane", Rgb([102, 153, 216])),
        ("yellow_stained_glass", Rgb([229, 229, 51])),
        ("yellow_stained_glass_pane", Rgb([229, 229, 51])),
        ("lime_stained_glass", Rgb([127, 204, 25])),
        ("lime_stained_glass_pane", Rgb([127, 204, 25])),
        ("pink_stained_glass", Rgb([242, 127, 165])),
        ("pink_stained_glass_pane", Rgb([242, 127, 165])),
        ("gray_stained_glass", Rgb([76, 76, 76])),
        ("gray_stained_glass_pane", Rgb([76, 76, 76])),
        ("light_gray_stained_glass", Rgb([153, 153, 153])),
        ("light_gray_stained_glass_pane", Rgb([153, 153, 153])),
        ("cyan_stained_glass", Rgb([76, 127, 153])),
        ("cyan_stained_glass_pane", Rgb([76, 127, 153])),
        ("purple_stained_glass", Rgb([127, 63, 178])),
        ("purple_stained_glass_pane", Rgb([127, 63, 178])),
        ("blue_stained_glass", Rgb([51, 76, 178])),
        ("blue_stained_glass_pane", Rgb([51, 76, 178])),
        ("brown_stained_glass", Rgb([102, 76, 51])),
        ("brown_stained_glass_pane", Rgb([102, 76, 51])),
        ("green_stained_glass", Rgb([102, 127, 51])),
        ("green_stained_glass_pane", Rgb([102, 127, 51])),
        ("red_stained_glass", Rgb([153, 51, 51])),
        ("red_stained_glass_pane", Rgb([153, 51, 51])),
        ("black_stained_glass", Rgb([25, 25, 25])),
        ("black_stained_glass_pane", Rgb([25, 25, 25])),
        ("bookshelf", Rgb([165, 133, 81])),
        ("hay_block", Rgb([166, 139, 12])),
        ("melon", Rgb([119, 146, 31])),
        ("pumpkin", Rgb([201, 122, 30])),
        ("jack_o_lantern", Rgb([213, 139, 42])),
        ("carved_pumpkin", Rgb([198, 118, 24])),
        ("tnt", Rgb([219, 68, 52])),
        ("sponge", Rgb([195, 192, 74])),
        ("wet_sponge", Rgb([171, 181, 70])),
        ("moss_block", Rgb([89, 109, 45])),
        ("moss_carpet", Rgb([89, 109, 45])),
        ("sculk", Rgb([14, 32, 37])),
        ("honeycomb_block", Rgb([229, 148, 29])),
        ("slime_block", Rgb([111, 192, 91])),
        ("honey_block", Rgb([251, 185, 52])),
        ("barrel", Rgb([136, 101, 60])),
        ("chest", Rgb([166, 135, 82])),
        ("trapped_chest", Rgb([155, 113, 48])),
        ("crafting_table", Rgb([134, 83, 49])),
        ("furnace", Rgb([114, 114, 114])),
        ("blast_furnace", Rgb([83, 82, 83])),
        ("smoker", Rgb([93, 91, 90])),
        ("anvil", Rgb([68, 68, 68])),
        ("lectern", Rgb([180, 140, 90])),
        ("composter", Rgb([100, 80, 45])),
        ("cauldron", Rgb([60, 60, 60])),
        ("hopper", Rgb([70, 70, 70])),
        ("jukebox", Rgb([130, 90, 70])),
        ("note_block", Rgb([98, 63, 44])),
        ("dirt_path", Rgb([148, 121, 65])),
        ("farmland", Rgb([143, 88, 46])),
        ("mycelium", Rgb([112, 99, 102])),
        ("rail", Rgb([125, 108, 77])),
        ("powered_rail", Rgb([153, 126, 55])),
        ("detector_rail", Rgb([120, 97, 80])),
        ("activator_rail", Rgb([117, 85, 76])),
        ("redstone_wire", Rgb([170, 0, 0])),
        ("redstone_torch", Rgb([170, 0, 0])),
        ("redstone_lamp", Rgb([180, 130, 70])),
        ("lever", Rgb([100, 80, 60])),
        ("tripwire_hook", Rgb([120, 100, 80])),
        ("torch", Rgb([255, 200, 100])),
        ("wall_torch", Rgb([255, 200, 100])),
        ("lantern", Rgb([200, 150, 80])),
        ("soul_lantern", Rgb([80, 200, 200])),
        ("soul_torch", Rgb([80, 200, 200])),
        ("soul_wall_torch", Rgb([80, 200, 200])),
        ("campfire", Rgb([200, 100, 50])),
        ("soul_campfire", Rgb([80, 200, 200])),
        ("candle", Rgb([200, 180, 130])),
        ("dandelion", Rgb([255, 236, 85])),
        ("poppy", Rgb([200, 30, 30])),
        ("blue_orchid", Rgb([47, 186, 199])),
        ("allium", Rgb([190, 130, 200])),
        ("azure_bluet", Rgb([220, 230, 220])),
        ("red_tulip", Rgb([200, 50, 50])),
        ("orange_tulip", Rgb([230, 130, 50])),
        ("white_tulip", Rgb([230, 230, 220])),
        ("pink_tulip", Rgb([220, 150, 170])),
        ("oxeye_daisy", Rgb([230, 230, 200])),
        ("cornflower", Rgb([70, 90, 180])),
        ("lily_of_the_valley", Rgb([230, 230, 230])),
        ("wither_rose", Rgb([30, 30, 30])),
        ("sunflower", Rgb([255, 200, 50])),
        ("lilac", Rgb([200, 150, 200])),
        ("rose_bush", Rgb([180, 40, 40])),
        ("peony", Rgb([230, 180, 200])),
        ("fern", Rgb([80, 120, 60])),
        ("large_fern", Rgb([80, 120, 60])),
        ("dead_bush", Rgb([150, 120, 80])),
        ("seagrass", Rgb([40, 100, 60])),
        ("tall_seagrass", Rgb([40, 100, 60])),
        ("kelp", Rgb([50, 110, 60])),
        ("kelp_plant", Rgb([50, 110, 60])),
        ("sugar_cane", Rgb([140, 180, 100])),
        ("bamboo", Rgb([90, 140, 50])),
        ("vine", Rgb([50, 100, 40])),
        ("lily_pad", Rgb([40, 110, 40])),
        ("sweet_berry_bush", Rgb([60, 90, 50])),
        ("cactus", Rgb([85, 127, 52])),
        ("white_carpet", Rgb([234, 236, 237])),
        ("orange_carpet", Rgb([241, 118, 20])),
        ("magenta_carpet", Rgb([190, 68, 179])),
        ("light_blue_carpet", Rgb([58, 175, 217])),
        ("yellow_carpet", Rgb([249, 198, 40])),
        ("lime_carpet", Rgb([112, 185, 26])),
        ("pink_carpet", Rgb([238, 141, 172])),
        ("gray_carpet", Rgb([63, 68, 72])),
        ("light_gray_carpet", Rgb([142, 142, 135])),
        ("cyan_carpet", Rgb([21, 138, 145])),
        ("purple_carpet", Rgb([122, 42, 173])),
        ("blue_carpet", Rgb([53, 57, 157])),
        ("brown_carpet", Rgb([114, 72, 41])),
        ("green_carpet", Rgb([85, 110, 28])),
        ("red_carpet", Rgb([161, 39, 35])),
        ("black_carpet", Rgb([21, 21, 26])),
        ("oak_sign", Rgb([162, 130, 78])),
        ("oak_wall_sign", Rgb([162, 130, 78])),
        ("spruce_sign", Rgb([115, 85, 49])),
        ("spruce_wall_sign", Rgb([115, 85, 49])),
        ("birch_sign", Rgb([196, 179, 123])),
        ("birch_wall_sign", Rgb([196, 179, 123])),
        ("dark_oak_sign", Rgb([67, 43, 20])),
        ("dark_oak_wall_sign", Rgb([67, 43, 20])),
        ("white_bed", Rgb([234, 236, 237])),
        ("orange_bed", Rgb([241, 118, 20])),
        ("magenta_bed", Rgb([190, 68, 179])),
        ("light_blue_bed", Rgb([58, 175, 217])),
        ("yellow_bed", Rgb([249, 198, 40])),
        ("lime_bed", Rgb([112, 185, 26])),
        ("pink_bed", Rgb([238, 141, 172])),
        ("gray_bed", Rgb([63, 68, 72])),
        ("light_gray_bed", Rgb([142, 142, 135])),
        ("cyan_bed", Rgb([21, 138, 145])),
        ("purple_bed", Rgb([122, 42, 173])),
        ("blue_bed", Rgb([53, 57, 157])),
        ("brown_bed", Rgb([114, 72, 41])),
        ("green_bed", Rgb([85, 110, 28])),
        ("red_bed", Rgb([161, 39, 35])),
        ("cake", Rgb([249, 234, 225])),
        ("loom", Rgb([154, 131, 108])),
        ("smithing_table", Rgb([59, 60, 73])),
        ("bell", Rgb([250, 204, 62])),
        ("fletching_table", Rgb([196, 176, 120])),
        ("cartography_table", Rgb([104, 80, 60])),
        ("stonecutter", Rgb([123, 122, 120])),
        ("black_bed", Rgb([21, 21, 26])),
        ("oak_trapdoor", Rgb([131, 104, 60])),
        ("spruce_trapdoor", Rgb([105, 80, 50])),
        ("birch_trapdoor", Rgb([211, 200, 168])),
        ("dark_oak_trapdoor", Rgb([78, 51, 24])),
        ("iron_trapdoor", Rgb([203, 203, 203])),
        ("iron_bars", Rgb([150, 150, 150])),
        ("ladder", Rgb([160, 130, 70])),
        ("wheat", Rgb([200, 180, 80])),
        ("carrots", Rgb([230, 140, 30])),
        ("potatoes", Rgb([180, 160, 80])),
        ("beetroots", Rgb([150, 50, 50])),
        ("pumpkin_stem", Rgb([120, 140, 70])),
        ("melon_stem", Rgb([120, 140, 70])),
    ])
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_turned_preview_is_laid_back_on_its_unturned_area() {
        use crate::map_transformation::rotate::rotate_xz_point;
        let pre = XZBBox::rect_from_min_max(0, 0, 99, 59).unwrap();
        let angle = 30.0;
        let corners =
            [(0, 0), (99, 0), (0, 59), (99, 59)].map(|(x, z)| rotate_xz_point(x, z, angle, &pre));
        let x0 = corners.iter().map(|c| c.0).min().unwrap();
        let x1 = corners.iter().map(|c| c.0).max().unwrap();
        let z0 = corners.iter().map(|c| c.1).min().unwrap();
        let z1 = corners.iter().map(|c| c.1).max().unwrap();
        let acc = PreviewAccumulator::new_capped(
            &XZBBox::rect_from_min_max(x0, z0, x1, z1).unwrap(),
            4096,
        );
        let (tx, tz) = rotate_xz_point(70, 20, angle, &pre);
        let i = (tz - z0) as u32 * acc.out_w + (tx - x0) as u32;
        acc.frame
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .sample(i as usize, Rgb([200, 10, 10]));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("turned.png");
        acc.finalize_turned(&path, angle, &pre).unwrap();
        let img = image::open(path).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (100, 60));
        assert_eq!(img.get_pixel(70, 20).0, [200, 10, 10, 255]);
        assert_eq!(img.get_pixel(10, 50).0[3], 0);
    }

    use super::*;
    use crate::block_definitions::{GLASS, GRASS_BLOCK, STONE, WATER};
    use crate::world_editor::RegionToModify;

    fn accum(min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> PreviewAccumulator {
        let bbox = XZBBox::rect_from_min_max(min_x, min_z, max_x, max_z).unwrap();
        PreviewAccumulator::new(&bbox)
    }

    #[test]
    fn downscale_caps_output_side() {
        // ~500 km2 world: 22400 blocks per side -> step 6, bounded output.
        let a = accum(0, 0, 22399, 22399);
        assert_eq!(a.step, 6);
        assert_eq!(a.stride, 1);
        assert_eq!(a.out_w, 3734);
        assert_eq!(a.out_h, 3734);

        let b = accum(0, 0, 999, 499);
        assert_eq!(b.step, 1);
        assert_eq!((b.out_w, b.out_h), (1000, 500));

        // Beyond step 16 columns are strided so u16 sums cannot overflow.
        let c = accum(0, 0, 69999, 69999);
        assert_eq!(c.step, 18);
        assert_eq!(c.stride, 2);
    }

    #[test]
    fn transparent_lut_and_colors() {
        assert!(lut_color(GLASS).is_none());
        assert_eq!(lut_color(STONE), Some(Rgb([128, 128, 128])));
        assert_eq!(lut_color(WATER), Some(Rgb([59, 86, 165])));
    }

    #[test]
    fn a_slab_has_its_own_colour_not_one_guessed_from_its_name() {
        use crate::block_definitions::ANDESITE_SLAB;
        assert_eq!(lut_color(ANDESITE_SLAB), Some(Rgb([137, 137, 138])));
    }

    #[test]
    fn a_roof_edge_shows_between_houses_of_one_block() {
        let a = accum(0, 0, 15, 15);
        let mut region = RegionToModify::default();
        let chunk = region.get_or_create_chunk(0, 0);
        // The same block everywhere; columns 4 to 7 stand three higher.
        for x in 0..16 {
            for z in 0..16 {
                let y = if (4..8).contains(&x) { 3 } else { 0 };
                chunk.set_block(x, y, z, STONE);
            }
        }
        a.ingest_region(0, 0, &region);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.png");
        a.finalize(&path).unwrap();
        let img = image::open(&path).unwrap().to_rgba8();
        let light = |x| img.get_pixel(x, 8)[0];
        // Lit from the north-west: brighter going up, darker going down, level as it was.
        assert!(light(4) > light(5), "west edge {} {}", light(4), light(5));
        assert!(light(8) < light(9), "east edge {} {}", light(8), light(9));
    }

    #[test]
    fn png_retries_preserve_relief_and_flat_map_pixels() {
        let bounds = XZBBox::rect_from_min_max(0, 0, 15, 15).unwrap();
        let a = PreviewAccumulator::new(&bounds);
        let flat = PreviewAccumulator::for_maps(&bounds, 512);
        assert!(flat.heights.is_none());
        let mut region = RegionToModify::default();
        let chunk = region.get_or_create_chunk(0, 0);
        chunk.set_block(1, 1, 1, STONE);
        chunk.set_block(2, 5, 2, STONE);
        for acc in [&a, &flat] {
            acc.ingest_region(0, 0, &region);
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(a.finalize(dir.path()).is_err());
        let path = dir.path().join("retry.png");
        a.finalize(&path).unwrap();
        let first = image::open(&path).unwrap().to_rgba8();
        assert!(first.get_pixel(2, 2)[0] > flat.render_image().get_pixel(2, 2)[0]);
        assert_eq!(*first.get_pixel(1, 1), *flat.render_image().get_pixel(1, 1));
        assert_eq!(*first.get_pixel(0, 0), CLEAR);
        a.finalize(&path).unwrap();
        assert_eq!(first, image::open(&path).unwrap().to_rgba8());
        assert_eq!(a.render_image(), flat.render_image());
    }

    #[test]
    fn relief_across_a_downsampled_region_seam_is_order_independent() {
        // Pixel (0,0) straddles the region boundary at x=0. Its higher
        // sample is level with (1,1), so that neighbour should stay flat.
        let bounds = XZBBox::rect_from_min_max(-1, 0, 2, 3).unwrap();
        let mut west = RegionToModify::default();
        west.get_or_create_chunk(31, 0).set_block(15, 9, 0, STONE);
        let mut east = RegionToModify::default();
        east.get_or_create_chunk(0, 0).set_block(0, 1, 0, STONE);
        east.get_or_create_chunk(0, 0).set_block(1, 9, 2, STONE);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seam.png");
        for regions in [[(-1, &west), (0, &east)], [(0, &east), (-1, &west)]] {
            let a = PreviewAccumulator::new_capped(&bounds, 2);
            for (x, r) in regions {
                a.ingest_region(x, 0, r);
            }
            a.finalize(&path).unwrap();
            let rendered = image::open(&path).unwrap().to_rgba8();
            assert_eq!(rendered.get_pixel(1, 1), a.render_image().get_pixel(1, 1));
            assert_ne!(rendered.get_pixel(1, 1)[3], 0);
        }
    }

    #[test]
    fn renders_top_block_skips_transparent_and_averages() {
        let a = accum(0, 0, 15, 15);
        let mut region = RegionToModify::default();
        let chunk = region.get_or_create_chunk(0, 0);
        // Column (0,0): stone at y=0.
        chunk.set_block(0, 0, 0, STONE);
        // Column (1,0): grass at y=5 hidden under glass at y=10 (transparent).
        chunk.set_block(1, 5, 0, GRASS_BLOCK);
        chunk.set_block(1, 10, 0, GLASS);
        a.ingest_region(0, 0, &region);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.png");
        a.finalize(&path).unwrap();
        let img = image::open(&path).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (16, 16));
        let rgb = |x, y| {
            let p = img.get_pixel(x, y).0;
            assert_eq!(p[3], 255);
            Rgb([p[0], p[1], p[2]])
        };
        assert_eq!(
            rgb(0, 0),
            apply_elevation_shading(Rgb([128, 128, 128]), 0, a.shade_base, a.shade_half_band)
        );
        assert_eq!(
            rgb(1, 0),
            apply_elevation_shading(Rgb([86, 125, 70]), 5, a.shade_base, a.shade_half_band)
        );
        // Untouched column stays clear.
        assert_eq!(*img.get_pixel(5, 5), Rgba([255, 255, 255, 0]));
    }

    #[test]
    fn neighbouring_regions_share_only_downsampled_pixels() {
        // The seam between -1 and 0 lies inside the first two-column sample.
        let bounds = XZBBox::rect_from_min_max(-1, 0, 2, 1).unwrap();
        let mut west = RegionToModify::default();
        west.get_or_create_chunk(31, 0).set_block(15, 0, 0, STONE);
        let mut east = RegionToModify::default();
        east.get_or_create_chunk(0, 0).set_block(0, 0, 0, WATER);
        for side in [2, 4] {
            let a = PreviewAccumulator::new_capped(&bounds, side);
            std::thread::scope(|s| {
                s.spawn(|| a.ingest_region(-1, 0, &west));
                s.spawn(|| a.ingest_region(0, 0, &east));
            });
            let stone = apply_elevation_shading(
                lut_color(STONE).unwrap(),
                0,
                a.shade_base,
                a.shade_half_band,
            );
            let water = apply_elevation_shading(
                lut_color(WATER).unwrap(),
                0,
                a.shade_base,
                a.shade_half_band,
            );
            let img = a.render_image();
            assert!(std::ptr::eq(img, a.render_image()));
            assert_eq!(*img.get_pixel(side - 1, 0), CLEAR);
            if side == 4 {
                assert_eq!(img.get_pixel(0, 0).0[..3], stone.0);
                assert_eq!(img.get_pixel(1, 0).0[..3], water.0);
            } else {
                for i in 0..3 {
                    assert_eq!(
                        img.get_pixel(0, 0)[i],
                        ((stone[i] as u16 + water[i] as u16) / 2) as u8
                    );
                }
            }
        }
    }

    #[test]
    fn box_average_and_halo_clipping() {
        // 8192-wide world -> step 2: columns (0,0) and (1,0) share one pixel.
        let a = accum(0, 0, 8191, 15);
        assert_eq!(a.step, 2);
        let mut region = RegionToModify::default();
        let chunk = region.get_or_create_chunk(0, 0);
        chunk.set_block(0, 0, 0, STONE);
        chunk.set_block(1, 0, 0, WATER);
        a.ingest_region(0, 0, &region);
        // Halo region entirely outside the bbox must be clipped without panicking.
        let mut halo = RegionToModify::default();
        halo.get_or_create_chunk(0, 0).set_block(0, 0, 0, STONE);
        a.ingest_region(-1, -1, &halo);

        let s = apply_elevation_shading(Rgb([128, 128, 128]), 0, a.shade_base, a.shade_half_band);
        let w = apply_elevation_shading(Rgb([59, 86, 165]), 0, a.shade_base, a.shade_half_band);
        let expected = Rgb([
            ((s.0[0] as u32 + w.0[0] as u32) / 2) as u8,
            ((s.0[1] as u32 + w.0[1] as u32) / 2) as u8,
            ((s.0[2] as u32 + w.0[2] as u32) / 2) as u8,
        ]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.png");
        a.finalize(&path).unwrap();
        let img = image::open(&path).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (4096, 8));
        let p = img.get_pixel(0, 0).0;
        assert_eq!((Rgb([p[0], p[1], p[2]]), p[3]), (expected, 255));
        assert_eq!(*img.get_pixel(1, 0), Rgba([255, 255, 255, 0]));
    }

    #[test]
    fn a_drawn_outline_leaves_the_rest_of_its_rectangle_clear() {
        // The west half of a 16x16 world, every column of which has ground.
        let bbox = XZBBox::rect_from_min_max(0, 0, 15, 15)
            .unwrap()
            .with_outline(vec![vec![vec![
                (0.0, 0.0),
                (7.0, 0.0),
                (7.0, 15.0),
                (0.0, 15.0),
            ]]])
            .unwrap();
        let a = PreviewAccumulator::new(&bbox);
        let mut region = RegionToModify::default();
        let chunk = region.get_or_create_chunk(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, 0, z, STONE);
            }
        }
        a.ingest_region(0, 0, &region);
        let img = a.render_image();
        assert_eq!(img.get_pixel(3, 8).0[3], 255);
        assert_eq!(img.get_pixel(7, 8).0[3], 255);
        assert_eq!(*img.get_pixel(8, 8), Rgba([255, 255, 255, 0]));
    }
}

#[cfg(test)]
mod elevation_shading_tests {
    use super::*;

    const GREY: Rgb<u8> = Rgb([100, 100, 100]);

    fn shade(y: i32, base: i32, top: i32) -> i32 {
        let half_band = (top - base).max(MIN_SHADING_BAND) as f32 / 2.0;
        i32::from(apply_elevation_shading(GREY, y, base, half_band).0[0])
    }

    #[test]
    fn a_city_band_spans_the_whole_multiplier_range() {
        // Vanilla city: terrain -62..64, nowhere near the 319 dimension ceiling.
        assert_eq!(shade(-62, -62, 64), 90, "terrain base is the darkest");
        // 126 blocks of relief is just under the floor band, so the top lands a shade short.
        assert!(
            shade(64, -62, 64) >= 129,
            "the highest hill is the brightest"
        );
        assert!(shade(-40, -62, 64) < shade(20, -62, 64));
    }

    #[test]
    fn a_sunk_base_grades_the_whole_relief() {
        // Matterhorn at scale 4: base -1876, terrain up to 2016.
        assert_eq!(shade(-1876, -1876, 2016), 90);
        assert_eq!(shade(2016, -1876, 2016), 130);
        assert!(
            shade(-100, -1876, 2016) < shade(1500, -1876, 2016),
            "a 1600-block climb must change the shade"
        );

        // Y=0 carries no meaning in a 4000-block world: columns either side of it are
        // 5% of the band apart and must shade alike, not split the range in two.
        let across_zero = shade(101, -1876, 2016) - shade(-101, -1876, 2016);
        assert!(across_zero * 4 < 40, "shading splits at Y=0: {across_zero}");
    }

    #[test]
    fn a_flat_bbox_still_grades_what_stands_on_it() {
        assert_eq!(shade(-62, -62, -62), 90);
        let roof = shade(-42, -62, -62);
        assert!(
            roof > 90 && roof < 130,
            "roof shade {roof} is a saturated tone"
        );
    }

    #[test]
    fn shading_stays_inside_the_multiplier_bounds_outside_the_band() {
        assert_eq!(
            shade(-2032, -1876, 2016),
            90,
            "below the base clamps to the darkest"
        );
        assert_eq!(
            shade(4000, -1876, 2016),
            130,
            "above the terrain clamps to the brightest"
        );
    }
}
