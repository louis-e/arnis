//! Sponge .schem loader: parses a gzipped v2/v3 schematic into log/leaf voxels for tree stamping.

use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::io::Read;

use fastnbt::Value;

use crate::block_definitions::{
    Block, BlockWithProperties, ACACIA_LEAVES, ACACIA_LOG, AIR, AZALEA_LEAVES, BIRCH_LEAVES,
    BIRCH_LOG, BLACK_CONCRETE, CHERRY_LEAVES, CHERRY_LOG, COBBLED_DEEPSLATE, CYAN_TERRACOTTA,
    DARK_OAK_LEAVES, DARK_OAK_LOG, DIRT_PATH, GRAY_CONCRETE, GRAY_CONCRETE_POWDER, JUNGLE_LEAVES,
    JUNGLE_LOG, LIGHT_GRAY_CONCRETE, MANGROVE_LEAVES, MANGROVE_LOG, OAK_LEAVES, OAK_LOG,
    SPRUCE_LEAVES, SPRUCE_LOG, WATER,
};
use crate::ground_decoration::{LOOSE_PLANTS, PLANT_LOWER_HALVES};
use crate::structures::schematic::ByIndex;
use crate::world_editor::common::CoordHasher;
use crate::world_editor::WorldEditor;

/// A parsed schematic: dimensions plus the non-air log/leaf voxels. The origin is the
/// schematic's min corner (`x` in `0..width`, `y` in `0..height`, `z` in `0..length`).
/// Coordinates are kept as i16, which halves a loaded pack's memory.
pub struct Schematic {
    pub width: i32,
    pub height: i32,
    pub length: i32,
    pub voxels: Vec<(i16, i16, i16, Block)>,
    /// Lowest log voxel y (the trunk floor); precomputed for the root pass.
    pub min_log_vy: i32,
    /// Columns with a leaf in them, what the crown covers seen from above.
    pub leaf_columns: u32,
    /// Every column with wood in it, as (x, z, lowest log y), what has to keep off a road.
    pub wood_columns: Vec<(i16, i16, i16)>,
}

/// Map a Minecraft block-state string to one of our blocks, or `None` for anything we
/// intentionally drop (air, ground cover, vines, cocoa, pale-garden markers) or do not know.
pub fn map_block(name: &str) -> Option<Block> {
    let base = name
        .split('[')
        .next()
        .unwrap_or(name)
        .trim_start_matches("minecraft:");
    let block = match base {
        "oak_log" | "oak_wood" => OAK_LOG,
        "birch_log" | "birch_wood" => BIRCH_LOG,
        "spruce_log" | "spruce_wood" => SPRUCE_LOG,
        "dark_oak_log" | "dark_oak_wood" => DARK_OAK_LOG,
        "jungle_log" | "jungle_wood" => JUNGLE_LOG,
        "acacia_log" | "acacia_wood" => ACACIA_LOG,
        "cherry_log" | "cherry_wood" => CHERRY_LOG,
        "mangrove_log" | "mangrove_wood" => MANGROVE_LOG,
        "oak_leaves" => OAK_LEAVES,
        "birch_leaves" => BIRCH_LEAVES,
        "spruce_leaves" => SPRUCE_LEAVES,
        "dark_oak_leaves" => DARK_OAK_LEAVES,
        "jungle_leaves" => JUNGLE_LEAVES,
        "acacia_leaves" => ACACIA_LEAVES,
        "cherry_leaves" => CHERRY_LEAVES,
        "mangrove_leaves" => MANGROVE_LEAVES,
        "azalea_leaves" | "flowering_azalea_leaves" => AZALEA_LEAVES,
        // Canopy foliage some models use (e.g. red alder's crown); kept as oak leaves.
        "vine" | "moss_block" | "moss_carpet" => OAK_LEAVES,
        // Stripped logs: no stripped block ids, so use the matching base log.
        "stripped_oak_log" | "stripped_oak_wood" => OAK_LOG,
        "stripped_birch_log" | "stripped_birch_wood" => BIRCH_LOG,
        "stripped_spruce_log" | "stripped_spruce_wood" => SPRUCE_LOG,
        "stripped_dark_oak_log" | "stripped_dark_oak_wood" => DARK_OAK_LOG,
        "stripped_jungle_log" | "stripped_jungle_wood" => JUNGLE_LOG,
        "stripped_acacia_log" | "stripped_acacia_wood" => ACACIA_LOG,
        "stripped_cherry_log" | "stripped_cherry_wood" => CHERRY_LOG,
        "stripped_mangrove_log" | "stripped_mangrove_wood" => MANGROVE_LOG,
        // Pale-oak wood is used as pale trunk/foliage in real trees, not the pale garden.
        "pale_oak_log" | "pale_oak_wood" | "stripped_pale_oak_log" | "stripped_pale_oak_wood" => {
            BIRCH_LOG
        }
        "pale_oak_leaves" => BIRCH_LEAVES,
        "mangrove_roots" | "muddy_mangrove_roots" => MANGROVE_LOG,
        "mangrove_propagule" => MANGROVE_LEAVES,
        "bamboo_block" | "stripped_bamboo_block" => JUNGLE_LOG,
        "warped_stem" | "stripped_warped_stem" | "warped_hyphae" | "stripped_warped_hyphae" => {
            SPRUCE_LOG
        }
        _ => return None,
    };
    Some(block)
}

/// Decode a Sponge `BlockData` byte stream: LEB128 varint palette indices.
fn decode_varints(data: &[u8]) -> Vec<i32> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let mut val: i32 = 0;
        let mut shift = 0u32;
        loop {
            let byte = data[i];
            i += 1;
            // Guard the shift so a corrupt over-long varint can't panic.
            if shift < 32 {
                val |= i32::from(byte & 0x7F) << shift;
            }
            if byte & 0x80 == 0 {
                break;
            }
            shift += 7;
            if i >= data.len() {
                break;
            }
        }
        out.push(val);
    }
    out
}

fn as_compound(v: &Value) -> Option<&HashMap<String, Value>> {
    match v {
        Value::Compound(c) => Some(c),
        _ => None,
    }
}

fn short_field(c: &HashMap<String, Value>, k: &str) -> Result<i32, String> {
    match c.get(k) {
        Some(Value::Short(s)) => Ok(i32::from(*s)),
        Some(Value::Int(i)) => Ok(*i),
        _ => Err(format!("schem: missing short field {k}")),
    }
}

/// Most a schematic may unpack to, against gzip bombs; the largest bundled tree is 64 KB.
const MAX_RAW_BYTES: u64 = 32 << 20;

/// Load a gzipped Sponge `.schem` (format v2 or v3) and return its log/leaf voxels.
pub fn load_schem(gz_bytes: &[u8]) -> Result<Schematic, String> {
    let most = i32::from(i16::MAX);
    load_schem_within(gz_bytes, most, most)
}

