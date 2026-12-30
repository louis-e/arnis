//! Writes a locked filled-map item showing the whole generated world (Java only).

use crate::coordinate_system::cartesian::XZBBox;
use crate::decals::render::{render as render_decal, PreviewRaster};
use crate::decals::DecalRegistry;
use crate::map_item_palette::{nearest_map_color, TRANSPARENT};
use crate::map_renderer::PreviewAccumulator;
use crate::progress::emit_gui_progress_update;
use crate::world_utils::{singleplayer_file, WorldLayout};
use fastnbt::{ByteArray, Value};
use flate2::read::GzDecoder;
use image::RgbaImage;
use rayon::prelude::*;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const MAP_SIZE: i32 = 128;
// Fallback when the world DataVersion cannot be read.
const DATA_VERSION: i32 = crate::world_editor::java::DATA_VERSION;

/// arnismc.com branding image, placed as a locked map at spawn.
static BRANDING_MAP_PNG: &[u8] = include_bytes!("../assets/branding/arnismc_map.png");

// 1.21.4, the format these maps are written in. A newer world upgrades them on load.
const MAP_FORMAT_DATA_VERSION: i32 = 4189;

pub(crate) fn map_file_name(layout: WorldLayout, map_id: i32) -> String {
    match layout {
        WorldLayout::Legacy => format!("map_{map_id}.dat"),
        WorldLayout::Dimensions => format!("{map_id}.dat"),
    }
}

/// Accept either spelling when recovering or moving map files.
pub(crate) fn map_id_of(name: &str) -> Option<i32> {
    let stem = name.strip_suffix(".dat")?;
    stem.strip_prefix("map_").unwrap_or(stem).parse().ok()
}

/// A world's map folder, in the layout the world is in.
struct MapStore {
    dir: PathBuf,
    layout: WorldLayout,
    data_version: i32,
}

impl MapStore {
    fn open(world_path: &Path) -> Result<Self, String> {
        let layout = WorldLayout::of(world_path);
        let dir = layout.maps_dir(world_path);
        std::fs::create_dir_all(&dir).map_err(|e| format!("create {dir:?}: {e}"))?;
        // The world's own version where it is older, so its save upgrades as one.
        let data_version = crate::world_utils::level_data_version(world_path)
            .unwrap_or(DATA_VERSION)
            .min(MAP_FORMAT_DATA_VERSION);
        Ok(Self {
            dir,
            layout,
            data_version,
        })
    }

    fn map_path(&self, map_id: i32) -> PathBuf {
        self.dir.join(map_file_name(self.layout, map_id))
    }

    fn write_map(&self, map_id: i32, map_dat: &Value) -> Result<(), String> {
        write_gzip_nbt(&self.map_path(map_id), map_dat)
    }

    fn write_counter(&self, last_id: i32) -> Result<(), String> {
        // A piece of a job leaves the shared counter to its coordinator.
        if piece_last_map_id().is_some() {
            return Ok(());
        }
        let name = match self.layout {
            WorldLayout::Legacy => "idcounts.dat",
            WorldLayout::Dimensions => "last_id.dat",
        };
        let path = self.dir.join(name);
        let bytes = gzip_nbt_bytes(&path, &build_idcounts(last_id, self.data_version))?;
        crate::world_utils::replace_file_atomically(&path, &bytes)
    }
}

/// The last map id of this piece's share; 0 outside a piece of a job.
static PIECE_LAST_MAP_ID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// In a piece of a job: pieces build side by side in id ranges reserved up front, so none of
/// them writes the counter that the coordinator keeps, and none goes past `last_id`.
pub fn leave_counter_to_coordinator(last_id: i32) {
    PIECE_LAST_MAP_ID.store(last_id, std::sync::atomic::Ordering::Relaxed);
}

fn piece_last_map_id() -> Option<i32> {
    Some(PIECE_LAST_MAP_ID.load(std::sync::atomic::Ordering::Relaxed)).filter(|&id| id != 0)
}

/// A piece's maps must stay in its share, or they would overwrite another piece's.
fn check_share(registry: &DecalRegistry, last_id: Option<i32>) -> Result<(), String> {
    match last_id {
        Some(last) if registry.max_id() > last => Err(format!(
            "this piece needs map ids up to {}, past the end of its share at {last}",
            registry.max_id()
        )),
        _ => Ok(()),
    }
}

pub(crate) fn check_decal_ids(registry: &DecalRegistry) -> Result<(), String> {
    check_share(registry, piece_last_map_id())
}

/// Sets the map id counter, so the next map a run or the game makes gets `last_id + 1`.
pub(crate) fn set_map_counter(world_path: &Path, last_id: i32) -> Result<(), String> {
    MapStore::open(world_path)?.write_counter(last_id)
}

/// Reads the world spawn XZ from level.dat so callers can align features with it.
pub fn read_spawn_xz(world_path: &Path) -> Option<(i32, i32)> {
    if let Ok(Value::Compound(root)) = read_gzip_nbt(&world_path.join("level.dat")) {
        if let Some(Value::Compound(data)) = root.get("Data") {
            if let (Some(Value::Int(x)), Some(Value::Int(z))) =
                (data.get("SpawnX"), data.get("SpawnZ"))
            {
                return Some((*x, *z));
            }
        }
    }
    None
}

fn read_gzip_nbt(path: &Path) -> Result<Value, String> {
    let raw = std::fs::read(path).map_err(|e| format!("read {path:?}: {e}"))?;
    let mut decompressed = Vec::new();
    GzDecoder::new(raw.as_slice())
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("decompress {path:?}: {e}"))?;
    fastnbt::from_bytes(&decompressed).map_err(|e| format!("parse {path:?}: {e}"))
}

fn gzip_nbt_bytes(path: &Path, value: &Value) -> Result<Vec<u8>, String> {
    let serialized = fastnbt::to_bytes(value).map_err(|e| format!("serialize {path:?}: {e}"))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&serialized)
        .map_err(|e| format!("compress {path:?}: {e}"))?;
    encoder
        .finish()
        .map_err(|e| format!("finish {path:?}: {e}"))
}

fn write_gzip_nbt(path: &Path, value: &Value) -> Result<(), String> {
    let compressed = gzip_nbt_bytes(path, value)?;
    std::fs::write(path, compressed).map_err(|e| format!("write {path:?}: {e}"))
}

// Map geometry: blocks per map pixel, scale byte, and whether the player marker
// stays accurate. Oversized worlds exceed vanilla's 16-blocks/px dot mapping, so
// the marker is disabled there rather than shown misaligned.
fn map_geometry(max_dim: i32) -> (i32, i8, bool) {
    for s in 0..=4i32 {
        if MAP_SIZE << s >= max_dim {
            return (1 << s, s as i8, true);
        }
    }
    ((max_dim + MAP_SIZE - 1) / MAP_SIZE, 4, false)
}