/// `load_schem` for a model at most `max_side` blocks wide and long and `max_height` tall,
/// checked before its blocks are decoded.
pub fn load_schem_within(
    gz_bytes: &[u8],
    max_side: i32,
    max_height: i32,
) -> Result<Schematic, String> {
    let mut raw = Vec::new();
    flate2::read::GzDecoder::new(gz_bytes)
        .take(MAX_RAW_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("schem: gunzip failed: {e}"))?;
    if raw.len() as u64 > MAX_RAW_BYTES {
        return Err(format!("unpacks to over {} MB", MAX_RAW_BYTES >> 20));
    }
    let root: Value = fastnbt::from_bytes(&raw).map_err(|e| format!("schem: nbt parse: {e}"))?;
    let root_c = as_compound(&root).ok_or("schem: root not a compound")?;

    // Sponge v3 nests everything under "Schematic"; v2 keeps it at the root.
    let scm = root_c
        .get("Schematic")
        .and_then(as_compound)
        .unwrap_or(root_c);

    let width = short_field(scm, "Width")?;
    let height = short_field(scm, "Height")?;
    let length = short_field(scm, "Length")?;
    if width <= 0 || height <= 0 || length <= 0 {
        return Err("schem: non-positive dimensions".into());
    }
    if [width, height, length]
        .iter()
        .any(|&d| d > i32::from(i16::MAX))
    {
        return Err("schem: dimensions past the supported range".into());
    }
    if width.max(length) > max_side || height > max_height {
        return Err(format!("over {max_side} blocks wide or {max_height} tall"));
    }

    // v3: Blocks { Palette, Data }; v2: root-level Palette + BlockData.
    let (palette_v, data_v) = match scm.get("Blocks").and_then(as_compound) {
        Some(blocks) => (blocks.get("Palette"), blocks.get("Data")),
        None => (scm.get("Palette"), scm.get("BlockData")),
    };
    let palette = palette_v
        .and_then(as_compound)
        .ok_or("schem: missing Palette")?;

    // Palette maps block-state string -> index; invert to index -> our Block (drops skipped).
    let mut idx_to_block: ByIndex<Block> = ByIndex::new();
    for (name, v) in palette {
        if let Value::Int(i) = v {
            if let Some(block) = map_block(name) {
                idx_to_block.insert(*i, block);
            }
        }
    }

    let data_bytes: Vec<u8> = match data_v {
        Some(Value::ByteArray(b)) => b.iter().map(|&x| x as u8).collect(),
        _ => return Err("schem: missing BlockData".into()),
    };
    let indices = decode_varints(&data_bytes);

    // Sponge requires exactly Width*Height*Length entries. A stream that runs long
    // or short is corrupt, and would otherwise fold into out-of-range coordinates.
    let volume = i64::from(width) * i64::from(height) * i64::from(length);
    if volume > i64::from(i32::MAX) {
        return Err("schem: volume exceeds the supported range".into());
    }
    if indices.len() as i64 != volume {
        return Err(format!(
            "schem: BlockData has {} entries, expected {volume}",
            indices.len()
        ));
    }

    let wl = width * length;
    let mut voxels: Vec<(i16, i16, i16, Block)> = Vec::new();
    for (i, &idx) in indices.iter().enumerate() {
        let i = i as i32;
        if let Some(block) = idx_to_block.get(idx) {
            let x = i % width;
            let z = (i / width) % length;
            let y = i / wl;
            // Each fits: the dimensions were checked against i16 above.
            voxels.push((x as i16, y as i16, z as i16, block));
        }
    }
    drop_stray_leaves(&mut voxels, width, height, length);

    // Normalise so the lowest log/leaf sits at y=0 (schems pad air below the trunk).
    if let Some(min_y) = voxels.iter().map(|v| v.1).min() {
        if min_y != 0 {
            for v in &mut voxels {
                v.1 -= min_y;
            }
        }
    }
    cap_bare_logs(&mut voxels);
    voxels.shrink_to_fit();

    let min_log_vy = voxels
        .iter()
        .filter(|&&(_, _, _, b)| is_log(b))
        .map(|&(_, vy, _, _)| i32::from(vy))
        .min()
        .unwrap_or(0);
    // Most models pad air rows on top, which would put them a size tier too high.
    let height = voxels
        .iter()
        .map(|v| i32::from(v.1) + 1)
        .max()
        .unwrap_or(height);
    let mut crown: Vec<(i16, i16)> = voxels
        .iter()
        .filter(|v| is_leaf(v.3))
        .map(|v| (v.0, v.2))
        .collect();
    crown.sort_unstable();
    crown.dedup();

    Ok(Schematic {
        width,
        height,
        length,
        wood_columns: lowest_wood(&voxels),
        voxels,
        min_log_vy,
        leaf_columns: crown.len() as u32,
    })
}

/// Puts a leaf on every log inside the crown with air on top, so no cut end shows through a
/// hole in it. The crown starts where the lowest tenth of the leaves ends: limbs under it,
/// roots and buttresses stay bare, and so does a model with no leaves, a snag or a cactus.
fn cap_bare_logs(voxels: &mut Vec<(i16, i16, i16, Block)>) {
    let mut leaf_rows: Vec<i16> = Vec::new();
    let mut counts: HashMap<Block, usize> = HashMap::new();
    for v in voxels.iter().filter(|v| is_leaf(v.3)) {
        leaf_rows.push(v.1);
        *counts.entry(v.3).or_default() += 1;
    }
    let Some(leaf) = counts
        .into_iter()
        .max_by_key(|&(b, n)| (n, b.id()))
        .map(|(b, _)| b)
    else {
        return;
    };
    leaf_rows.sort_unstable();
    let crown = leaf_rows[leaf_rows.len() / 10];
    let filled: std::collections::HashSet<(i16, i16, i16)> =
        voxels.iter().map(|v| (v.0, v.1, v.2)).collect();
    let caps: Vec<(i16, i16, i16, Block)> = voxels
        .iter()
        .filter(|v| is_log(v.3) && v.1 >= crown && !filled.contains(&(v.0, v.1 + 1, v.2)))
        .map(|v| (v.0, v.1 + 1, v.2, leaf))
        .collect();
    voxels.extend(caps);
}

/// The lowest log in each column with wood in it, as (x, z, y).
fn lowest_wood(voxels: &[(i16, i16, i16, Block)]) -> Vec<(i16, i16, i16)> {
    let mut lowest: HashMap<(i16, i16), i16> = HashMap::new();
    for &(x, y, z, block) in voxels {
        if is_log(block) {
            lowest
                .entry((x, z))
                .and_modify(|v| *v = (*v).min(y))
                .or_insert(y);
        }
    }
    let mut columns: Vec<(i16, i16, i16)> =
        lowest.into_iter().map(|((x, z), y)| (x, z, y)).collect();
    columns.sort_unstable();
    columns
}

/// Furthest apart, per axis, two voxels of one tree may be: one air block between still
/// reads as the crown.
const CROWN_REACH: i32 = 2;

/// Drops leaves no chain of voxels within `CROWN_REACH` of each other links to the wood,
/// so a stray bit left in a model doesn't float beside the tree.
fn drop_stray_leaves(
    voxels: &mut Vec<(i16, i16, i16, Block)>,
    width: i32,
    height: i32,
    length: i32,
) {
    let mut todo: Vec<usize> = (0..voxels.len()).filter(|&k| is_log(voxels[k].3)).collect();
    if todo.is_empty() {
        return;
    }
    let cell = |x: i32, y: i32, z: i32| ((y * length + z) * width + x) as usize;
    let mut grid = vec![u32::MAX; (width * height * length) as usize];
    for (k, v) in voxels.iter().enumerate() {
        grid[cell(v.0.into(), v.1.into(), v.2.into())] = k as u32;
    }
    let mut linked = vec![false; voxels.len()];
    for &k in &todo {
        linked[k] = true;
    }
    while let Some(k) = todo.pop() {
        let (x, y, z) = (
            i32::from(voxels[k].0),
            i32::from(voxels[k].1),
            i32::from(voxels[k].2),
        );
        for ny in (y - CROWN_REACH).max(0)..=(y + CROWN_REACH).min(height - 1) {
            for nz in (z - CROWN_REACH).max(0)..=(z + CROWN_REACH).min(length - 1) {
                for nx in (x - CROWN_REACH).max(0)..=(x + CROWN_REACH).min(width - 1) {
                    let j = grid[cell(nx, ny, nz)];
                    if j != u32::MAX && !linked[j as usize] {
                        linked[j as usize] = true;
                        todo.push(j as usize);
                    }
                }
            }
        }
    }
    let mut k = 0;
    voxels.retain(|_| {
        k += 1;
        linked[k - 1]
    });
}

/// Rotate a schematic cell offset `(x, z)` by `k` quarter-turns clockwise (k in 0..=3).
pub fn rotate_xz(x: i32, z: i32, w: i32, l: i32, k: u8) -> (i32, i32) {
    match k & 3 {
        0 => (x, z),
        1 => (l - 1 - z, x),
        2 => (w - 1 - x, l - 1 - z),
        _ => (z, w - 1 - x),
    }
}

/// Min corner of the `s`-block slot cell holding (x, z). Each row of cells is shifted along x
/// by its own amount, so slots line up in no column.
pub fn slot_cell(x: i32, z: i32, s: i32) -> (i32, i32) {
    let s = s.max(1);
    let cz = z.div_euclid(s);
    let shift =
        (crate::land_cover::coord_hash(cz.wrapping_mul(0x3d3d) + 5, 0x5107) % s as u64) as i32;
    ((x - shift).div_euclid(s) * s + shift, cz * s)
}

/// Trunk slot with an explicit spacing `s` (blocks). Pure function of (x,z) so it is seam-safe.
/// It wanders over the cell but for its last row and column, so neighbours keep a block apart.
pub fn trunk_slot_s(x: i32, z: i32, s: i32) -> (i32, i32) {
    let s = s.max(1);
    let (x0, z0) = slot_cell(x, z, s);
    let h =
        crate::land_cover::coord_hash(x0.wrapping_mul(0x1f1f) + 17, z0.wrapping_mul(0x2b2b) + 91);
    let reach = (s - 1).max(1) as u64;
    (x0 + (h % reach) as i32, z0 + ((h / reach) % reach) as i32)
}

/// One of the nine leaf types `map_block` can emit (vine/moss map to OAK_LEAVES).
fn is_leaf(b: Block) -> bool {
    matches!(
        b,
        OAK_LEAVES
            | BIRCH_LEAVES
            | SPRUCE_LEAVES
            | DARK_OAK_LEAVES
            | JUNGLE_LEAVES
            | ACACIA_LEAVES
            | CHERRY_LEAVES
            | MANGROVE_LEAVES
            | AZALEA_LEAVES
    )
}

impl Schematic {
    /// True if the model has any leaf voxel. Log-only models (cacti, snags) are skipped at load.
    pub fn has_leaves(&self) -> bool {
        self.voxels.iter().any(|&(_, _, _, b)| is_leaf(b))
    }
}

/// One of the eight trunk log types `map_block` can emit.
fn is_log(b: Block) -> bool {
    crate::ground_decoration::WOOD.contains(&b)
}

/// Roots stay clear of both open water and water the land cover predicts
/// will be carved later.
fn root_over_water(editor: &WorldEditor, x: i32, z: i32) -> bool {
    editor.is_lc_water(x, z) || editor.check_for_block(x, 0, z, Some(&[WATER]))
}

/// The roots must stay on land and the wood out of the headroom over columns
/// `keep_off` names. A wet trunk sends the picker to the next turn or model
/// before it can leave an unsupported crown. High branches may overhang water.
pub fn low_wood_clear(
    editor: &WorldEditor,
    schem: &Schematic,
    rot: u8,
    ax: i32,
    az: i32,
    keep_off: impl Fn(i32, i32) -> bool,
    base_y: impl Fn() -> i32,
) -> bool {
    let mut base = None;
    let (fw, fl) = if rot & 1 == 0 {
        (schem.width, schem.length)
    } else {
        (schem.length, schem.width)
    };
    let (cx, cz) = ((fw - 1) / 2, (fl - 1) / 2);
    schem.wood_columns.iter().all(|&(vx, vz, vy)| {
        let (rx, rz) = rotate_xz(vx.into(), vz.into(), schem.width, schem.length, rot);
        let (wx, wz) = (ax + rx - cx, az + rz - cz);
        let vy = i32::from(vy);
        let root_level = vy <= schem.min_log_vy + ROOT_BASE_VY;
        if root_level && root_over_water(editor, wx, wz) {
            return false;
        }
        if !keep_off(wx, wz) {
            return true;
        }
        // A trunk or root column is drawn down to its own ground, wherever the base sits;
        // a branch keeps its height. Wood higher in the column is higher still.
        let bottom = if root_level {
            i32::MIN
        } else {
            *base.get_or_insert_with(&base_y) + vy
        };
        !crate::element_processing::tree::in_headroom(editor, wx, bottom, wz)
    })
}

/// Whether any wood of the model, anchored at (ax, az), stands in a column `held` names.
pub fn wood_in(
    schem: &Schematic,
    rot: u8,
    ax: i32,
    az: i32,
    held: impl Fn(i32, i32) -> bool,
) -> bool {
    let (fw, fl) = if rot & 1 == 0 {
        (schem.width, schem.length)
    } else {
        (schem.length, schem.width)
    };
    let (cx, cz) = ((fw - 1) / 2, (fl - 1) / 2);
    schem.wood_columns.iter().any(|&(vx, vz, _)| {
        let (rx, rz) = rotate_xz(vx.into(), vz.into(), schem.width, schem.length, rot);
        held(ax + rx - cx, az + rz - cz)
    })
}

/// Whether any block of the model, stamped at (`anchor_x`, `anchor_z`) turned by
/// `rot` as [`place_schematic_tree`] stamps it, stands over a column `kept`
/// holds. Its footprint is checked first, so a model nowhere near costs little.
pub fn covers_any(
    schem: &Schematic,
    rot: u8,
    anchor_x: i32,
    anchor_z: i32,
    kept: &crate::floodfill_cache::CoordinateBitmap,
) -> bool {
    let (fw, fl) = if rot & 1 == 0 {
        (schem.width, schem.length)
    } else {
        (schem.length, schem.width)
    };
    let (x0, z0) = (anchor_x - (fw - 1) / 2, anchor_z - (fl - 1) / 2);
    kept.any_in(x0, z0, x0 + fw - 1, z0 + fl - 1)
        && schem.voxels.iter().any(|&(vx, _, vz, _)| {
            let (rx, rz) = rotate_xz(i32::from(vx), i32::from(vz), schem.width, schem.length, rot);
            kept.contains(x0 + rx, z0 + rz)
        })
}

/// Max blocks above the schem floor for a log column to count as a ground-rooted trunk base.
const ROOT_BASE_VY: i32 = 2;
/// Blocks of clear air between open water and an overhanging branch.
const WATER_HEADROOM: i32 = 3;
/// Safety bound on how far a real trunk root may reach down (only bites tile-seam deltas).
const ROOT_MAX: i32 = 64;