// Quantized 128x128 colors: average the preview pixels under each map pixel's footprint.
#[allow(clippy::too_many_arguments)]
fn build_colors(
    img: &RgbaImage,
    img_min_x: i32,
    img_min_z: i32,
    step: u32,
    xzbbox: &XZBBox,
    bpp: i32,
    x_center: i32,
    z_center: i32,
) -> Vec<i8> {
    let step = step.max(1) as i32;
    let mut colors = vec![TRANSPARENT as i8; (MAP_SIZE * MAP_SIZE) as usize];
    for j in 0..MAP_SIZE {
        for i in 0..MAP_SIZE {
            let wx0 = x_center + (i - 64) * bpp;
            let wz0 = z_center + (j - 64) * bpp;
            let wx1 = wx0 + bpp - 1;
            let wz1 = wz0 + bpp - 1;
            if wx1 < xzbbox.min_x()
                || wx0 > xzbbox.max_x()
                || wz1 < xzbbox.min_z()
                || wz0 > xzbbox.max_z()
            {
                continue;
            }
            let px0 =
                ((wx0.max(xzbbox.min_x()) - img_min_x) / step).clamp(0, img.width() as i32 - 1);
            let px1 =
                ((wx1.min(xzbbox.max_x()) - img_min_x) / step).clamp(0, img.width() as i32 - 1);
            let pz0 =
                ((wz0.max(xzbbox.min_z()) - img_min_z) / step).clamp(0, img.height() as i32 - 1);
            let pz1 =
                ((wz1.min(xzbbox.max_z()) - img_min_z) / step).clamp(0, img.height() as i32 - 1);
            let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
            for pz in pz0..=pz1 {
                for px in px0..=px1 {
                    let p = img.get_pixel(px as u32, pz as u32);
                    // Unsampled, as outside a drawn outline: left transparent on the map.
                    if p.0[3] == 0 {
                        continue;
                    }
                    r += p.0[0] as u64;
                    g += p.0[1] as u64;
                    b += p.0[2] as u64;
                    n += 1;
                }
            }
            if let (Some(ar), Some(ag), Some(ab)) =
                (r.checked_div(n), g.checked_div(n), b.checked_div(n))
            {
                let id = nearest_map_color(ar as u8, ag as u8, ab as u8);
                colors[(j * MAP_SIZE + i) as usize] = id as i8;
            }
        }
    }
    colors
}

/// The first map id Arnis writes. Paper and Spigot keep every world's maps in the main
/// world's data folder, so an Arnis world hosted beside it would show that world's maps
/// 0, 1, 2... in its frames. Starting far above them lets the map files be copied over
/// as they are, without overwriting a map or editing the id counter.
pub(crate) const FIRST_MAP_ID: i32 = 1_000_000;
pub(crate) const NO_MAP_IDS: &str = "This world has run out of map ids. Use a new world.";

fn read_counter(path: &Path) -> i32 {
    let Ok(Value::Compound(root)) = read_gzip_nbt(path) else {
        return -1;
    };
    let Some(Value::Compound(data)) = root.get("data") else {
        return -1;
    };
    match data.get("map") {
        Some(Value::Int(id)) => *id,
        _ => -1,
    }
}

// 26.1 renamed idcounts.dat to last_id.dat, so check both.
fn map_counter(data_dir: &Path) -> i32 {
    read_counter(&data_dir.join("idcounts.dat")).max(read_counter(&data_dir.join("last_id.dat")))
}

#[cfg(test)]
pub(crate) fn next_map_id(data_dir: &Path) -> i32 {
    map_counter(data_dir).saturating_add(1).max(FIRST_MAP_ID)
}

fn build_map_dat(
    colors: Vec<i8>,
    scale: i8,
    tracking: bool,
    x_center: i32,
    z_center: i32,
    data_version: i32,
) -> Value {
    let mut data = HashMap::new();
    data.insert("scale".to_string(), Value::Byte(scale));
    data.insert(
        "dimension".to_string(),
        Value::String("minecraft:overworld".to_string()),
    );
    data.insert("trackingPosition".to_string(), Value::Byte(tracking as i8));
    data.insert("unlimitedTracking".to_string(), Value::Byte(0));
    data.insert("locked".to_string(), Value::Byte(1));
    data.insert("xCenter".to_string(), Value::Int(x_center));
    data.insert("zCenter".to_string(), Value::Int(z_center));
    // Older clients parse these marker lists even on a locked map. Omitting
    // banners logs a warning for every map loaded in 1.21.1.
    data.insert("banners".to_string(), Value::List(Vec::new()));
    data.insert("frames".to_string(), Value::List(Vec::new()));
    data.insert(
        "colors".to_string(),
        Value::ByteArray(ByteArray::new(colors)),
    );
    let mut root = HashMap::new();
    root.insert("DataVersion".to_string(), Value::Int(data_version));
    root.insert("data".to_string(), Value::Compound(data));
    Value::Compound(root)
}

fn build_idcounts(map_id: i32, data_version: i32) -> Value {
    let mut data = HashMap::new();
    data.insert("map".to_string(), Value::Int(map_id));
    let mut root = HashMap::new();
    root.insert("DataVersion".to_string(), Value::Int(data_version));
    root.insert("data".to_string(), Value::Compound(data));
    Value::Compound(root)
}

fn map_item_entry(map_id: i32, slot: i8) -> Value {
    let mut components = HashMap::new();
    components.insert("minecraft:map_id".to_string(), Value::Int(map_id));
    let mut item = HashMap::new();
    item.insert("Slot".to_string(), Value::Byte(slot));
    item.insert(
        "id".to_string(),
        Value::String("minecraft:filled_map".to_string()),
    );
    // 1.20.5+ item format: lowercase count (Int) with components, not Count (Byte) + tag.
    item.insert("count".to_string(), Value::Int(1));
    item.insert("components".to_string(), Value::Compound(components));
    let mut item = Value::Compound(item);
    crate::java_version::items_for_target(&mut item);
    item
}

fn is_filled_map(entry: &Value) -> bool {
    matches!(entry, Value::Compound(m)
        if matches!(m.get("id"), Some(Value::String(s)) if s == "minecraft:filled_map"))
}

fn item_slot(entry: &Value) -> Option<i8> {
    match entry {
        Value::Compound(m) => match m.get("Slot") {
            Some(Value::Byte(s)) => Some(*s),
            _ => None,
        },
        _ => None,
    }
}

fn item_map_id(entry: &Value) -> Option<i32> {
    let Value::Compound(m) = entry else {
        return None;
    };
    match (m.get("components"), m.get("tag")) {
        (Some(Value::Compound(c)), _) => match c.get("minecraft:map_id") {
            Some(Value::Int(id)) => Some(*id),
            _ => None,
        },
        // As 1.20.1 saves it.
        (_, Some(Value::Compound(t))) => match t.get("map") {
            Some(Value::Int(id)) => Some(*id),
            _ => None,
        },
        _ => None,
    }
}