/// Stamp a schematic centred on (anchor_x, anchor_z), base row at base_y, rotated by rot. Seam-safe.
#[allow(clippy::too_many_arguments)]
pub fn place_schematic_tree(
    editor: &mut WorldEditor,
    schem: &Schematic,
    anchor_x: i32,
    anchor_z: i32,
    base_y: i32,
    rot: u8,
    blacklist: &[Block],
    footprints: Option<&crate::floodfill_cache::BuildingFootprintBitmap>,
    y_offset: i32,
) {
    let (fw, fl) = if rot & 1 == 0 {
        (schem.width, schem.length)
    } else {
        (schem.length, schem.width)
    };
    let cx = (fw - 1) / 2;
    let cz = (fl - 1) / 2;
    let min_log_vy = schem.min_log_vy;

    // Building top per column, sampled before stamping so the model cannot occlude itself.
    // Only built when the footprint actually overlaps a building, so distant trees pay nothing.
    let top_probe_y = base_y + schem.height;
    let reach = crate::element_processing::tree::EAVE_REACH;
    // Per column: the building top, and whether it is an eave, which spares the trunk.
    let roof_tops: Option<Vec<(i32, bool)>> = footprints
        .filter(|fp| {
            (-reach..fw + reach).any(|rx| {
                (-reach..fl + reach).any(|rz| fp.contains(anchor_x + rx - cx, anchor_z + rz - cz))
            })
        })
        .map(|fp| {
            let mut tops = vec![(i32::MIN, false); (fw * fl).max(0) as usize];
            for rx in 0..fw {
                for rz in 0..fl {
                    let (wx, wz) = (anchor_x + rx - cx, anchor_z + rz - cz);
                    if fp.contains(wx, wz) {
                        // Nothing stamped in a footprint column: cull the whole column.
                        tops[(rx * fl + rz) as usize].0 = editor
                            .highest_block_between(wx, wz, base_y, top_probe_y)
                            .unwrap_or(top_probe_y);
                    } else if let Some(y) = crate::element_processing::tree::eave_top(
                        editor,
                        fp,
                        wx,
                        wz,
                        base_y,
                        top_probe_y,
                    ) {
                        tops[(rx * fl + rz) as usize] = (y, true);
                    }
                }
            }
            tops
        });

    let mut trunk_bottom: HashMap<(i32, i32), (i32, Block)> =
        HashMap::with_capacity((schem.width * schem.length).max(0) as usize);
    // Lowest log at or above the base, per column: below it lie only roots.
    let mut base_logs: HashMap<(i32, i32), (i32, Block)> = HashMap::new();
    // Each log this stamp wrote and what it replaced, put back if a cull leaves it hanging.
    let mut wrote_wood: Vec<Replaced> = Vec::new();
    let mut cut = false;
    for &(vx, vy, vz, block) in &schem.voxels {
        let (vx, vy, vz) = (i32::from(vx), i32::from(vy), i32::from(vz));
        let (rx, rz) = rotate_xz(vx, vz, schem.width, schem.length, rot);
        let wx = anchor_x + rx - cx;
        let wz = anchor_z + rz - cz;
        if editor.in_drawn(wx, wz) {
            cut |= is_log(block);
            continue;
        }
        // Cull only at or below the building top so canopies drape over low roofs.
        if let Some(tops) = &roof_tops {
            let (top, eave) = tops[(rx * fl + rz) as usize];
            if base_y + vy <= top && !(eave && is_log(block)) {
                cut |= is_log(block);
                continue;
            }
        }
        // Leaves overhang water but stay off the surface and out of road headroom.
        if !is_log(block)
            && (editor.check_for_block_absolute(wx, base_y + vy - 1, wz, Some(&[WATER]), None)
                || crate::element_processing::tree::in_headroom(editor, wx, base_y + vy, wz))
        {
            continue;
        }
        if is_log(block) {
            let wet = if vy <= min_log_vy + ROOT_BASE_VY {
                root_over_water(editor, wx, wz)
            } else {
                // A level lake can fill above terrain. Check the actual
                // water under the branch, keeping submerged wood out too.
                let ground = editor.get_ground_level(wx, wz);
                let y = base_y + vy;
                editor.column_holds(
                    WATER,
                    wx,
                    wz,
                    (y - WATER_HEADROOM).max(ground),
                    (y - 1).max(ground),
                )
            };
            if wet {
                cut = true;
                continue;
            }
        }
        let wrote = if is_log(block) {
            let wy = base_y + vy;
            let before = editor
                .get_block_absolute(wx, wy, wz)
                .map(|b| BlockWithProperties::new(b, editor.block_properties_absolute(wx, wy, wz)));
            let wood = BlockWithProperties::simple(block);
            let wrote = editor.try_set_block_with_properties_absolute(
                wood,
                wx,
                wy,
                wz,
                None,
                Some(blacklist),
            );
            // Another tree's wood stays that tree's, whatever this one prunes.
            if wrote && !before.as_ref().is_some_and(|b| is_log(b.block)) {
                wrote_wood.push(((wx, wy, wz), before));
            }
            cut |= !wrote;
            wrote
        } else {
            // A leaf never takes the place of an eave, sill or hood.
            editor.try_set_block_absolute_if(block, wx, base_y + vy, wz, |b| {
                !blacklist.iter().any(|k| k.id() == b.id())
                    && !crate::element_processing::tree::is_trim(b)
            })
        };
        // Taking the ground or a plant's foot, the tree leaves nothing standing on it.
        if wrote {
            let above = editor.get_block_absolute(wx, base_y + vy + 1, wz);
            if above.is_some_and(crate::ground_decoration::is_undergrowth) {
                editor.set_block_absolute(AIR, wx, base_y + vy + 1, wz, Some(LOOSE_PLANTS), None);
                if above.is_some_and(|b| PLANT_LOWER_HALVES.contains(&b)) {
                    let upper = crate::ground_decoration::STACKED_PLANT_PARTS;
                    editor.set_block_absolute(AIR, wx, base_y + vy + 2, wz, Some(upper), None);
                }
            }
        }
        if is_log(block) {
            let wy = base_y + vy;
            // Undergrowth already standing right under the wood would read as
            // having taken its place. Leaves are the tree's own and stay.
            if editor
                .get_block_absolute(wx, wy - 1, wz)
                .is_some_and(crate::ground_decoration::is_undergrowth)
            {
                editor.set_block_absolute(AIR, wx, wy - 1, wz, Some(LOOSE_PLANTS), None);
                editor.set_block_absolute(AIR, wx, wy - 2, wz, Some(PLANT_LOWER_HALVES), None);
            }
            if vy >= 0 {
                base_logs
                    .entry((wx, wz))
                    .and_modify(|e| {
                        if wy < e.0 {
                            *e = (wy, block);
                        }
                    })
                    .or_insert((wy, block));
            }
            trunk_bottom
                .entry((wx, wz))
                .and_modify(|e| {
                    if wy < e.0 {
                        *e = (wy, block);
                    }
                })
                .or_insert((wy, block));
        }
    }
    // Root pass: extend ground-rooted trunk columns down to local ground so they don't float on slopes.
    let min_log_vy = trunk_bottom
        .values()
        .map(|(top, _)| top - base_y)
        .min()
        .unwrap_or(0);
    // Root flare must not eat paving. Blacklisting the road surfaces stops the
    // flare at the plaza instead of replacing it, which is also what a street
    // tree standing on paving wants.
    let mut root_blacklist: Vec<Block> = blacklist.to_vec();
    root_blacklist.extend_from_slice(&[
        BLACK_CONCRETE,
        GRAY_CONCRETE_POWDER,
        CYAN_TERRACOTTA,
        GRAY_CONCRETE,
        LIGHT_GRAY_CONCRETE,
        DIRT_PATH,
        COBBLED_DEEPSLATE,
    ]);
    for ((wx, wz), (top, log)) in trunk_bottom {
        if top - base_y > min_log_vy + ROOT_BASE_VY {
            continue;
        }
        let gy = editor.get_absolute_y(wx, y_offset, wz);
        if top <= gy || root_over_water(editor, wx, wz) {
            continue;
        }
        let from = (top - 1 - ROOT_MAX).max(gy);
        let to = top - 1;
        for wy in from..=to {
            editor.set_block_absolute(log, wx, wy, wz, None, Some(&root_blacklist));
        }
    }
    // Roots below the base make the pass above skip trunk columns that start a
    // few blocks up a slope, where the ground falls away from the base. A column
    // whose wood starts at the trunk's base height is trunk or root flare, so it
    // goes down to its own ground, before undergrowth can take the gap and read
    // as a plant in place of the wood. Branches start higher and stay put.
    const TRUNK_GAP_MAX: i32 = 3;
    let trunk_base_y = base_logs.values().map(|&(wy, _)| wy).min();
    for ((wx, wz), (bottom, log)) in base_logs {
        if Some(bottom) != trunk_base_y {
            continue;
        }
        let gy = editor.get_absolute_y(wx, y_offset, wz);
        if !(1..=TRUNK_GAP_MAX).contains(&(bottom - gy)) || root_over_water(editor, wx, wz) {
            continue;
        }
        for wy in gy..bottom {
            editor.set_block_absolute(log, wx, wy, wz, None, Some(&root_blacklist));
        }
    }
    if cut {
        let model_wood: Vec<(i32, i32, i32)> = schem
            .voxels
            .iter()
            .filter(|v| is_log(v.3))
            .map(|&(vx, vy, vz, _)| {
                let (rx, rz) =
                    rotate_xz(i32::from(vx), i32::from(vz), schem.width, schem.length, rot);
                (
                    anchor_x + rx - cx,
                    base_y + i32::from(vy),
                    anchor_z + rz - cz,
                )
            })
            .collect();
        let root_top = base_y + schem.min_log_vy + ROOT_BASE_VY;
        prune_cut_wood(editor, &model_wood, &wrote_wood, root_top);
    }
}