// Prepare the inventory before a redraw updates any files. A missing player or
// a full inventory must leave the map and its manifest entry alone.
fn prepare_inventory(
    world_path: &Path,
    map_id: i32,
    new_world: bool,
) -> Result<Option<(PathBuf, Vec<u8>)>, String> {
    let mut path = world_path.join("level.dat");
    let mut root = read_gzip_nbt(&path)?;
    {
        let Value::Compound(ref mut r) = root else {
            return Err("level.dat root is not a compound".to_string());
        };
        let Some(Value::Compound(ref mut data)) = r.get_mut("Data") else {
            return Err("level.dat missing Data compound".to_string());
        };
        // Only a redraw can target a world already upgraded by Minecraft.
        // Never guess a player from the other files in a multiplayer save.
        let player = if !new_world && !data.contains_key("Player") {
            path = singleplayer_file(world_path, data).ok_or("world has no singleplayer data")?;
            root = read_gzip_nbt(&path)?;
            let Value::Compound(player) = &mut root else {
                return Err("player file is not a compound".to_string());
            };
            player
        } else {
            let Some(Value::Compound(player)) = data.get_mut("Player") else {
                return Err("level.dat missing Player compound".to_string());
            };
            player
        };
        let inventory = player
            .entry("Inventory".to_string())
            .or_insert_with(|| Value::List(Vec::new()));
        let Value::List(ref mut items) = inventory else {
            return Err("Player.Inventory is not a list".to_string());
        };
        // Only generation replaces its earlier map. Keep an existing map in
        // whichever slot the player moved it to.
        if new_world {
            items.retain(|e| !(is_filled_map(e) && item_slot(e) == Some(0)));
        } else if items.iter().any(|e| item_map_id(e) == Some(map_id)) {
            return Ok(None);
        }
        let slot = if items.iter().any(|e| item_slot(e) == Some(0)) {
            (0..36i8)
                .find(|s| !items.iter().any(|e| item_slot(e) == Some(*s)))
                .ok_or("player inventory is full")?
        } else {
            0
        };
        items.push(map_item_entry(map_id, slot));
    }
    let bytes = gzip_nbt_bytes(&path, &root)?;
    Ok(Some((path, bytes)))
}

// Quantize a bundled PNG to a locked 128x128 map; alpha below 128 stays transparent.
fn image_map_dat(png: &[u8], data_version: i32) -> Result<Value, String> {
    let img = image::load_from_memory(png)
        .map_err(|e| format!("decode image: {e}"))?
        .to_rgba8();
    let img = if img.width() == MAP_SIZE as u32 && img.height() == MAP_SIZE as u32 {
        img
    } else {
        image::imageops::resize(
            &img,
            MAP_SIZE as u32,
            MAP_SIZE as u32,
            image::imageops::FilterType::Triangle,
        )
    };

    let mut colors = vec![TRANSPARENT as i8; (MAP_SIZE * MAP_SIZE) as usize];
    for j in 0..MAP_SIZE {
        for i in 0..MAP_SIZE {
            let p = img.get_pixel(i as u32, j as u32);
            if p.0[3] < 128 {
                continue;
            }
            colors[(j * MAP_SIZE + i) as usize] = nearest_map_color(p.0[0], p.0[1], p.0[2]) as i8;
        }
    }
    Ok(build_map_dat(colors, 0, false, 0, 0, data_version))
}

// Like image_map_dat but infallible: a decode error yields a blank map so a reserved id
// always has a file and its item frame can't point at a missing map.
fn image_map_dat_or_blank(png: &[u8], data_version: i32) -> Value {
    image_map_dat(png, data_version).unwrap_or_else(|e| {
        eprintln!("Warning: map image decode failed ({e}); using a blank map");
        build_map_dat(
            vec![TRANSPARENT as i8; (MAP_SIZE * MAP_SIZE) as usize],
            0,
            false,
            0,
            0,
            data_version,
        )
    })
}

// Renders the preview into locked map `map_id` covering the entire world and hands it to the
// player; the branding map takes the next id.
pub fn write_map_item(
    world_path: &Path,
    preview: &PreviewAccumulator,
    xzbbox: &XZBBox,
    map_id: i32,
) -> Result<(), String> {
    let w = xzbbox.max_x() - xzbbox.min_x() + 1;
    let h = xzbbox.max_z() - xzbbox.min_z() + 1;
    let (bpp, scale, tracking) = map_geometry(w.max(h));
    let x_center = xzbbox.min_x() + w / 2;
    let z_center = xzbbox.min_z() + h / 2;

    let img = preview.render_image();
    if img.width() == 0 || img.height() == 0 {
        return Err("empty preview image".to_string());
    }
    let colors = build_colors(
        img,
        preview.min_x(),
        preview.min_z(),
        preview.step(),
        xzbbox,
        bpp,
        x_center,
        z_center,
    );

    let store = MapStore::open(world_path)?;
    let branding_id = map_id.checked_add(1).ok_or(NO_MAP_IDS)?;
    let inventory = prepare_inventory(world_path, map_id, true)?;
    let map_dat = build_map_dat(
        colors,
        scale,
        tracking,
        x_center,
        z_center,
        store.data_version,
    );
    store.write_counter(branding_id)?;
    store.write_map(map_id, &map_dat)?;

    // Branding map is id+1; a decode failure yields a blank map so the frame never breaks.
    let branding_dat = image_map_dat_or_blank(BRANDING_MAP_PNG, store.data_version);
    store.write_map(branding_id, &branding_dat)?;

    // Only the preview goes in the hotbar; branding is world-only.
    if let Some((path, bytes)) = inventory {
        crate::world_utils::replace_file_atomically(&path, &bytes)?;
    }
    Ok(())
}

/// Writes only the arnismc.com branding map, as `map_id`, when the preview map is off.
pub fn write_branding_map_only(world_path: &Path, map_id: i32) -> Result<(), String> {
    let store = MapStore::open(world_path)?;

    let branding_dat = image_map_dat_or_blank(BRANDING_MAP_PNG, store.data_version);
    store.write_counter(map_id)?;
    store.write_map(map_id, &branding_dat)
}

/// The arnismc.com map's pixels as Bedrock keeps a map's: RGBA rows, 128 x 128.
pub fn branding_map_rgba() -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(BRANDING_MAP_PNG)
        .map_err(|e| format!("decode image: {e}"))?
        .to_rgba8();
    let side = MAP_SIZE as u32;
    if img.dimensions() != (side, side) {
        return Err(format!("the image is not {side} x {side}"));
    }
    Ok(img.into_raw())
}

/// A copied world or interrupted write can leave maps beyond the saved counter.
/// Check filenames once per run, under the world lock. A partial directory listing
/// cannot prove an id is free, so only a missing directory counts as empty.
fn reconcile_map_counter(world_path: &Path, reserved: i32) -> Result<i32, String> {
    let layout = WorldLayout::of(world_path);
    let dir = layout.maps_dir(world_path);
    let legacy = read_counter(&dir.join("idcounts.dat"));
    let modern = read_counter(&dir.join("last_id.dat"));
    let counter = match layout {
        WorldLayout::Legacy => legacy,
        WorldLayout::Dimensions => modern,
    };
    let mut highest = legacy.max(modern).max(reserved);
    match std::fs::read_dir(&dir) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|e| format!("read {dir:?}: {e}"))?;
                if let Some(id) = map_id_of(&entry.file_name().to_string_lossy()) {
                    highest = highest.max(id);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("read {dir:?}: {e}")),
    }
    if highest > counter {
        // The game records the last id it used.
        set_map_counter(world_path, highest)?;
    }
    Ok(highest)
}

pub fn sync_map_counter(world_path: &Path) -> Result<(), String> {
    reconcile_map_counter(world_path, -1).map(|_| ())
}

/// Start a new allocation after all existing maps and any resumable piece ranges.
pub(crate) fn begin_map_ids(world_path: &Path) -> Result<i32, String> {
    let reserved = crate::scale::last_reserved_map_id(world_path)
        .map_err(|e| format!("read map reservations in {world_path:?}: {e}"))?;
    reconcile_map_counter(world_path, reserved)?
        .checked_add(1)
        .map(|id| id.max(FIRST_MAP_ID))
        .ok_or_else(|| NO_MAP_IDS.to_string())
}

/// Redraws a One World's map item from the area previews its manifest
/// records, so it shows every area instead of the first. Repaints the map
/// Arnis made for the world (the one the spawn frame shows too), or adds a
/// new one; the player's own maps are never touched. Returns the map id.
pub fn redraw_one_world_map(world_path: &Path) -> Result<i32, String> {
    if crate::one_world::Manifest::load(world_path)?.is_none() {
        return Err(format!(
            "{} is not a One World; a single run's map item already shows all of it.",
            world_path.display()
        ));
    }
    let _lock = crate::world_utils::SessionLock::acquire(world_path)
        .map_err(|_| "the world is open in Minecraft or being generated".to_string())?;
    redraw(world_path, true).map(|id| id.unwrap_or_default())
}

/// What a finished job in pieces does with the map item its head piece drew from that
/// piece alone: repaints it over every area. `None` when the world has no map item of
/// Arnis's to repaint. The caller holds the world's lock.
pub fn repaint_job_map(world_path: &Path) -> Result<Option<i32>, String> {
    redraw(world_path, false)
}

/// The map Stitch Map Item can repaint. Reading a world's settings must not
/// create its maps folder, so this check does not open a writable map store.
pub(crate) fn existing_map_id(
    world_path: &Path,
    manifest: &crate::one_world::Manifest,
    layout: WorldLayout,
) -> Option<i32> {
    // A world from before the id was recorded: its map is the first one Arnis numbers.
    let id = manifest
        .map_id
        .or_else(|| hotbar_map_id(world_path).filter(|&id| id == FIRST_MAP_ID))?;
    let path = layout.maps_dir(world_path).join(map_file_name(layout, id));
    matches!(read_gzip_nbt(&path),
        Ok(Value::Compound(root)) if matches!(root.get("data"),
            Some(Value::Compound(d)) if d.get("locked") == Some(&Value::Byte(1))))
    .then_some(id)
}

/// `redraw_one_world_map` under a lock already held; adds the map only when `add`.
fn redraw(world_path: &Path, add: bool) -> Result<Option<i32>, String> {
    let manifest = crate::one_world::Manifest::load(world_path)?
        .ok_or_else(|| format!("{} is not a One World.", world_path.display()))?;
    let ext = manifest.extent().ok_or("the One World has no areas yet")?;
    let store = MapStore::open(world_path)?;
    let existing = existing_map_id(world_path, &manifest, store.layout);
    if existing.is_none() && !add {
        return Ok(None);
    }
    let w = ext.max_x() - ext.min_x() + 1;
    let h = ext.max_z() - ext.min_z() + 1;
    let (bpp, scale, tracking) = map_geometry(w.max(h));
    let (x_center, z_center) = (ext.min_x() + w / 2, ext.min_z() + h / 2);

    // Oldest area first, so where areas overlap the newer one, written over it, shows.
    let mut colors = vec![TRANSPARENT as i8; (MAP_SIZE * MAP_SIZE) as usize];
    let mut drawn = 0;
    for area in &manifest.areas {
        let Some(path) = area
            .preview
            .as_deref()
            .and_then(|p| crate::one_world::safe_preview_path(world_path, p))
        else {
            continue;
        };
        let img = match image::open(&path) {
            Ok(img) => img.to_rgba8(),
            Err(e) => {
                eprintln!("Warning: area #{} preview skipped: {e}", area.id);
                continue;
            }
        };
        let rect = XZBBox::rect_from_min_max(area.min_x, area.min_z, area.max_x, area.max_z)?;
        // Resampled to one pixel per map pixel, as the preview's own step is not recorded.
        let step = bpp as u32;
        let img = image::imageops::resize(
            &img,
            ((area.max_x - area.min_x + 1) as u32).div_ceil(step),
            ((area.max_z - area.min_z + 1) as u32).div_ceil(step),
            image::imageops::FilterType::Triangle,
        );
        let area_colors = build_colors(
            &img, area.min_x, area.min_z, step, &rect, bpp, x_center, z_center,
        );
        for (c, a) in colors.iter_mut().zip(area_colors) {
            if a != TRANSPARENT as i8 {
                *c = a;
            }
        }
        drawn += 1;
    }
    if drawn == 0 {
        return Err("no area of this One World has a preview to draw from".to_string());
    }

    let map_id = match existing {
        Some(id) => id,
        None => begin_map_ids(world_path)?,
    };
    let inventory = if add {
        prepare_inventory(world_path, map_id, false)?
    } else {
        None
    };
    let map_dat = build_map_dat(
        colors,
        scale,
        tracking,
        x_center,
        z_center,
        store.data_version,
    );
    if existing.is_none() {
        store.write_counter(map_id)?;
    }
    // A redraw can replace the player's current map. Leave it intact on a short write.
    let path = store.map_path(map_id);
    crate::world_utils::replace_file_atomically(&path, &gzip_nbt_bytes(&path, &map_dat)?)?;
    if manifest.map_id != Some(map_id) {
        crate::one_world::record_map_item(world_path, map_id)?;
    }
    if let Some((path, bytes)) = inventory {
        crate::world_utils::replace_file_atomically(&path, &bytes)?;
    }
    Ok(Some(map_id))
}

/// The id of the filled map in the player's first hotbar slot.
fn hotbar_map_id(world_path: &Path) -> Option<i32> {
    let Ok(Value::Compound(mut root)) = read_gzip_nbt(&world_path.join("level.dat")) else {
        return None;
    };
    let Some(Value::Compound(mut data)) = root.remove("Data") else {
        return None;
    };
    let tag = match data.remove("Player") {
        Some(player) => player,
        None => read_gzip_nbt(&singleplayer_file(world_path, &data)?).ok()?,
    };
    let Value::Compound(player) = tag else {
        return None;
    };
    let Some(Value::List(items)) = player.get("Inventory") else {
        return None;
    };
    items
        .iter()
        .find(|e| is_filled_map(e) && item_slot(e) == Some(0))
        .and_then(item_map_id)
}