/// A log's cell and the block the log replaced there.
type Replaced = ((i32, i32, i32), Option<BlockWithProperties>);

/// Puts back what the logs replaced where a cull left them cut off from the trunk.
fn prune_cut_wood(
    editor: &mut WorldEditor,
    model: &[(i32, i32, i32)],
    wrote: &[Replaced],
    root_top: i32,
) {
    type Cells = std::collections::HashSet<(i32, i32, i32), BuildHasherDefault<CoordHasher>>;
    let nodes: Cells = model.iter().copied().collect();
    let standing: Cells = nodes
        .iter()
        .copied()
        .filter(|&(x, y, z)| editor.get_block_absolute(x, y, z).is_some_and(is_log))
        .collect();
    if !standing.iter().any(|p| p.1 <= root_top) {
        return;
    }
    // Wood on a roof or wall, or touching another tree's, is held like the trunk's foot.
    let rests = |&(x, y, z): &(i32, i32, i32)| {
        let on = editor.get_block_absolute(x, y - 1, z).is_some_and(|b| {
            !is_log(b) && !b.name().ends_with("_leaves") && !LOOSE_PLANTS.contains(&b) && b != WATER
        });
        on || (-1..=1).any(|dx| {
            (-1..=1).any(|dy| {
                (-1..=1).any(|dz| {
                    let n = (x + dx, y + dy, z + dz);
                    !nodes.contains(&n)
                        && editor.get_block_absolute(n.0, n.1, n.2).is_some_and(is_log)
                })
            })
        })
    };
    let seeds: Vec<(i32, i32, i32)> = standing
        .iter()
        .copied()
        .filter(|p| p.1 <= root_top || rests(p))
        .collect();
    let reach = |over: &Cells, seeds: Vec<(i32, i32, i32)>| {
        let mut seen: Cells = seeds.into_iter().collect();
        let mut todo: Vec<(i32, i32, i32)> = seen.iter().copied().collect();
        while let Some((x, y, z)) = todo.pop() {
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        let n = (x + dx, y + dy, z + dz);
                        if over.contains(&n) && seen.insert(n) {
                            todo.push(n);
                        }
                    }
                }
            }
        }
        seen
    };
    let held = reach(&standing, seeds);
    let foot = nodes.iter().copied().filter(|p| p.1 <= root_top).collect();
    let drawn = reach(&nodes, foot);
    for ((x, y, z), before) in wrote {
        let p = (*x, *y, *z);
        if !drawn.contains(&p) || held.contains(&p) || !standing.contains(&p) {
            continue;
        }
        match before {
            // A plant's half would come back over the cell the log emptied under it.
            Some(b) if b.block.name().ends_with("_leaves") || !LOOSE_PLANTS.contains(&b.block) => {
                editor.set_block_with_properties_absolute(b.clone(), *x, *y, *z, None, Some(&[]))
            }
            // Cleared, so a halo copy cannot fill the cell again at the merge.
            _ => editor.clear_block_absolute(*x, *y, *z),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wide trunk is judged by all its columns, not the model's middle; a leaf is not wood.
    #[test]
    fn low_wood_is_checked_on_every_trunk_column() {
        use crate::block_definitions::{OAK_LEAVES, OAK_LOG};
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;
        use crate::floodfill_cache::SealedSurfaceBitmap;
        use std::sync::Arc;

        let xzbbox = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        let mut sealed = SealedSurfaceBitmap::new(&xzbbox);
        sealed.set(17, 16);
        sealed.set(16, 18);
        editor.set_sealed_surface(Arc::new(sealed));
        // 3 x 3 model: a two-column trunk in the middle and on its east side, a leaf to the south.
        let voxels = vec![
            (1, 0, 1, OAK_LOG),
            (2, 0, 1, OAK_LOG),
            (1, 1, 1, OAK_LOG),
            (1, 0, 2, OAK_LEAVES),
        ];
        let schem = Schematic {
            width: 3,
            height: 4,
            length: 3,
            wood_columns: lowest_wood(&voxels),
            voxels,
            min_log_vy: 0,
            leaf_columns: 1,
        };
        let paved = |x: i32, z: i32| editor.surface_is_sealed(x, z);
        // Anchored at (16, 16) the east trunk column lands on the paving at (17, 16).
        assert!(!low_wood_clear(&editor, &schem, 0, 16, 16, paved, || 1));
        // Turned twice, the second trunk column stands west of the middle, on open ground.
        assert!(low_wood_clear(&editor, &schem, 2, 16, 16, paved, || 1));
        // Anchored one row south, the leaf sits over the paving at (16, 18) but no wood does.
        let under_the_leaf = |x: i32, z: i32| (x, z) == (16, 18);
        assert!(low_wood_clear(
            &editor,
            &schem,
            0,
            16,
            17,
            under_the_leaf,
            || 1
        ));
    }

    #[test]
    fn a_bank_tree_turns_its_roots_away_from_water_but_keeps_its_overhang() {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;

        let bounds = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let area = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        // The middle stands on the bank. The trunk rises to its east, a high
        // branch reaches south, and leaves overhang the north side.
        let voxels = vec![
            (1, 0, 1, OAK_LOG),
            (2, 0, 1, OAK_LOG),
            (2, 1, 1, OAK_LOG),
            (2, 2, 1, OAK_LOG),
            (1, 3, 1, OAK_LOG),
            (1, 3, 2, OAK_LOG),
            (1, 4, 0, OAK_LEAVES),
            (2, 4, 1, OAK_LEAVES),
        ];
        let schem = Schematic {
            width: 3,
            height: 5,
            length: 3,
            wood_columns: lowest_wood(&voxels),
            voxels,
            min_log_vy: 0,
            leaf_columns: 2,
        };
        // East water would cut the trunk. South water is safely below the
        // high branch, so the tree keeps its original orientation.
        for (x, z, turn) in [(17, 16, 1), (16, 17, 0)] {
            let mut editor = WorldEditor::new(std::env::temp_dir(), &bounds, area);
            editor.set_block_absolute(WATER, x, 0, z, None, None);
            let fits = |_, r| low_wood_clear(&editor, &schem, r, 16, 16, |_, _| false, || 1);
            assert_eq!(crate::trees::region::turn_to_fit(0, 0, &fits), Some(turn));
            place_schematic_tree(&mut editor, &schem, 16, 16, 1, turn, &[], None, 1);
            assert_eq!(editor.get_block_absolute(x, 0, z), Some(WATER));
            assert!((1..=3).all(|y| !editor.block_exists_absolute(x, y, z)));
            for &(vx, vy, vz, b) in &schem.voxels {
                let (dx, dz) = rotate_xz(vx.into(), vz.into(), 3, 3, turn);
                assert_eq!(
                    editor.get_block_absolute(15 + dx, 1 + i32::from(vy), 15 + dz),
                    Some(b)
                );
            }
        }

        // Lowering the branch or raising the water both cost headroom.
        // The last case has a shallow bed above the terrain.
        for (base, bottom, surface) in [(0, 0, 0), (1, 0, 1), (1, 2, 2)] {
            let mut editor = WorldEditor::new(std::env::temp_dir(), &bounds, area);
            for y in bottom..=surface {
                editor.set_block_absolute(WATER, 16, y, 17, None, None);
            }
            place_schematic_tree(&mut editor, &schem, 16, 16, base, 0, &[], None, 1);
            assert_eq!(editor.get_block_absolute(16, surface, 17), Some(WATER));
            assert!((surface + 1..=base + 3).all(|y| !editor.block_exists_absolute(16, y, 17)));
        }
    }

    #[test]
    fn a_branch_level_with_the_trunk_base_is_not_filled_down_over_water() {
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;

        let bounds = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let area = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &bounds, area);
        // The roots run below the base, putting the branch in the row the
        // second root pass extends down to terrain on dry ground.
        let mut voxels = (-3..=0).map(|y| (1, y, 0, OAK_LOG)).collect::<Vec<_>>();
        voxels.extend([(0, 0, 0, OAK_LOG), (2, 0, 0, OAK_LOG)]);
        let schem = Schematic {
            width: 3,
            height: 1,
            length: 1,
            wood_columns: lowest_wood(&voxels),
            voxels,
            min_log_vy: -3,
            leaf_columns: 0,
        };
        editor.set_block_absolute(WATER, 17, 0, 16, None, None);
        place_schematic_tree(&mut editor, &schem, 16, 16, 4, 0, &[], None, 1);
        assert_eq!(editor.get_block_absolute(17, 4, 16), Some(OAK_LOG));
        assert!((1..=3).all(|y| !editor.block_exists_absolute(17, y, 16)));
        assert!((1..=3).all(|y| editor.get_block_absolute(15, y, 16) == Some(OAK_LOG)));
    }

    // Any column of a wide trunk in a held column is found, at the turn the model is stamped.
    #[test]
    fn wood_in_finds_each_column_of_a_wide_trunk() {
        use crate::block_definitions::{OAK_LEAVES, OAK_LOG};
        let trunk = [(2, 2), (3, 2), (2, 3), (3, 3)];
        let mut voxels: Vec<(i16, i16, i16, Block)> =
            trunk.iter().map(|&(x, z)| (x, 0, z, OAK_LOG)).collect();
        voxels.push((4, 3, 2, OAK_LEAVES));
        let schem = Schematic {
            width: 5,
            height: 4,
            length: 5,
            wood_columns: lowest_wood(&voxels),
            voxels,
            min_log_vy: 0,
            leaf_columns: 1,
        };
        let only = |cell: (i32, i32)| move |x: i32, z: i32| (x, z) == cell;
        for (x, z) in [(10, 10), (11, 10), (10, 11), (11, 11)] {
            assert!(wood_in(&schem, 0, 10, 10, only((x, z))));
        }
        assert!(!wood_in(&schem, 0, 10, 10, only((12, 10))), "a leaf column");
        assert!(!wood_in(&schem, 0, 10, 10, only((9, 11))));
        assert!(wood_in(&schem, 1, 10, 10, only((9, 11))));
    }

    /// A trunk base left hanging above lower ground goes down to it, even when
    /// roots below the base hid it from the root pass; a low branch stays a
    /// branch, and undergrowth under it is cleared.
    #[test]
    fn trunks_reach_their_ground_and_branches_do_not() {
        use crate::block_definitions::{GRASS, OAK_LOG, RED_FLOWER};
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;

        let xzbbox = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        // Ground at 0 everywhere, so a base of 3 hangs the trunk two blocks up.
        let schem = Schematic {
            width: 3,
            height: 6,
            length: 1,
            voxels: vec![
                (0, 0, 0, OAK_LOG),
                (0, 1, 0, OAK_LOG),
                (0, 2, 0, OAK_LOG),
                (1, -3, 0, OAK_LOG),
                (2, 2, 0, OAK_LOG),
            ],
            min_log_vy: -3,
            leaf_columns: 0,
            wood_columns: Vec::new(),
        };
        editor.set_block_absolute(GRASS, 10, 1, 10, None, None);
        editor.set_block_absolute(RED_FLOWER, 12, 4, 10, None, None);
        place_schematic_tree(&mut editor, &schem, 11, 10, 3, 0, &[], None, 1);

        for y in 1..=2 {
            assert!(
                editor.check_for_block_absolute(10, y, 10, Some(&[OAK_LOG]), None),
                "trunk gap at y={y}"
            );
        }
        for y in 1..=3 {
            assert!(
                !editor.block_exists_absolute(12, y, 10),
                "branch post at y={y}"
            );
        }
        assert!(
            !editor.block_exists_absolute(12, 4, 10),
            "undergrowth right under the branch is cleared"
        );
    }

    /// A branch a roof cut off from its trunk goes; wood the model holds apart stays.
    #[test]
    fn wood_a_roof_cuts_off_from_the_trunk_is_pruned() {
        use crate::block_definitions::{OAK_LOG, STONE};
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;

        let xzbbox = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        let schem = Schematic {
            width: 3,
            height: 7,
            length: 1,
            voxels: vec![
                (0, 0, 0, OAK_LOG),
                (0, 1, 0, OAK_LOG),
                (0, 2, 0, OAK_LOG),
                (0, 3, 0, OAK_LOG),
                (1, 3, 0, OAK_LOG),
                (2, 4, 0, OAK_LOG),
                (2, 6, 0, OAK_LOG),
            ],
            min_log_vy: 0,
            leaf_columns: 0,
            wood_columns: Vec::new(),
        };
        // A building at x 11 up to y 6 takes the branch's foot at (11, 6).
        let mut footprints = crate::floodfill_cache::BuildingFootprintBitmap::new(&xzbbox);
        footprints.set(11, 10);
        for y in 1..=6 {
            editor.set_block_absolute(STONE, 11, y, 10, None, None);
        }
        place_schematic_tree(&mut editor, &schem, 11, 10, 3, 0, &[], Some(&footprints), 1);

        assert!((3..=6).all(|y| editor.get_block_absolute(10, y, 10) == Some(OAK_LOG)));
        assert_eq!(editor.get_block_absolute(11, 6, 10), Some(STONE));
        assert_eq!(editor.get_block_absolute(12, 7, 10), None, "cut-off branch");
        assert_eq!(editor.get_block_absolute(12, 9, 10), Some(OAK_LOG));

        // A branch lying on the roof it reached over stays.
        let lying = Schematic {
            width: 3,
            height: 5,
            length: 1,
            voxels: vec![
                (0, 0, 0, OAK_LOG),
                (0, 1, 0, OAK_LOG),
                (0, 2, 0, OAK_LOG),
                (0, 3, 0, OAK_LOG),
                (1, 3, 0, OAK_LOG),
                (1, 4, 0, OAK_LOG),
            ],
            min_log_vy: 0,
            leaf_columns: 0,
            wood_columns: Vec::new(),
        };
        footprints.set(11, 20);
        for y in 1..=6 {
            editor.set_block_absolute(STONE, 11, y, 20, None, None);
        }
        place_schematic_tree(&mut editor, &lying, 11, 20, 3, 0, &[], Some(&footprints), 1);
        assert_eq!(editor.get_block_absolute(11, 7, 20), Some(OAK_LOG));
    }

    /// A pruned log gives back what it took; another tree's wood, in it or touching it, stays.
    #[test]
    fn pruning_leaves_what_other_trees_hold() {
        use crate::block_definitions::{BIRCH_LOG, OAK_LOG, STONE};
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;

        let xzbbox = XZBBox::rect_from_min_max(0, 0, 47, 47).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        let schem = Schematic {
            width: 3,
            height: 5,
            length: 1,
            voxels: vec![
                (0, 0, 0, OAK_LOG),
                (0, 1, 0, OAK_LOG),
                (0, 2, 0, OAK_LOG),
                (0, 3, 0, OAK_LOG),
                (1, 3, 0, OAK_LOG),
                (2, 4, 0, OAK_LOG),
            ],
            min_log_vy: 0,
            leaf_columns: 0,
            wood_columns: Vec::new(),
        };
        // Each row: a building at x 11 up to y 6 cuts the branch, which ends at (12, 7).
        let mut footprints = crate::floodfill_cache::BuildingFootprintBitmap::new(&xzbbox);
        for z in [10, 20, 30] {
            footprints.set(11, z);
            for y in 1..=6 {
                editor.set_block_absolute(STONE, 11, y, z, None, None);
            }
        }
        editor.set_block_absolute(BIRCH_LEAVES, 12, 7, 10, None, None);
        editor.set_block_absolute(BIRCH_LOG, 12, 7, 20, None, None);
        editor.set_block_absolute(BIRCH_LOG, 13, 8, 30, None, None);
        for z in [10, 20, 30] {
            place_schematic_tree(&mut editor, &schem, 11, z, 3, 0, &[], Some(&footprints), 1);
        }
        assert_eq!(editor.get_block_absolute(12, 7, 10), Some(BIRCH_LEAVES));
        assert!(editor.get_block_absolute(12, 7, 20).is_some_and(is_log));
        assert_eq!(editor.get_block_absolute(12, 7, 30), Some(OAK_LOG));
    }

    /// A leaf that takes the ground's place leaves no grass standing on it.
    #[test]
    fn a_leaf_in_the_ground_takes_the_grass_on_it() {
        use crate::block_definitions::{GRASS, GRASS_BLOCK, OAK_LOG};
        use crate::coordinate_system::cartesian::XZBBox;
        use crate::coordinate_system::geographic::LLBBox;

        let xzbbox = XZBBox::rect_from_min_max(0, 0, 31, 31).unwrap();
        let llbbox = LLBBox::new(54.6, 9.9, 54.61, 9.91).unwrap();
        let mut editor = WorldEditor::new(std::env::temp_dir(), &xzbbox, llbbox);
        let schem = Schematic {
            width: 3,
            height: 2,
            length: 1,
            voxels: vec![
                (1, 0, 0, OAK_LOG),
                (1, 1, 0, OAK_LOG),
                (2, 0, 0, OAK_LEAVES),
            ],
            min_log_vy: 0,
            leaf_columns: 1,
            wood_columns: Vec::new(),
        };
        editor.set_block_absolute(GRASS_BLOCK, 12, 1, 10, None, None);
        editor.set_block_absolute(GRASS, 12, 2, 10, None, None);
        place_schematic_tree(&mut editor, &schem, 11, 10, 1, 0, &[], None, 1);
        assert_eq!(editor.get_block_absolute(12, 1, 10), Some(OAK_LEAVES));
        assert_eq!(editor.get_block_absolute(12, 2, 10), None);
    }

    /// A gzipped Sponge v2 schematic of `w` x `h` x `l` from palette ids.
    fn schem_bytes(w: i16, h: i16, l: i16, palette: &[&str], ids: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut pal = HashMap::new();
        for (i, name) in palette.iter().enumerate() {
            pal.insert(name.to_string(), Value::Int(i as i32));
        }
        let mut root = HashMap::new();
        root.insert("Version".to_string(), Value::Int(2));
        root.insert("Width".to_string(), Value::Short(w));
        root.insert("Height".to_string(), Value::Short(h));
        root.insert("Length".to_string(), Value::Short(l));
        root.insert("Palette".to_string(), Value::Compound(pal));
        root.insert(
            "BlockData".to_string(),
            Value::ByteArray(fastnbt::ByteArray::new(
                ids.iter().map(|&b| b as i8).collect(),
            )),
        );
        let raw = fastnbt::to_bytes(&Value::Compound(root)).unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&raw).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn oversized_models_are_refused_before_their_blocks() {
        // The header alone decides: the block data is far too short for these sizes.
        let wide = schem_bytes(200, 4, 10, &["minecraft:oak_log"], &[0]);
        assert!(load_schem_within(&wide, 128, 256)
            .err()
            .unwrap()
            .contains("128 blocks wide"));
        let tall = schem_bytes(4, 300, 4, &["minecraft:oak_log"], &[0]);
        assert!(load_schem_within(&tall, 128, 256).is_err());
        let fits = schem_bytes(1, 2, 1, &["minecraft:oak_log"], &[0, 0]);
        assert!(load_schem_within(&fits, 128, 256).is_ok());
        // A bomb stops at the unpack cap.
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &vec![0u8; (MAX_RAW_BYTES + 1) as usize]).unwrap();
        let err = load_schem(&gz.finish().unwrap()).err().unwrap();
        assert!(err.contains("unpacks to over"), "{err}");
    }

    // Model files pad empty rows on top. The height is what the tree fills, so a
    // 3-block tree in a 6-row file sits in the small tier, not the medium one.
    #[test]
    fn height_is_the_tree_not_the_file() {
        // 1 x 6 x 1: log, log, leaves, then three rows of air.
        let bytes = schem_bytes(
            1,
            6,
            1,
            &["minecraft:air", "minecraft:oak_log", "minecraft:oak_leaves"],
            &[1, 1, 2, 0, 0, 0],
        );
        let schem = load_schem(&bytes).unwrap();
        assert_eq!(schem.height, 3);
        assert_eq!(schem.leaf_columns, 1);
        assert_eq!(
            crate::trees::tree_library::size_for_height(schem.height),
            crate::trees::tree_library::TreeSize::Small
        );
    }

    // A leaf one air block off the crown is crown; a bit left floating further off
    // in the model file is not part of the tree.
    #[test]
    fn stray_leaves_far_from_the_tree_are_dropped() {
        // 1 x 8 x 1: log, log, leaves, air, leaves, air, air, leaves.
        let bytes = schem_bytes(
            1,
            8,
            1,
            &["minecraft:air", "minecraft:oak_log", "minecraft:oak_leaves"],
            &[1, 1, 2, 0, 2, 0, 0, 2],
        );
        let schem = load_schem(&bytes).unwrap();
        let ys: Vec<i16> = schem.voxels.iter().map(|v| v.1).collect();
        assert_eq!(ys, vec![0, 1, 2, 4]);
        assert_eq!(schem.height, 5);
    }

    // Every log inside the crown gets a leaf on top, whatever the hole over it; what hangs
    // under the crown, limbs, stacked limbs and a root flare, stays bare.
    #[test]
    fn a_log_in_the_crown_never_shows_its_top() {
        // 3 wide, 1 long, rows from the ground: trunk up the middle, a flare stub right of
        // it, two stacked limbs on the left under the crown, which starts at y 9; a stub at
        // y 10 on the right with three blocks of air over it.
        let mut rows = [[0u8, 1, 0]; 16];
        rows[0] = [0, 1, 1];
        rows[4] = [1, 1, 0];
        rows[6] = [1, 1, 0];
        rows[9] = [2, 1, 2];
        rows[10] = [0, 1, 1];
        rows[14] = [2, 1, 2];
        rows[15] = [2, 2, 2];
        let palette = ["minecraft:air", "minecraft:oak_log", "minecraft:oak_leaves"];
        let load = |rows: &[[u8; 3]]| {
            let ids: Vec<u8> = rows.iter().flatten().copied().collect();
            load_schem(&schem_bytes(3, rows.len() as i16, 1, &palette, &ids)).unwrap()
        };
        let schem = load(&rows);
        let at = |x: i16, y: i16| {
            schem
                .voxels
                .iter()
                .find(|v| (v.0, v.1) == (x, y))
                .map(|v| v.3)
        };
        assert_eq!(at(2, 11), Some(OAK_LEAVES), "a stub in the crown is capped");
        assert_eq!(at(2, 1), None, "the flare keeps its bare top");
        assert_eq!(at(0, 5), None, "a limb under the crown stays bare");
        assert_eq!(at(0, 7), None, "so does one stacked over it");

        // A bush with leaves down to the ground: its open top is in the crown.
        let bush = load(&[[2, 0, 2], [2, 1, 2], [2, 1, 2], [0, 1, 0]]);
        assert!(
            bush.voxels.contains(&(1, 4, 0, OAK_LEAVES)),
            "the open top is capped"
        );

        // Wood alone, a snag: nothing is added.
        let snag = load(&[[0, 1, 0]; 6]);
        assert_eq!(snag.voxels.len(), 6);
    }

    #[test]
    fn rotation_corners_and_bounds() {
        let (w, l) = (3, 5);
        assert_eq!(rotate_xz(0, 0, w, l, 0), (0, 0));
        assert_eq!(rotate_xz(0, 0, w, l, 2), (w - 1, l - 1));
        for x in 0..w {
            for z in 0..l {
                let (rx, rz) = rotate_xz(x, z, w, l, 1);
                assert!((0..l).contains(&rx) && (0..w).contains(&rz));
                let (rx3, rz3) = rotate_xz(x, z, w, l, 3);
                assert!((0..l).contains(&rx3) && (0..w).contains(&rz3));
            }
        }
    }

    #[test]
    fn varint_decode() {
        assert_eq!(decode_varints(&[0x00]), vec![0]);
        assert_eq!(decode_varints(&[0x7F]), vec![127]);
        assert_eq!(decode_varints(&[0x80, 0x01]), vec![128]);
        assert_eq!(decode_varints(&[0xAC, 0x02]), vec![300]);
        assert_eq!(decode_varints(&[0x01, 0x80, 0x01]), vec![1, 128]);
    }

    #[test]
    fn block_mapping_keeps_logs_and_leaves() {
        assert!(map_block("minecraft:oak_log[axis=y]").is_some());
        assert!(map_block("minecraft:spruce_leaves[distance=7,persistent=false]").is_some());
        assert!(map_block("oak_wood").is_some());
        assert!(map_block("minecraft:flowering_azalea_leaves").is_some());
        assert!(map_block("minecraft:stripped_jungle_log").is_some());
        assert!(map_block("minecraft:pale_oak_log").is_some());
        assert!(map_block("minecraft:mangrove_roots").is_some());
        assert!(map_block("minecraft:bamboo_block").is_some());
        assert!(map_block("minecraft:vine").is_some()); // canopy foliage, kept as leaves
    }

    #[test]
    fn has_leaves_rejects_logs_only() {
        let cactus = Schematic {
            width: 1,
            height: 3,
            length: 1,
            voxels: vec![(0, 0, 0, JUNGLE_LOG), (0, 1, 0, JUNGLE_LOG)],
            min_log_vy: 0,
            leaf_columns: 0,
            wood_columns: Vec::new(),
        };
        assert!(!cactus.has_leaves());
        let tree = Schematic {
            width: 1,
            height: 2,
            length: 1,
            voxels: vec![(0, 0, 0, OAK_LOG), (0, 1, 0, OAK_LEAVES)],
            min_log_vy: 0,
            leaf_columns: 0,
            wood_columns: Vec::new(),
        };
        assert!(tree.has_leaves());
    }

    #[test]
    fn block_mapping_drops_unwanted() {
        assert!(map_block("minecraft:air").is_none());
        assert!(map_block("minecraft:creaking_heart").is_none());
        assert!(map_block("minecraft:short_grass").is_none());
        assert!(map_block("minecraft:cocoa[age=2]").is_none());
    }

    #[test]
    fn trunk_slots_stay_at_least_one_block_apart() {
        for s in [3, 4, 5, 6, 7] {
            let mut slots = std::collections::HashSet::new();
            for x in -40..40 {
                for z in -40..40 {
                    let slot = trunk_slot_s(x, z, s);
                    // A column's slot lies in its own cell.
                    let (x0, z0) = slot_cell(x, z, s);
                    assert!((x0..x0 + s).contains(&slot.0) && (z0..z0 + s).contains(&slot.1));
                    slots.insert(slot);
                }
            }
            let v: Vec<(i32, i32)> = slots.into_iter().collect();
            for i in 0..v.len() {
                for j in (i + 1)..v.len() {
                    let (dx, dz) = ((v[i].0 - v[j].0).abs(), (v[i].1 - v[j].1).abs());
                    assert!(
                        dx.max(dz) >= 2,
                        "s {s}: slots {:?} and {:?} touch",
                        v[i],
                        v[j]
                    );
                }
            }
        }
    }

    #[test]
    fn trunk_slots_form_no_grid() {
        // Over a field of cells, slots take many offsets in their cell and rows don't line up.
        let s = 5;
        let (mut offsets, mut columns) = (
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        );
        for cz in 0..40 {
            for cx in 0..40 {
                let (x, z) = (cx * s, cz * s);
                let (x0, z0) = slot_cell(x, z, s);
                let slot = trunk_slot_s(x, z, s);
                offsets.insert((slot.0 - x0, slot.1 - z0));
                columns.insert(x0.rem_euclid(s));
            }
        }
        assert!(offsets.len() >= 12, "{} offsets", offsets.len());
        assert_eq!(columns.len(), s as usize, "row shifts");
    }
}