/// Reserves the full set before writing the locked maps, one per decal tile.
pub fn write_decal_maps(
    world_path: &Path,
    registry: &DecalRegistry,
    preview: Option<&PreviewAccumulator>,
) -> Result<usize, String> {
    if registry.is_empty() {
        return Ok(0);
    }
    check_decal_ids(registry)?;
    let store = MapStore::open(world_path)?;

    let raster = preview.map(|p| PreviewRaster {
        img: p.render_image(),
        min_x: p.min_x(),
        min_z: p.min_z(),
        step: p.step(),
    });

    // A partial write must not let the game issue any of these ids to a player.
    store.write_counter(registry.max_id().max(map_counter(&store.dir)))?;
    // Render, encode and gzip are independent per decal.
    let entries: Vec<_> = registry.iter().collect();
    // Fills the 97-99.5 band; on large areas this outlasts the region write.
    // Counted in map tiles, not entries: an entry spans 1 to 6 tiles and both the
    // render and the write scale with that.
    let total_tiles = registry.tile_count().max(1) as usize;
    let tiles_done = AtomicUsize::new(0);
    let emit_step = (total_tiles / 20).max(1);
    entries
        .par_iter()
        .try_for_each(|(key, entry)| -> Result<(), String> {
            let canvas = render_decal(key, raster.as_ref());
            let mut written = 0usize;
            for row in 0..entry.rows {
                for col in 0..entry.cols {
                    let id = entry.tile_id(col, row);
                    let dat =
                        build_map_dat(canvas.tile(col, row), 0, false, 0, 0, store.data_version);
                    store.write_map(id, &dat)?;
                    written += 1;
                }
            }
            // Bucket-crossing test, not a modulo: `written` can jump a whole step.
            let before = tiles_done.fetch_add(written, Ordering::Relaxed);
            let after = before + written;
            if after / emit_step != before / emit_step || after >= total_tiles {
                let f = (after as f64 / total_tiles as f64).min(1.0);
                emit_gui_progress_update(97.0 + f * 2.5, "Finalizing world...");
            }
            Ok(())
        })?;
    Ok(tiles_done.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_scales_with_world_size() {
        assert_eq!(map_geometry(100), (1, 0, true));
        assert_eq!(map_geometry(200), (2, 1, true));
        assert_eq!(map_geometry(2048), (16, 4, true));
        // Oversized worlds get a custom fit; the marker would misalign, so it's off.
        assert_eq!(map_geometry(3000), (24, 4, false));
    }

    #[test]
    fn a_jobs_reserved_ids_survive_until_its_maps_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let data = world.join("data");
        set_map_counter(&world, FIRST_MAP_ID + 999).unwrap();
        // Another run in between starts past the reservation.
        assert_eq!(next_map_id(&data), FIRST_MAP_ID + 1000);
        // Done: the maps are below the reservation, so the counter stays where it is.
        let store = MapStore::open(&world).unwrap();
        let blank = build_map_dat(vec![0; 16], 0, false, 0, 0, store.data_version);
        store.write_map(FIRST_MAP_ID + 70, &blank).unwrap();
        sync_map_counter(&world).unwrap();
        assert_eq!(next_map_id(&data), FIRST_MAP_ID + 1000);
    }

    #[test]
    fn allocating_maps_checks_files_and_reservations_in_both_layouts() {
        for (version, layout) in [(4189, WorldLayout::Legacy), (5141, WorldLayout::Dimensions)] {
            let tmp = tempfile::tempdir().unwrap();
            let world = tmp.path();
            let data =
                Value::Compound(HashMap::from([("DataVersion".into(), Value::Int(version))]));
            write_gzip_nbt(
                &world.join("level.dat"),
                &Value::Compound(HashMap::from([("Data".into(), data)])),
            )
            .unwrap();
            let dir = layout.maps_dir(world);
            assert_eq!(begin_map_ids(world).unwrap(), FIRST_MAP_ID);
            assert!(!dir.exists());

            let store = MapStore::open(world).unwrap();
            assert_eq!(store.layout, layout);
            let id = FIRST_MAP_ID + 42;
            let map = build_map_dat(vec![1; 16], 0, false, 0, 0, store.data_version);
            store.write_map(id, &map).unwrap();
            // Copied with no counter, then copied with an older one.
            assert_eq!(begin_map_ids(world).unwrap(), id + 1);
            assert_eq!(map_counter(&dir), id);
            store.write_counter(id - 1).unwrap();
            assert_eq!(begin_map_ids(world).unwrap(), id + 1);
            assert_eq!(map_counter(&dir), id);
            store.write_counter(id + 19).unwrap();
            assert_eq!(begin_map_ids(world).unwrap(), id + 20);
            assert_eq!(map_counter(&dir), id + 19);
            let (current, other) = match layout {
                WorldLayout::Legacy => ("idcounts.dat", "last_id.dat"),
                WorldLayout::Dimensions => ("last_id.dat", "idcounts.dat"),
            };
            std::fs::rename(dir.join(current), dir.join(other)).unwrap();
            assert_eq!(begin_map_ids(world).unwrap(), id + 20);
            assert_eq!(read_counter(&dir.join(current)), id + 19);
            // Never hand the last issued id out again on exhaustion.
            store.write_counter(i32::MAX).unwrap();
            sync_map_counter(world).unwrap();
            assert_eq!(begin_map_ids(world).unwrap_err(), NO_MAP_IDS);
            assert_eq!(map_counter(&dir), i32::MAX);
        }
    }

    #[test]
    fn sync_never_lowers_the_counter() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let data = world.join("data");
        let store = MapStore::open(&world).unwrap();
        let blank = build_map_dat(vec![0; 16], 0, false, 0, 0, store.data_version);
        // A map below the counter leaves it where it is.
        set_map_counter(&world, FIRST_MAP_ID + 999).unwrap();
        store.write_map(FIRST_MAP_ID + 70, &blank).unwrap();
        sync_map_counter(&world).unwrap();
        assert_eq!(next_map_id(&data), FIRST_MAP_ID + 1000);
        // A map above the counter raises it past that map.
        store.write_map(FIRST_MAP_ID + 1200, &blank).unwrap();
        sync_map_counter(&world).unwrap();
        assert_eq!(next_map_id(&data), FIRST_MAP_ID + 1201);
    }

    #[test]
    fn writes_map_files_and_inventory_item() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let xzbbox = XZBBox::rect_from_xz_lengths(300.0, 100.0).unwrap();
        let preview = PreviewAccumulator::new(&xzbbox);
        // Ground under the centre only.
        let mut region = crate::world_editor::RegionToModify::default();
        let chunk = region.get_or_create_chunk(9, 3);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, 0, z, crate::block_definitions::STONE);
            }
        }
        preview.ingest_region(0, 0, &region);
        write_map_item(&world, &preview, &xzbbox, next_map_id(&world.join("data"))).unwrap();

        let Value::Compound(root) = read_gzip_nbt(&map_file(&world, FIRST_MAP_ID)).unwrap() else {
            panic!("map root");
        };
        let Some(Value::Compound(data)) = root.get("data") else {
            panic!("map data");
        };
        assert_eq!(data.get("locked"), Some(&Value::Byte(1)));
        assert_eq!(data.get("scale"), Some(&Value::Byte(2)));
        assert_eq!(data.get("trackingPosition"), Some(&Value::Byte(1)));
        for key in ["banners", "frames"] {
            assert_eq!(data.get(key), Some(&Value::List(vec![])));
        }
        let Some(Value::ByteArray(colors)) = data.get("colors") else {
            panic!("colors");
        };
        assert_eq!(colors.len(), 16384);
        // Non-square world: center sampled, area past the short axis stays transparent.
        assert_ne!(colors[64 * 128 + 64], TRANSPARENT as i8);
        assert_eq!(colors[(64 + 40) * 128 + 64], TRANSPARENT as i8);
        // So does a column nothing was drawn on, as outside a drawn outline.
        assert_eq!(colors[64 * 128 + 40], TRANSPARENT as i8);

        let Value::Compound(idroot) = read_gzip_nbt(&world.join("data/idcounts.dat")).unwrap()
        else {
            panic!("idcounts root");
        };
        let Some(Value::Compound(iddata)) = idroot.get("data") else {
            panic!("idcounts data");
        };
        // The preview is the first map and the branding map reserves the next id, which
        // the counter ends at.
        assert_eq!(iddata.get("map"), Some(&Value::Int(FIRST_MAP_ID + 1)));

        let Value::Compound(level) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
            panic!("level root");
        };
        let Some(Value::Compound(ldata)) = level.get("Data") else {
            panic!("level data");
        };
        let Some(Value::Compound(player)) = ldata.get("Player") else {
            panic!("player");
        };
        // With a UUID, the 26.1+ upgrader expects a separate player file and
        // skips the embedded inventory, including this map.
        assert!(!player.contains_key("UUID"));
        let Some(Value::List(items)) = player.get("Inventory") else {
            panic!("inventory");
        };
        assert!(items.iter().any(|item| is_filled_map(item)
            && item_slot(item) == Some(0)
            && item_map_id(item) == Some(FIRST_MAP_ID)));
    }

    #[test]
    fn writes_branding_map_beside_preview_but_world_only() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let preview = PreviewAccumulator::new(&xzbbox);
        write_map_item(&world, &preview, &xzbbox, next_map_id(&world.join("data"))).unwrap();

        // The arnismc.com branding map takes the id after the preview's.
        let Value::Compound(root) = read_gzip_nbt(&map_file(&world, FIRST_MAP_ID + 1)).unwrap()
        else {
            panic!("branding map root");
        };
        let Some(Value::Compound(data)) = root.get("data") else {
            panic!("branding data");
        };
        assert_eq!(data.get("locked"), Some(&Value::Byte(1)));
        // Fixed art, not terrain: the player marker is disabled.
        assert_eq!(data.get("trackingPosition"), Some(&Value::Byte(0)));
        let Some(Value::ByteArray(colors)) = data.get("colors") else {
            panic!("branding colors");
        };
        assert_eq!(colors.len(), 16384);
        // The bundled art is not blank, so at least some pixels are opaque.
        assert!(colors.iter().any(|&c| c != TRANSPARENT as i8));

        // Branding stays out of the hotbar: only the preview map is held.
        let items = inventory_items(&world);
        assert_eq!(items.iter().filter(|e| is_filled_map(e)).count(), 1);
    }

    #[test]
    fn branding_only_writes_map_zero_and_no_inventory() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        write_branding_map_only(&world, next_map_id(&world.join("data"))).unwrap();

        // With the preview off, the branding map is the world's first map.
        let Value::Compound(root) = read_gzip_nbt(&map_file(&world, FIRST_MAP_ID)).unwrap() else {
            panic!("branding map root");
        };
        let Some(Value::Compound(data)) = root.get("data") else {
            panic!("branding data");
        };
        assert_eq!(data.get("locked"), Some(&Value::Byte(1)));
        let Some(Value::ByteArray(colors)) = data.get("colors") else {
            panic!("branding colors");
        };
        assert_eq!(colors.len(), 16384);

        let Value::Compound(idroot) = read_gzip_nbt(&world.join("data/idcounts.dat")).unwrap()
        else {
            panic!("idcounts root");
        };
        let Some(Value::Compound(iddata)) = idroot.get("data") else {
            panic!("idcounts data");
        };
        assert_eq!(iddata.get("map"), Some(&Value::Int(FIRST_MAP_ID)));

        // Preview-off path never touches the hotbar.
        assert_eq!(
            inventory_items(&world)
                .iter()
                .filter(|e| is_filled_map(e))
                .count(),
            0
        );
    }

    #[test]
    fn failed_tile_writes_do_not_release_the_sign_ids() {
        use crate::decals::DecalKey;
        let tmp = tempfile::tempdir().unwrap();
        let world = tmp.path();
        let registry = DecalRegistry::from_keys(
            [
                DecalKey::Pictogram("bus_stop"),
                DecalKey::Pictogram("recycling"),
            ]
            .into_iter()
            .collect(),
        );
        // A directory in the way makes the write fail even under a privileged test runner.
        std::fs::create_dir_all(map_file(world, DecalRegistry::FIRST_ID)).unwrap();
        assert!(write_decal_maps(world, &registry, None).is_err());
        assert_eq!(map_counter(&world.join("data")), registry.max_id());
    }

    #[test]
    fn writes_decal_maps_with_registry_ids() {
        use crate::decals::{DecalKey, TextStyle};
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let mut keys = std::collections::BTreeSet::new();
        keys.insert(DecalKey::Pictogram("bus_stop"));
        keys.insert(DecalKey::Pictogram("recycling"));
        keys.insert(DecalKey::text(TextStyle::Fascia, "Bakery", 2));
        let registry = DecalRegistry::from_keys(keys);
        let written = write_decal_maps(&world, &registry, None).unwrap();
        // Two pictograms plus a two-tile fascia.
        assert_eq!(written, 4);
        // In a piece, past its share is refused.
        assert!(check_share(&registry, Some(registry.max_id())).is_ok());
        assert!(check_share(&registry, Some(registry.max_id() - 1)).is_err());

        for id in DecalRegistry::FIRST_ID..=registry.max_id() {
            let Value::Compound(root) =
                read_gzip_nbt(&world.join(format!("data/map_{id}.dat"))).unwrap()
            else {
                panic!("decal map {id} root");
            };
            let Some(Value::Compound(data)) = root.get("data") else {
                panic!("decal map {id} data");
            };
            assert_eq!(data.get("locked"), Some(&Value::Byte(1)));
            let Some(Value::ByteArray(colors)) = data.get("colors") else {
                panic!("decal map {id} colors");
            };
            assert_eq!(colors.len(), 16384);
        }
        // Pictogram corners are transparent, the plate is not.
        let bus = registry.get(&DecalKey::Pictogram("bus_stop")).unwrap();
        let Value::Compound(root) =
            read_gzip_nbt(&world.join(format!("data/map_{}.dat", bus.base_id))).unwrap()
        else {
            panic!("bus root");
        };
        let Some(Value::Compound(data)) = root.get("data") else {
            panic!("bus data");
        };
        let Some(Value::ByteArray(colors)) = data.get("colors") else {
            panic!("bus colors");
        };
        assert_eq!(colors[0], TRANSPARENT as i8);
        assert_ne!(colors[64 * 128 + 64], TRANSPARENT as i8);

        // idcounts must reach the highest assigned id so user maps never overwrite the decals.
        let Value::Compound(idroot) = read_gzip_nbt(&world.join("data/idcounts.dat")).unwrap()
        else {
            panic!("idcounts root");
        };
        let Some(Value::Compound(iddata)) = idroot.get("data") else {
            panic!("idcounts data");
        };
        assert_eq!(iddata.get("map"), Some(&Value::Int(registry.max_id())));
    }

    #[test]
    fn decal_maps_follow_a_world_minecraft_has_upgraded() {
        use crate::decals::{DecalKey, TextStyle};
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let mut level = read_gzip_nbt(&world.join("level.dat")).unwrap();
        if let Value::Compound(ref mut root) = level {
            if let Some(Value::Compound(data)) = root.get_mut("Data") {
                data.insert("DataVersion".to_string(), Value::Int(5023));
            }
        }
        write_gzip_nbt(&world.join("level.dat"), &level).unwrap();
        // The game's own counter, past maps crafted in game.
        let maps = world.join("data/minecraft/maps");
        std::fs::create_dir_all(&maps).unwrap();
        write_gzip_nbt(&maps.join("last_id.dat"), &build_idcounts(900, 5023)).unwrap();

        let mut keys = std::collections::BTreeSet::new();
        keys.insert(DecalKey::Pictogram("bus_stop"));
        keys.insert(DecalKey::text(TextStyle::Fascia, "Bakery", 2));
        let registry = DecalRegistry::from_keys(keys);
        write_decal_maps(&world, &registry, None).unwrap();

        for id in DecalRegistry::FIRST_ID..=registry.max_id() {
            let Value::Compound(root) = read_gzip_nbt(&maps.join(format!("{id}.dat"))).unwrap()
            else {
                panic!("decal map {id} root");
            };
            // Upgraded by the game on load, from the format it is written in.
            assert_eq!(root.get("DataVersion"), Some(&Value::Int(4189)));
            assert!(!world.join(format!("data/map_{id}.dat")).exists());
        }
        assert!(!world.join("data/idcounts.dat").exists());
        assert_eq!(next_map_id(&maps), registry.max_id() + 1);
    }

    fn map_file(world: &std::path::Path, id: i32) -> std::path::PathBuf {
        world.join(format!("data/map_{id}.dat"))
    }

    #[test]
    fn map_ids_start_far_above_a_server_world_and_follow_a_higher_counter() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        assert_eq!(next_map_id(data), FIRST_MAP_ID);

        // Maps crafted in game below the first id leave it where it is.
        write_gzip_nbt(
            &data.join("idcounts.dat"),
            &build_idcounts(900, DATA_VERSION),
        )
        .unwrap();
        assert_eq!(next_map_id(data), FIRST_MAP_ID);

        // A counter past it, from an earlier run or the game, is continued.
        write_gzip_nbt(
            &data.join("idcounts.dat"),
            &build_idcounts(FIRST_MAP_ID + 41, DATA_VERSION),
        )
        .unwrap();
        assert_eq!(next_map_id(data), FIRST_MAP_ID + 42);
    }

    fn inventory_items(world: &std::path::Path) -> Vec<Value> {
        let Value::Compound(level) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
            panic!("level root");
        };
        let Some(Value::Compound(ldata)) = level.get("Data") else {
            panic!("level data");
        };
        let Some(Value::Compound(player)) = ldata.get("Player") else {
            panic!("player");
        };
        match player.get("Inventory") {
            Some(Value::List(items)) => items.clone(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn oversized_world_disables_the_player_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let xzbbox = XZBBox::rect_from_xz_lengths(3000.0, 3000.0).unwrap();
        let preview = PreviewAccumulator::new(&xzbbox);
        write_map_item(&world, &preview, &xzbbox, next_map_id(&world.join("data"))).unwrap();

        let Value::Compound(root) = read_gzip_nbt(&map_file(&world, FIRST_MAP_ID)).unwrap() else {
            panic!("map root");
        };
        let Some(Value::Compound(data)) = root.get("data") else {
            panic!("map data");
        };
        assert_eq!(data.get("trackingPosition"), Some(&Value::Byte(0)));
        assert_eq!(data.get("scale"), Some(&Value::Byte(4)));
    }

    #[test]
    fn preserves_user_items_and_dodges_occupied_slot_zero() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());

        // Seed: a sword in slot 0 and the user's own map in slot 5.
        let mut root = read_gzip_nbt(&world.join("level.dat")).unwrap();
        if let Value::Compound(ref mut r) = root {
            if let Some(Value::Compound(ref mut data)) = r.get_mut("Data") {
                if let Some(Value::Compound(ref mut player)) = data.get_mut("Player") {
                    let mut sword = HashMap::new();
                    sword.insert("Slot".to_string(), Value::Byte(0));
                    sword.insert(
                        "id".to_string(),
                        Value::String("minecraft:iron_sword".to_string()),
                    );
                    player.insert(
                        "Inventory".to_string(),
                        Value::List(vec![Value::Compound(sword), map_item_entry(99, 5)]),
                    );
                }
            }
        }
        write_gzip_nbt(&world.join("level.dat"), &root).unwrap();

        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let preview = PreviewAccumulator::new(&xzbbox);
        write_map_item(&world, &preview, &xzbbox, next_map_id(&world.join("data"))).unwrap();

        let Value::Compound(level) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
            panic!("level root");
        };
        let Some(Value::Compound(ldata)) = level.get("Data") else {
            panic!("level data");
        };
        let Some(Value::Compound(player)) = ldata.get("Player") else {
            panic!("player");
        };
        let Some(Value::List(items)) = player.get("Inventory") else {
            panic!("inventory");
        };
        // Sword untouched, user map untouched, our map in the first free slot.
        assert!(items
            .iter()
            .any(|e| item_slot(e) == Some(0) && !is_filled_map(e)));
        assert!(items
            .iter()
            .any(|e| item_slot(e) == Some(5) && is_filled_map(e)));
        assert!(items
            .iter()
            .any(|e| item_slot(e) == Some(1) && is_filled_map(e)));
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn respects_existing_idcounts_and_replaces_old_item() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let data_dir = world.join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        write_gzip_nbt(
            &data_dir.join("idcounts.dat"),
            &build_idcounts(FIRST_MAP_ID + 5, DATA_VERSION),
        )
        .unwrap();

        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        let preview = PreviewAccumulator::new(&xzbbox);
        write_map_item(&world, &preview, &xzbbox, next_map_id(&world.join("data"))).unwrap();
        assert!(map_file(&world, FIRST_MAP_ID + 6).exists());

        // A second run must not stack a second map item.
        write_map_item(&world, &preview, &xzbbox, next_map_id(&world.join("data"))).unwrap();
        let Value::Compound(level) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
            panic!("level root");
        };
        let Some(Value::Compound(ldata)) = level.get("Data") else {
            panic!("level data");
        };
        let Some(Value::Compound(player)) = ldata.get("Player") else {
            panic!("player");
        };
        let Some(Value::List(items)) = player.get("Inventory") else {
            panic!("inventory");
        };
        assert_eq!(items.iter().filter(|e| is_filled_map(e)).count(), 1);
    }
    /// Makes `world` a One World of two recorded areas with previews.
    fn two_areas(world: &Path) {
        let previews = world.join(crate::one_world::PREVIEW_DIR);
        std::fs::create_dir_all(&previews).unwrap();
        // Two 128x256 areas side by side, one red and one blue.
        let area = |id: u32, min_x: i32, rgb: [u8; 3]| {
            let name = format!("area-{id}.png");
            image::RgbaImage::from_pixel(64, 128, image::Rgba([rgb[0], rgb[1], rgb[2], 255]))
                .save(previews.join(&name))
                .unwrap();
            serde_json::json!({
                "id": id, "generated_at": 0, "arnis_version": "test",
                "min_x": min_x, "min_z": 0, "max_x": min_x + 127, "max_z": 255,
                "min_lat": 0.0, "min_lon": 0.0, "max_lat": 0.0, "max_lon": 0.0,
                "preview": format!("{}/{name}", crate::one_world::PREVIEW_DIR),
            })
        };
        let manifest = serde_json::json!({
            "version": crate::one_world::MANIFEST_VERSION, "created_with": "test",
            "created_at": 0, "origin_lat": 0.0, "origin_lon": 0.0, "scale": 1.0,
            "ground_level": -62, "terrain": false, "disable_height_limit": false,
            "aws_only_elevation": false, "elevation": null, "next_area_id": 3,
            "areas": [area(1, 0, [200, 0, 0]), area(2, 128, [0, 0, 200])],
        });
        std::fs::write(
            crate::one_world::Manifest::path_in(world),
            manifest.to_string(),
        )
        .unwrap();
    }

    #[test]
    fn a_redraw_does_not_replace_a_sign_when_the_counter_is_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        two_areas(&world);
        let store = MapStore::open(&world).unwrap();
        let sign = build_map_dat(vec![5; 128 * 128], 0, false, 0, 0, store.data_version);
        store.write_map(FIRST_MAP_ID, &sign).unwrap();
        let id = redraw_one_world_map(&world).unwrap();
        assert_eq!(id, FIRST_MAP_ID + 1);
        assert_eq!(map_counter(&store.dir), id);
        assert_eq!(read_gzip_nbt(&store.map_path(FIRST_MAP_ID)).unwrap(), sign);
    }

    #[test]
    fn a_redraw_leaves_the_players_maps_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        two_areas(&world);
        // The player's own locked map, kept in the first hotbar slot.
        let store = MapStore::open(&world).unwrap();
        let theirs = build_map_dat(vec![5; 128 * 128], 0, false, 0, 0, store.data_version);
        store.write_map(7, &theirs).unwrap();
        let before = std::fs::read(store.map_path(7)).unwrap();
        let level = world.join("level.dat");
        let mut root = read_gzip_nbt(&level).unwrap();
        if let Value::Compound(r) = &mut root {
            if let Some(Value::Compound(data)) = r.get_mut("Data") {
                if let Some(Value::Compound(player)) = data.get_mut("Player") {
                    player.insert(
                        "Inventory".to_string(),
                        Value::List(vec![map_item_entry(7, 0)]),
                    );
                }
            }
        }
        write_gzip_nbt(&level, &root).unwrap();

        assert_eq!(repaint_job_map(&world).unwrap(), None);
        let id = redraw_one_world_map(&world).unwrap();
        assert_ne!(id, 7);
        assert_eq!(std::fs::read(store.map_path(7)).unwrap(), before);
        let held = |slot: i8, map: i32| {
            inventory_items(&world)
                .iter()
                .any(|e| item_slot(e) == Some(slot) && item_map_id(e) == Some(map))
        };
        assert!(held(0, 7) && held(1, id));
        let recorded = || {
            crate::one_world::Manifest::load(&world)
                .unwrap()
                .unwrap()
                .map_id
        };
        assert_eq!(recorded(), Some(id));
        // Later redraws repaint that map and hand out no second one.
        assert_eq!(redraw_one_world_map(&world).unwrap(), id);
        assert_eq!(repaint_job_map(&world).unwrap(), Some(id));
        assert_eq!(inventory_items(&world).len(), 2);
        assert_eq!(std::fs::read(store.map_path(7)).unwrap(), before);
    }

    #[test]
    fn a_redraw_uses_only_the_upgraded_worlds_singleplayer_file() {
        let tmp = tempfile::tempdir().unwrap();
        let world = tmp.path();
        two_areas(world);
        let level = world.join("level.dat");
        let data = HashMap::from([
            ("DataVersion".into(), Value::Int(5141)),
            (
                "singleplayer_uuid".into(),
                Value::IntArray(fastnbt::IntArray::new(vec![0, 0, 0, 42])),
            ),
        ]);
        write_gzip_nbt(
            &level,
            &Value::Compound(HashMap::from([("Data".into(), Value::Compound(data))])),
        )
        .unwrap();
        let before = std::fs::read(&level).unwrap();
        let dir = world.join("players/data");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("00000000-0000-0000-0000-00000000002a.dat");
        let other = dir.join("00000000-0000-0000-0000-000000000000.dat");
        let mut player = HashMap::from([
            ("Inventory".into(), Value::List(vec![map_item_entry(7, 0)])),
            ("XpLevel".into(), Value::Int(12)),
        ]);
        write_gzip_nbt(&other, &Value::Compound(player.clone())).unwrap();
        let untouched = std::fs::read(&other).unwrap();
        // A missing file must not cause a different player's inventory to be used.
        assert!(redraw_one_world_map(world).is_err());
        assert!(!path.exists());
        let full = Value::List((0..36).map(|s| map_item_entry(s.into(), s)).collect());
        let full = Value::Compound(HashMap::from([("Inventory".into(), full)]));
        write_gzip_nbt(&path, &full).unwrap();
        assert_eq!(
            redraw_one_world_map(world).unwrap_err(),
            "player inventory is full"
        );
        assert_eq!(read_gzip_nbt(&path).unwrap(), full);
        assert!(crate::one_world::Manifest::load(world)
            .unwrap()
            .unwrap()
            .map_id
            .is_none());
        assert_eq!(
            std::fs::read_dir(world.join("data/minecraft/maps"))
                .unwrap()
                .count(),
            0
        );

        write_gzip_nbt(&path, &Value::Compound(player.clone())).unwrap();
        assert_eq!(hotbar_map_id(world), Some(7));
        let id = redraw_one_world_map(world).unwrap();
        assert_ne!(id, 7);
        assert!(world
            .join(format!("data/minecraft/maps/{id}.dat"))
            .is_file());
        assert_eq!(redraw_one_world_map(world).unwrap(), id);
        player.insert(
            "Inventory".into(),
            Value::List(vec![map_item_entry(7, 0), map_item_entry(id, 1)]),
        );
        assert_eq!(read_gzip_nbt(&path).unwrap(), Value::Compound(player));
        assert_eq!(std::fs::read(other).unwrap(), untouched);
        assert_eq!(std::fs::read(level).unwrap(), before);
    }

    #[test]
    fn a_world_from_before_the_id_was_recorded_keeps_its_map() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        let xzbbox = XZBBox::rect_from_xz_lengths(100.0, 100.0).unwrap();
        write_map_item(
            &world,
            &PreviewAccumulator::new(&xzbbox),
            &xzbbox,
            FIRST_MAP_ID,
        )
        .unwrap();
        two_areas(&world);
        assert_eq!(repaint_job_map(&world).unwrap(), Some(FIRST_MAP_ID));
        assert_eq!(redraw_one_world_map(&world).unwrap(), FIRST_MAP_ID);
        assert_eq!(inventory_items(&world).len(), 1);
    }

    #[test]
    fn map_item_only_touches_no_region() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            std::path::PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
        two_areas(&world);

        // A region file of the world: the redraw must not touch it.
        let region = world.join("region");
        std::fs::create_dir_all(&region).unwrap();
        let region_file = region.join("r.0.0.mca");
        std::fs::write(&region_file, b"chunks").unwrap();
        let before = std::fs::metadata(&region_file).unwrap().modified().unwrap();
        let regions = |dir: &Path| {
            let mut names: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        let listed = regions(&region);

        let colors = |id: i32| {
            let Value::Compound(root) =
                read_gzip_nbt(&world.join(format!("data/map_{id}.dat"))).unwrap()
            else {
                panic!("map root");
            };
            let Some(Value::Compound(data)) = root.get("data") else {
                panic!("map data");
            };
            let Some(Value::ByteArray(c)) = data.get("colors") else {
                panic!("colors");
            };
            c.to_vec()
        };
        // A job only repaints a map its head piece made; it never adds one.
        assert_eq!(repaint_job_map(&world).unwrap(), None);
        assert_eq!(hotbar_map_id(&world), None);
        let id = redraw_one_world_map(&world).unwrap();
        assert_eq!(repaint_job_map(&world).unwrap(), Some(id));
        // 256x256 blocks at 2 blocks per pixel: the left half red, the right half blue.
        let c = colors(id);
        assert_eq!(c[64 * 128 + 10], nearest_map_color(200, 0, 0) as i8);
        assert_eq!(c[64 * 128 + 117], nearest_map_color(0, 0, 200) as i8);
        // A second run repaints the same map rather than adding one.
        assert_eq!(redraw_one_world_map(&world).unwrap(), id);
        assert_eq!(hotbar_map_id(&world), Some(id));
        assert_eq!(
            std::fs::metadata(&region_file).unwrap().modified().unwrap(),
            before
        );
        assert_eq!(regions(&region), listed);
    }
}
