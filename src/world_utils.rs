use crate::celestial::CelestialBody;
use crate::coordinate_system::geographic::LLBBox;
use crate::retrieve_data;
use fastnbt::Value;
use flate2::read::GzDecoder;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::{fs, io::Write};

/// Replaces `path` by writing a temporary beside it and renaming it into place.
///
/// `level.dat` is rewritten by several features, and a plain `fs::write`
/// truncates it first: a crash, a full disk or a pulled plug in that window
/// leaves a zero length or half written `level.dat`, which Minecraft cannot
/// open, and the world is gone. A rename either happens or does not.
pub fn replace_file_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    // A rename is only atomic within one filesystem, so the temporary has to be
    // a sibling; `with_extension` keeps it in the same directory by
    // construction, and a path with no directory at all has nowhere to put one.
    if path.parent().is_none() {
        return Err(format!("{} has no parent directory", path.display()));
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if let Err(e) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write {}: {e}", tmp.display()));
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("replace {}: {e}", path.display())
    })
}

/// The Desktop, else home, for .mcworld output. Only names it, so it asks no permission.
pub fn default_bedrock_output_directory() -> PathBuf {
    dirs::desktop_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The first writable of Desktop, Documents, Downloads and home for .mcworld output.
pub fn get_bedrock_output_directory() -> PathBuf {
    [
        dirs::desktop_dir(),
        dirs::document_dir(),
        dirs::download_dir(),
        dirs::home_dir(),
    ]
    .into_iter()
    .flatten()
    .find(|dir| is_writable_dir(dir))
    .unwrap_or_else(|| PathBuf::from("."))
}

/// Whether a file can be created in `dir`, found by creating one since ACLs decide it.
pub fn is_writable_dir(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".arnis-write-test-{}", unique_suffix()));
    let created = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    if created {
        let _ = fs::remove_file(&probe);
    }
    created
}

/// Process id, clock and a counter, for names no other run or call picks at once.
pub fn unique_suffix() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{}-{nanos:x}-{n}", std::process::id())
}

/// Returns Luanti's worlds directory for the current OS.
/// Windows: %APPDATA%\Minetest\worlds
/// macOS:   ~/Library/Application Support/minetest/worlds
/// Linux:   ~/.minetest/worlds
/// Falls back to Desktop/Arnis Luanti Worlds if no path can be resolved.
pub fn get_luanti_worlds_directory() -> PathBuf {
    let base = if cfg!(target_os = "windows") {
        dirs::data_dir().map(|p| p.join("Minetest"))
    } else if cfg!(target_os = "macos") {
        dirs::data_dir().map(|p| p.join("minetest"))
    } else {
        dirs::home_dir().map(|p| p.join(".minetest"))
    };

    base.map(|p| p.join("worlds")).unwrap_or_else(|| {
        dirs::desktop_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Arnis Luanti Worlds")
    })
}

/// Hytale's `UserData/Saves` (native, then Flatpak) once the game has run, else Desktop/Arnis Hytale Worlds.
pub fn get_hytale_saves_directory() -> PathBuf {
    let native = dirs::data_dir().map(|d| d.join("Hytale"));
    let flatpak =
        dirs::home_dir().map(|h| h.join(".var/app/com.hypixel.HytaleLauncher/data/Hytale"));
    [native, flatpak]
        .into_iter()
        .flatten()
        .map(|game| game.join("UserData"))
        .find(|user_data| user_data.is_dir())
        .map(|user_data| user_data.join("Saves"))
        .unwrap_or_else(|| {
            dirs::desktop_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Arnis Hytale Worlds")
        })
}

/// The first free "Arnis {game} World N" folder in `base_dir`, for Luanti and Hytale.
pub fn new_sandbox_world(base_dir: &Path, game: &str) -> (PathBuf, String) {
    let _ = fs::create_dir_all(base_dir);
    let name = (1..)
        .map(|n| format!("Arnis {game} World {n}"))
        .find(|candidate| !base_dir.join(candidate).exists())
        .expect("an unused world name");
    (base_dir.join(&name), name)
}

/// Gets the area name for a given bounding box using the center point.
pub fn get_area_name_for_bedrock(bbox: &LLBBox) -> String {
    let center_lat = (bbox.min().lat() + bbox.max().lat()) / 2.0;
    let center_lon = (bbox.min().lng() + bbox.max().lng()) / 2.0;

    match retrieve_data::fetch_area_name(center_lat, center_lon) {
        Ok(Some(name)) => name,
        _ => "Unknown Location".to_string(),
    }
}

/// Replaces characters that are invalid on Windows/macOS/Linux with `_`, trims
/// whitespace, and limits length to prevent excessively long filenames.
/// Unlike [`sanitize_for_filename`], an all-invalid/empty input is returned
/// as an empty string rather than masked behind a fallback label, so callers
/// that need to distinguish "nothing usable survived" from a real sanitized
/// value (e.g. a custom world name) can do so unambiguously.
fn sanitize_chars_and_trim(name: &str) -> String {
    sanitize_chars_and_trim_capped(name, MAX_FILENAME_BYTES)
}

/// Byte budget for a name derived from an area/place lookup. Kept well under
/// the 255-byte limit filesystems put on a single path component, because
/// these names get wrapped in longer strings (`Arnis {name}.mcworld`).
const MAX_FILENAME_BYTES: usize = 64;

/// Longest custom world name kept, counted in characters (not bytes) so the
/// limit means the same thing in every script. The window's name fields take
/// 32, Minecraft's own limit; 48 here keeps longer names from before working.
pub const MAX_CUSTOM_WORLD_NAME_CHARS: usize = 48;

/// Byte budget for a custom world name. Sized so the character cap above is
/// always the binding limit - even at UTF-8's 4 bytes per character, plus
/// room for a `" (99)"` de-duplication suffix - while still leaving the
/// directory name inside the filesystem's 255-byte component limit.
const MAX_CUSTOM_WORLD_NAME_BYTES: usize = MAX_CUSTOM_WORLD_NAME_CHARS * 4 + 5;

/// Sanitizes a user-supplied world name, capping it by characters so a
/// non-Latin name isn't silently cut to a fraction of what was typed the way
/// a byte cap would (48 Japanese characters are 144 bytes).
fn sanitize_custom_world_name(name: &str) -> String {
    let capped: String = name.chars().take(MAX_CUSTOM_WORLD_NAME_CHARS).collect();
    sanitize_chars_and_trim_capped(&capped, MAX_CUSTOM_WORLD_NAME_BYTES)
}

/// Shared body of [`sanitize_chars_and_trim`], with the byte budget supplied
/// by the caller.
fn sanitize_chars_and_trim_capped(name: &str, max_bytes: usize) -> String {
    // Windows forbids directory/file names ending in '.' or ' ' (trailing
    // dots/spaces are silently stripped by the OS, which would make our
    // sanitized name mismatch the actual created directory). Strip any
    // trailing run of either so what we return is what actually lands on
    // disk on every platform.
    let strip_trailing_unsafe = |s: &str| -> String {
        s.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            .to_string()
    };

    let invalid_chars = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let mut sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_control() || invalid_chars.contains(&c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    sanitized = strip_trailing_unsafe(sanitized.trim());

    // Limit length to avoid excessively long filenames
    if sanitized.len() > max_bytes {
        // Find a valid UTF-8 char boundary at or before max_bytes
        let cutoff = sanitized
            .char_indices()
            .take_while(|(idx, _)| *idx < max_bytes)
            .last()
            .map(|(idx, ch)| idx + ch.len_utf8())
            .unwrap_or(0);
        sanitized.truncate(cutoff);
        // Truncation can newly expose a trailing dot/space/whitespace run.
        sanitized = strip_trailing_unsafe(&sanitized);
    }

    sanitized
}

pub fn world_folder_name(raw: &str) -> Option<String> {
    Some(sanitize_custom_world_name(raw)).filter(|n| !n.is_empty())
}

/// Sanitizes an area name for safe use in filesystem paths.
/// Replaces characters that are invalid on Windows/macOS/Linux, trims whitespace,
/// and limits length to prevent excessively long filenames.
pub fn sanitize_for_filename(name: &str) -> String {
    let sanitized = sanitize_chars_and_trim(name);
    if sanitized.is_empty() {
        "Unknown Location".to_string()
    } else {
        sanitized
    }
}

/// Builds the Bedrock output path and level name for a given bounding box.
/// Combines area name lookup, sanitization, and path construction.
pub fn build_bedrock_output(
    bbox: &LLBBox,
    output_dir: PathBuf,
    body: CelestialBody,
) -> (PathBuf, String) {
    // Nominatim would reverse-geocode lunar coordinates into a terrestrial place.
    let area_name = if body.is_earth() {
        get_area_name_for_bedrock(bbox)
    } else {
        body.display_name().to_string()
    };
    let safe_name = sanitize_for_filename(&area_name);
    let filename = format!("Arnis {safe_name}.mcworld");
    let lvl_name = format!("Arnis World: {safe_name}");
    (output_dir.join(&filename), lvl_name)
}

/// Creates a new Java Edition world in the given base directory.
///
/// Generates a unique "Arnis World N" name, creates the directory structure
/// (with a `region/` subdirectory), writes the region template, level.dat
/// (with updated name, timestamp, and spawn position), and icon.png.
///
/// Returns the full path to the newly created world directory.
pub fn create_new_world(base_path: &Path) -> Result<String, String> {
    create_new_world_with_name(base_path, None)
}

/// Same as [`create_new_world`], but lets the caller request a specific world
/// name instead of the auto-generated "Arnis World N" scheme. `custom_name` is
/// sanitized for filesystem safety and de-duplicated against existing worlds
/// in `base_path` (appending " (2)", " (3)", ... on collision). A `None`,
/// empty/whitespace-only, or entirely-invalid custom name falls back to the
/// default "Arnis World N" scheme.
///
/// Returns the full path to the newly created world directory.
pub fn create_new_world_with_name(
    base_path: &Path,
    custom_name: Option<&str>,
) -> Result<String, String> {
    let unique_name: String = match custom_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw_name) => generate_unique_custom_world_name(base_path, raw_name),
        None => generate_unique_default_world_name(base_path),
    };

    let new_world_path: PathBuf = base_path.join(&unique_name);
    write_world_skeleton(&new_world_path, &unique_name, true)?;
    Ok(new_world_path.display().to_string())
}

/// Flat template chunks the skeleton writes as `region/r.0.0.mca`. Embedded packed, as
/// `src/build.rs` leaves it: 4 MB that are nearly all zeros, so never kept unpacked.
fn region_template() -> Vec<u8> {
    let packed = include_bytes!(concat!(env!("OUT_DIR"), "/region.template.zst"));
    zstd::decode_all(&packed[..]).expect("the embedded region template unpacks")
}

/// Deletes `region/r.0.0.mca` while it is still exactly the skeleton's template, so a void
/// world keeps no flat chunks where its area never reaches. A file anything has written to
/// is left alone.
pub fn remove_untouched_template_region(world_path: &Path) {
    let path = world_path.join("region").join("r.0.0.mca");
    let template = region_template();
    let untouched = fs::metadata(&path).is_ok_and(|m| m.len() == template.len() as u64)
        && fs::read(&path).is_ok_and(|bytes| bytes == template);
    if untouched {
        let _ = fs::remove_file(&path);
    }
}

/// Seed for a world this build creates now.
pub fn new_level_seed() -> i64 {
    let (version, build) = (env!("CARGO_PKG_VERSION"), env!("ARNIS_BUILD_HASH"));
    // A command-line run with --seed repeats its world, so date and chance stay out.
    let look = crate::deterministic_rng::world_seed();
    if look != 0 && !crate::progress::is_running_with_gui() {
        return level_seed(0, version, build, fmix(look));
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    level_seed(secs, version, build, rand::random())
}

fn level_seed(secs: u64, version: &str, build: &str, salt: u64) -> i64 {
    let release = version.split(['-', '+']).next().unwrap_or_default();
    let mut numbers = release.split('.').map(|n| n.parse::<u64>().unwrap_or(0));
    let mut next = |max: u64| numbers.next().unwrap_or(0).min(max);
    let version = (next(7) << 9) | (next(31) << 4) | next(15);
    let (commit, suffix) = build.split_once('-').unwrap_or((build, ""));
    let prefix = commit
        .get(..4)
        .filter(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|p| u64::from_str_radix(p, 16).ok());
    let state = match (prefix, suffix) {
        (Some(_), "") => 0,
        (Some(_), _) => 1,
        (None, _) if build == "unknown" => 2,
        (None, _) => 3,
    };
    let parts: [(u64, u32); 5] = [
        (secs.saturating_sub(1_767_225_600) / 86_400, 14),
        (version, 12),
        (prefix.unwrap_or(0), 16),
        (state, 2),
        (salt, 12),
    ];
    let x = parts.iter().rev().fold(0u64, |acc, &(v, bits)| {
        (acc << bits) | (v & ((1u64 << bits) - 1))
    });
    let x = x | ((fmix(x ^ SEED_KEY) >> 56) << 56);
    fmix(x ^ SEED_KEY) as i64
}

const SEED_KEY: u64 = 0x6a09_e667_f3bc_c909;

fn fmix(mut z: u64) -> u64 {
    z ^= z >> 33;
    z = z.wrapping_mul(0xff51_afd7_ed55_8ccd);
    z ^= z >> 33;
    z = z.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    z ^ (z >> 33)
}

/// Writes `level.dat`, the icon and `region/` for a new Java world. One World
/// skips the region template, whose placeholder chunks it would not overwrite.
pub fn write_world_skeleton(
    new_world_path: &Path,
    level_name: &str,
    with_template_region: bool,
) -> Result<(), String> {
    let unique_name = level_name.to_string();

    // Create the new world directory structure
    fs::create_dir_all(new_world_path.join("region"))
        .map_err(|e| format!("Failed to create world directory: {e}"))?;

    // Copy the region template file
    if with_template_region {
        let region_path = new_world_path.join("region").join("r.0.0.mca");
        fs::write(&region_path, region_template())
            .map_err(|e| format!("Failed to create region file: {e}"))?;
    }

    // Add the level.dat file
    const LEVEL_TEMPLATE: &[u8] = include_bytes!("../assets/minecraft/level.dat");

    // Decompress the gzipped level.template
    let mut decoder = GzDecoder::new(LEVEL_TEMPLATE);
    let mut decompressed_data = Vec::new();
    decoder
        .read_to_end(&mut decompressed_data)
        .map_err(|e| format!("Failed to decompress level.template: {e}"))?;

    // Parse the decompressed NBT data
    let mut level_data: Value = fastnbt::from_bytes(&decompressed_data)
        .map_err(|e| format!("Failed to parse level.dat template: {e}"))?;

    // Modify the LevelName, LastPlayed and player position fields
    if let Value::Compound(ref mut root) = level_data {
        if let Some(Value::Compound(ref mut data)) = root.get_mut("Data") {
            // Update LevelName
            data.insert("LevelName".to_string(), Value::String(unique_name.clone()));

            if let Some(Value::Compound(settings)) = data.get_mut("WorldGenSettings") {
                settings.insert("seed".to_string(), Value::Long(new_level_seed()));
            }

            // Update LastPlayed to the current Unix time in milliseconds
            let current_time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| format!("Failed to get current time: {e}"))?;
            let current_time_millis = current_time.as_millis() as i64;
            data.insert("LastPlayed".to_string(), Value::Long(current_time_millis));

            // Update player position and rotation
            if let Some(Value::Compound(ref mut player)) = data.get_mut("Player") {
                // The template has no matching playerdata file. Without its UUID,
                // Java 26.1+ migrates this embedded player (including the map)
                // when it upgrades the world on first open.
                player.remove("UUID");

                if let Some(Value::List(ref mut pos)) = player.get_mut("Pos") {
                    if pos.len() < 3 {
                        return Err(
                            "Invalid level.dat template: Player Pos list has fewer than 3 elements"
                                .to_string(),
                        );
                    }
                    if let Value::Double(ref mut x) = pos[0] {
                        *x = -5.0;
                    }
                    if let Value::Double(ref mut y) = pos[1] {
                        *y = -61.0;
                    }
                    if let Value::Double(ref mut z) = pos[2] {
                        *z = -5.0;
                    }
                }

                if let Some(Value::List(ref mut rot)) = player.get_mut("Rotation") {
                    if rot.is_empty() {
                        return Err(
                            "Invalid level.dat template: Player Rotation list is empty".to_string()
                        );
                    }
                    if let Value::Float(ref mut x) = rot[0] {
                        *x = -45.0;
                    }
                }
            }
        }
    }

    // Serialize the updated NBT data back to bytes
    let serialized_level_data: Vec<u8> = fastnbt::to_bytes(&level_data)
        .map_err(|e| format!("Failed to serialize updated level.dat: {e}"))?;

    // Compress the serialized data back to gzip
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&serialized_level_data)
        .map_err(|e| format!("Failed to compress updated level.dat: {e}"))?;
    let compressed_level_data = encoder
        .finish()
        .map_err(|e| format!("Failed to finalize compression for level.dat: {e}"))?;

    // Write the level.dat file
    fs::write(new_world_path.join("level.dat"), compressed_level_data)
        .map_err(|e| format!("Failed to create level.dat file: {e}"))?;

    // Add the icon.png file
    const ICON_TEMPLATE: &[u8] = include_bytes!("../assets/minecraft/icon.png");
    fs::write(new_world_path.join("icon.png"), ICON_TEMPLATE)
        .map_err(|e| format!("Failed to create icon.png file: {e}"))?;

    Ok(())
}

/// What grows a world on disk beyond its block area.
#[derive(Clone, Copy, Debug)]
pub struct WorldSizeOptions {
    pub interior: bool,
    pub bake_lighting: bool,
    pub voxy_lod: bool,
    pub dh_lod: bool,
    pub caves: bool,
    pub fillground: bool,
    /// The extended build height, where filled ground and caves reach 2000 blocks down.
    pub tall: bool,
    /// Filled ground and caves on flat land grow with the rock under it.
    pub ground_level: i32,
}

impl Default for WorldSizeOptions {
    fn default() -> Self {
        Self {
            interior: false,
            bake_lighting: false,
            voxy_lod: false,
            dh_lod: false,
            caves: false,
            fillground: false,
            tall: false,
            ground_level: crate::args::DEFAULT_GROUND_LEVEL,
        }
    }
}

impl WorldSizeOptions {
    pub fn of(args: &crate::args::Args) -> Self {
        Self {
            interior: args.interior,
            bake_lighting: args.bake_lighting,
            voxy_lod: args.voxy_lod,
            dh_lod: args.dh_lod,
            caves: args.caves,
            fillground: args.fillground,
            tall: args.disable_height_limit,
            ground_level: args.ground_level,
        }
    }
}

/// Free space a run leaves beside the world it writes, and the whole check for a small one.
pub const DISK_HEADROOM_BYTES: u64 = 3 * 1024 * 1024 * 1024;

// MiB per km² of blocks of a finished Java world, from 1 km² runs of the 3.4 build with the
// window's defaults (the test below lists them). A chunk nearly always fits one 4 KiB region
// sector, so the landscape matters little until the ground is filled.
const BASE_MIB: f64 = 17.0;
const INTERIOR_MIB: f64 = 10.0;
const LIGHT_MIB: f64 = 11.0;
const VOXY_MIB: f64 = 12.0;
const DH_MIB: f64 = 8.0;
/// Filled ground and caves on flat land, and per block of rock under the default level's.
const FILL_FLAT: (f64, f64) = (0.1, 0.03);
const CAVES_FLAT: (f64, f64) = (1.5, 0.22);
/// The same in the Alps, at vanilla height and with Java's extended build height.
const FILL_ALPS: (f64, f64) = (8.0, 20.0);
const CAVES_ALPS: (f64, f64) = (26.0, 48.0);
/// A finished Bedrock .mcworld against the Java world.
const BEDROCK_SHARE: f64 = 0.45;
/// The most a measured world needed beyond the table, which the disk check charges instead:
/// the Black Forest 21.7, Manhattan's interiors +16.5.
const BASE_WORST_MIB: f64 = 22.0;
const INTERIOR_WORST_MIB: f64 = 17.0;
/// Bedrock holds its staging folder and the .mcworld at once, Luanti its map.sqlite: at the
/// peak of a run the most measured was 0.77 and 0.75 of the Java world.
const BEDROCK_PEAK_SHARE: f64 = 0.78;
const OTHER_PEAK_SHARE: f64 = 0.75;

/// Rock between `level` and the bedrock plane 64 under it, on a section line, never below -64.
fn rock_under(level: i32) -> f64 {
    let floor = (level - 64).div_euclid(16) * 16;
    f64::from(level - floor.max(crate::world_editor::DEFAULT_MIN_Y))
}

/// MiB per km² of blocks of a finished Java world, on flat land and in the Alps; `worst` takes
/// the costliest measured landscape and interiors instead of the usual ones.
fn java_mib_per_km2(
    o: WorldSizeOptions,
    format: crate::world_editor::WorldFormat,
    worst: bool,
) -> (f64, f64) {
    let (base, interior) = if worst {
        (BASE_WORST_MIB, INTERIOR_WORST_MIB)
    } else {
        (BASE_MIB, INTERIOR_MIB)
    };
    let light = o.bake_lighting || o.voxy_lod || o.dh_lod;
    let base: f64 = [
        (true, base),
        (o.interior, interior),
        (light, LIGHT_MIB),
        (o.voxy_lod, VOXY_MIB),
        (o.dh_lod, DH_MIB),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, mib)| mib)
    .sum();
    let rock = rock_under(o.ground_level) - rock_under(crate::args::DEFAULT_GROUND_LEVEL);
    // Only Java builds deeper with the extended height; Bedrock raises its top alone.
    let deep = o.tall && format == crate::world_editor::WorldFormat::JavaAnvil;
    let alps = |(vanilla, tall): (f64, f64)| if deep { tall } else { vanilla };
    let (flat, mountains) = if o.caves {
        (CAVES_FLAT.0 + CAVES_FLAT.1 * rock, alps(CAVES_ALPS))
    } else if o.fillground {
        (FILL_FLAT.0 + FILL_FLAT.1 * rock, alps(FILL_ALPS))
    } else {
        (0.0, 0.0)
    };
    (base + flat, base + flat.max(mountains))
}

/// What a finished world of `blocks_km2` takes on disk in MiB, on flat land and in the Alps.
/// None for Luanti and Hytale, which were not measured.
#[cfg_attr(not(any(feature = "gui", test)), allow(dead_code))]
pub fn typical_world_mib(
    blocks_km2: f64,
    format: crate::world_editor::WorldFormat,
    o: WorldSizeOptions,
) -> Option<(f64, f64)> {
    use crate::world_editor::WorldFormat::{BedrockMcWorld, JavaAnvil};
    let share = match format {
        JavaAnvil => 1.0,
        BedrockMcWorld => BEDROCK_SHARE,
        _ => return None,
    };
    let (flat, mountains) = java_mib_per_km2(o, format, false);
    let km2 = blocks_km2.max(0.0) * share;
    Some((flat * km2, mountains * km2))
}

/// Most disk a world of `blocks_km2` (ground times scale², in km² of blocks) takes while it is
/// written: the mountain end of the table with the costliest measured landscape.
pub fn estimated_world_bytes(
    blocks_km2: f64,
    format: crate::world_editor::WorldFormat,
    o: WorldSizeOptions,
) -> u64 {
    use crate::world_editor::WorldFormat::{BedrockMcWorld, JavaAnvil};
    const MIB: f64 = 1024.0 * 1024.0;
    let share = match format {
        JavaAnvil => 1.0,
        BedrockMcWorld => BEDROCK_PEAK_SHARE,
        _ => OTHER_PEAK_SHARE,
    };
    let per_km2 = java_mib_per_km2(o, format, true).1 * share;
    // Plus level.dat, map items, signage, datapacks and region headers (about 4 MiB).
    ((blocks_km2.max(0.0) * per_km2 + 8.0) * MIB) as u64
}

/// km² of blocks the run writes for `bbox`, from the projection it builds with: scale²,
/// and in a One World the Mercator stretch away from the world's origin.
pub fn blocks_km2(args: &crate::args::Args, bbox: &LLBBox) -> f64 {
    match crate::projection::ProjectionSpec::from_args(args).transformer(bbox) {
        Ok((_, r)) => (r.max_x() - r.min_x() + 1) as f64 * (r.max_z() - r.min_z() + 1) as f64 / 1e6,
        Err(_) => bbox.area_km2() * args.scale * args.scale,
    }
}

/// Why a run is refused before it fetches anything.
#[derive(Debug)]
pub struct RunSizeError {
    /// Refused for its area rather than for the disk.
    #[cfg_attr(not(any(feature = "gui", test)), allow(dead_code))]
    pub area: bool,
    pub detail: String,
}

impl RunSizeError {
    /// Fits the GUI's status line.
    #[cfg_attr(not(any(feature = "gui", test)), allow(dead_code))]
    pub fn short(&self) -> &'static str {
        if self.area {
            retrieve_data::AREA_TOO_LARGE
        } else {
            "Not enough disk space available."
        }
    }
}

/// Refuses a run the tile archive or the disk cannot take. Wants the run's final `args` and
/// `bbox`, so a One World's own scale and frame and every option override are counted.
pub fn check_run_size(
    args: &crate::args::Args,
    bbox: &LLBBox,
    format: crate::world_editor::WorldFormat,
    dir: &Path,
) -> Result<(), RunSizeError> {
    if args.mapillary_probe || args.prewarm {
        return Ok(());
    }
    let from_archive = !args.skip_osm()
        && args.file.is_none()
        && !args.no_tile_archive
        && args.osm_pbf.is_none()
        && !args.osm_tiles_url.is_empty();
    if from_archive {
        if let Err(e) = crate::osm_tiles::check_size(bbox, args.scale) {
            return Err(RunSizeError {
                area: true,
                detail: format!("The area is too large: {e}. Select a smaller area."),
            });
        }
    }
    let needed = estimated_world_bytes(blocks_km2(args, bbox), format, WorldSizeOptions::of(args));
    check_disk_space(dir, needed).map_err(|detail| RunSizeError {
        area: false,
        detail,
    })
}

/// `check_run_size`'s disk check again, for a run whose terrain fit just extended the build
/// height. Only caves and filled ground grow with it, so otherwise there is nothing to redo.
pub fn check_disk_for_extended_height(
    args: &crate::args::Args,
    bbox: &LLBBox,
    format: crate::world_editor::WorldFormat,
    dir: &Path,
) -> Result<(), String> {
    let km2 = blocks_km2(args, bbox);
    let options = WorldSizeOptions::of(args);
    let needed = estimated_world_bytes(
        km2,
        format,
        WorldSizeOptions {
            tall: true,
            ..options
        },
    );
    let before = estimated_world_bytes(
        km2,
        format,
        WorldSizeOptions {
            tall: false,
            ..options
        },
    );
    if needed <= before {
        return Ok(());
    }
    check_disk_space(dir, needed)
}

/// Fails when the disk that will hold `dir` has less than `needed` plus the headroom free.
/// Reads the nearest folder that exists, since a missing one confuses the Windows volume
/// lookup; a reading of 0 or an error is "can't tell" and lets the run go ahead (#824).
pub fn check_disk_space(dir: &Path, needed: u64) -> Result<(), String> {
    let mut probe = dir;
    let probe = loop {
        if probe.exists() {
            break probe.to_path_buf();
        }
        match probe.parent() {
            Some(parent) => probe = parent,
            None => break std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        }
    };
    let required = needed.saturating_add(DISK_HEADROOM_BYTES);
    match fs2::available_space(&probe) {
        Ok(free) if free > 0 && free < required => {
            const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
            Err(format!(
                "Not enough disk space: this world needs about {:.1} GB and {:.0} GB should stay free, but only {:.1} GB are free.",
                needed as f64 / GIB,
                DISK_HEADROOM_BYTES as f64 / GIB,
                free as f64 / GIB
            ))
        }
        Ok(_) => Ok(()),
        Err(e) => {
            eprintln!("Warning: Could not check disk space: {e}");
            Ok(())
        }
    }
}

/// Holds Minecraft's `session.lock` while Arnis writes a world.
pub struct SessionLock {
    // On Unix it is only held: closing it releases the fcntl lock.
    #[cfg_attr(unix, allow(dead_code))]
    file: fs::File,
    path: PathBuf,
}

/// Locks this process holds. Probing one would close a handle to it, and on
/// Unix closing any handle drops the process's lock.
static HELD_LOCKS: std::sync::Mutex<Vec<LockId>> = std::sync::Mutex::new(Vec::new());

#[derive(Clone, PartialEq)]
struct LockId {
    path: PathBuf,
    #[cfg(unix)]
    inode: (u64, u64),
}

impl LockId {
    fn of(path: &Path) -> Self {
        LockId {
            path: path.to_path_buf(),
            #[cfg(unix)]
            inode: unix_inode(path).unwrap_or_default(),
        }
    }

    fn is_held(path: &Path) -> bool {
        #[cfg(unix)]
        let inode = unix_inode(path);
        HELD_LOCKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|h| {
                #[cfg(unix)]
                if inode.is_some() && inode == Some(h.inode) {
                    return true;
                }
                h.path == path
            })
    }
}

#[cfg(unix)]
fn unix_inode(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

impl SessionLock {
    pub fn acquire(world_path: &Path) -> Result<Self, String> {
        let session_lock_path = world_path.join("session.lock");
        if LockId::is_held(&session_lock_path) {
            return Err("Failed to acquire lock on session.lock file: already held".to_string());
        }

        // Not truncated before the lock is ours: the holder's file stays intact.
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&session_lock_path)
            .map_err(|e| format!("Failed to create session.lock file: {e}"))?;

        // Java locks with fcntl. On Unix only that lock is taken: flock does not
        // see it on Linux, and on macOS the two would block each other.
        #[cfg(unix)]
        posix_lock(&file)
            .map_err(|e| format!("Failed to acquire lock on session.lock file: {e}"))?;
        #[cfg(not(unix))]
        fs2::FileExt::try_lock_exclusive(&file)
            .map_err(|e| format!("Failed to acquire lock on session.lock file: {e}"))?;

        file.set_len(0)
            .and_then(|_| (&file).write_all("\u{2603}".as_bytes()))
            .map_err(|e| format!("Failed to write to session.lock file: {e}"))?;

        HELD_LOCKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(LockId::of(&session_lock_path));
        Ok(SessionLock {
            file,
            path: session_lock_path,
        })
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        #[cfg(not(unix))]
        let _ = fs2::FileExt::unlock(&self.file);
        HELD_LOCKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|h| h.path != self.path);
    }
}

#[cfg(unix)]
fn posix_lock(file: &fs::File) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    // SAFETY: flock is plain data; zeroed is a valid whole-file request.
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK as _;
    fl.l_whence = libc::SEEK_SET as _;
    // SAFETY: the descriptor is open for the lifetime of `file`.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &fl) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn posix_lock_held_elsewhere(file: &fs::File) -> bool {
    use std::os::unix::io::AsRawFd;
    // SAFETY: as in `posix_lock`; F_GETLK only writes into `fl`.
    let mut fl: libc::flock = unsafe { std::mem::zeroed() };
    fl.l_type = libc::F_WRLCK as _;
    fl.l_whence = libc::SEEK_SET as _;
    let r = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut fl) };
    // F_UNLCK is an i32 on Linux and an i16 on macOS; l_type is always c_short.
    let unlocked: libc::c_short = libc::F_UNLCK as _;
    r == 0 && fl.l_type != unlocked
}

/// Whether another process holds the world's `session.lock`.
pub fn world_is_locked(world_path: &Path) -> bool {
    let path = world_path.join("session.lock");
    if !path.exists() || LockId::is_held(&path) {
        return false;
    }
    let file = match fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(f) => f,
        Err(e) => {
            return e.kind() == std::io::ErrorKind::PermissionDenied || is_sharing_violation(&e)
        }
    };
    #[cfg(unix)]
    {
        posix_lock_held_elsewhere(&file)
    }
    #[cfg(not(unix))]
    {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                let _ = fs2::FileExt::unlock(&file);
                false
            }
            Err(_) => true,
        }
    }
}

fn is_sharing_violation(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33))
}

/// Generates a unique "Arnis World N" name.
/// Checks for both "Arnis World X" and "Arnis World X: Location" patterns.
fn generate_unique_default_world_name(base_path: &Path) -> String {
    let mut counter: i32 = 1;
    loop {
        let candidate_name: String = format!("Arnis World {counter}");
        let candidate_path: PathBuf = base_path.join(&candidate_name);

        // Check for exact match (no location suffix)
        let exact_match_exists = candidate_path.exists();

        // Check for worlds with location suffix (Arnis World X: Location)
        let location_pattern = format!("Arnis World {counter}: ");
        let location_match_exists = fs::read_dir(base_path)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| entry.file_name().into_string().ok())
                    .any(|name| name.starts_with(&location_pattern))
            })
            .unwrap_or(false);

        if !exact_match_exists && !location_match_exists {
            return candidate_name;
        }
        counter += 1;
    }
}

/// Builds a unique world name from a user-supplied custom name: sanitizes it
/// for filesystem safety, then de-duplicates against existing worlds in
/// `base_path` by appending " (2)", " (3)", etc. Falls back to the default
/// "Arnis World N" scheme if nothing usable survives sanitization (e.g. the
/// input was only invalid characters).
fn generate_unique_custom_world_name(base_path: &Path, raw_name: &str) -> String {
    let sanitized = sanitize_custom_world_name(raw_name);

    // Nothing usable survived sanitization (e.g. the input was only invalid
    // characters), so fall back to the default naming scheme instead of
    // creating a world named after an empty string.
    if sanitized.is_empty() {
        return generate_unique_default_world_name(base_path);
    }

    if !base_path.join(&sanitized).exists() {
        return sanitized;
    }

    let mut counter: i32 = 2;
    loop {
        let candidate = format!("{sanitized} ({counter})");
        if !base_path.join(&candidate).exists() {
            return candidate;
        }
        counter += 1;
    }
}

/// Name of the bundled Java datapack that extends the Overworld build height.
pub const TALL_DATAPACK_NAME: &str = "arnis_tall";

/// Whether a Java world already carries the tall-world datapack.
#[cfg_attr(not(any(feature = "gui", test)), allow(dead_code))]
pub fn has_tall_datapack(world_path: &Path) -> bool {
    world_path
        .join("datapacks")
        .join(TALL_DATAPACK_NAME)
        .join("pack.mcmeta")
        .is_file()
}

/// Install the bundled tall-world datapack into a Java world and register it
/// in `level.dat`'s `Data.DataPacks.Enabled` so it auto-activates on first
/// load. The base `data/` tree uses the legacy flat dimension_type schema
/// (formats below 90, so up to 1.21.10); overlays carry the attributes schema
/// for formats 90-100 and the clock/`default_clock` schema for 101 and up,
/// since the schema is mutually incompatible across those eras.
/// Overlays must declare their range only via
/// `min_format`/`max_format`; the deprecated `formats` key makes 1.21.9+ drop
/// the whole overlays section and fall back to the legacy tree.
///
/// Every copy declares `min_y..=max_y`, which must be the bounds the world's chunks are
/// written for: `TALL_DATAPACK_FULL_RANGE`, or the part of it an area needs.
pub fn install_tall_datapack(
    world_path: &Path,
    min_y: i32,
    max_y: i32,
    version: crate::java_version::JavaVersion,
) -> Result<(), String> {
    const PACK_MCMETA: &[u8] = include_bytes!("../assets/minecraft/datapack_tall/pack.mcmeta");
    const OVERWORLD_JSON: &[u8] = include_bytes!(
        "../assets/minecraft/datapack_tall/data/minecraft/dimension_type/overworld.json"
    );
    const OVERLAY_ATTRIBUTES_JSON: &[u8] = include_bytes!(
        "../assets/minecraft/datapack_tall/overlay_attributes/data/minecraft/dimension_type/overworld.json"
    );
    const OVERLAY_2601_JSON: &[u8] = include_bytes!(
        "../assets/minecraft/datapack_tall/overlay_2601/data/minecraft/dimension_type/overworld.json"
    );

    let dp_root = world_path.join("datapacks").join(TALL_DATAPACK_NAME);

    // (overlay directory, embedded bytes); empty directory = base data/ tree.
    let mut dim_files: Vec<(&str, std::borrow::Cow<[u8]>)> = vec![
        ("", OVERWORLD_JSON.into()),
        ("overlay_attributes", OVERLAY_ATTRIBUTES_JSON.into()),
        ("overlay_2601", OVERLAY_2601_JSON.into()),
    ];
    if version == crate::java_version::JavaVersion::V1_20_1 {
        // 1.20.1 reads the base in its own form; 1.20.5 and later read the bundled one.
        dim_files[0].1 = dimension_before_1_20_5(OVERWORLD_JSON)?.into();
        dim_files.push((TALL_FLAT_OVERLAY.1, OVERWORLD_JSON.into()));
    }
    for (overlay, bytes) in dim_files {
        let mut dim_dir = dp_root.clone();
        if !overlay.is_empty() {
            dim_dir.push(overlay);
        }
        let dim_dir = dim_dir
            .join("data")
            .join("minecraft")
            .join("dimension_type");
        fs::create_dir_all(&dim_dir)
            .map_err(|e| format!("Failed to create datapack directories: {e}"))?;
        fs::write(
            dim_dir.join("overworld.json"),
            dimension_with_range(&bytes, min_y, max_y)?,
        )
        .map_err(|e| format!("Failed to write overworld.json: {e}"))?;
    }

    fs::write(
        dp_root.join("pack.mcmeta"),
        tall_mcmeta(PACK_MCMETA, version)?,
    )
    .map_err(|e| format!("Failed to write pack.mcmeta: {e}"))?;

    enable_datapack_in_level_dat(world_path, TALL_DATAPACK_NAME)?;

    Ok(())
}

/// The bundled pack.mcmeta, its base layer reaching down to `version`'s pack format.
/// The overlay a 1.20.1 world's tall pack gives 1.20.5 and later the bundled dimension in,
/// from the first format that reads it, through the last before `overlay_attributes`.
const TALL_FLAT_OVERLAY: ((u32, u32), &str) = ((41, 89), "overlay_flat");

/// A dimension type as 1.20.1 reads it, with its light level range wrapped in `value`.
fn dimension_before_1_20_5(bundled: &[u8]) -> Result<Vec<u8>, String> {
    let mut dim: serde_json::Value = serde_json::from_slice(bundled)
        .map_err(|e| format!("Failed to read the bundled overworld.json: {e}"))?;
    let light = &mut dim["monster_spawn_light_level"];
    if let Some(range) = light.as_object_mut() {
        let min = range.remove("min_inclusive");
        let max = range.remove("max_inclusive");
        if let (Some(min), Some(max)) = (min, max) {
            range.insert(
                "value".to_string(),
                serde_json::json!({ "min_inclusive": min, "max_inclusive": max }),
            );
        }
    }
    serde_json::to_vec_pretty(&dim).map_err(|e| format!("Failed to write overworld.json: {e}"))
}

fn tall_mcmeta(
    bundled: &[u8],
    version: crate::java_version::JavaVersion,
) -> Result<Vec<u8>, String> {
    let format = version.data_pack_format();
    if format == crate::java_version::JavaVersion::default().data_pack_format() {
        return Ok(bundled.to_vec());
    }
    let mut meta: serde_json::Value = serde_json::from_slice(bundled)
        .map_err(|e| format!("Failed to read the bundled pack.mcmeta: {e}"))?;
    if version == crate::java_version::JavaVersion::V1_20_1 {
        // Every version from 1.20.2 has to read the overlays, so each names its range both
        // ways, and the flat dimension goes first.
        let ((min, max), dir) = TALL_FLAT_OVERLAY;
        let mut entries = vec![serde_json::json!({
            "min_format": [min, 0], "max_format": [max, i32::MAX], "directory": dir
        })];
        if let Some(bundled) = meta["overlays"]["entries"].as_array() {
            entries.extend(bundled.iter().cloned());
        }
        for e in &mut entries {
            let lo = e["min_format"][0].clone();
            let hi = e["max_format"][0].clone();
            e["formats"] = serde_json::json!({ "min_inclusive": lo, "max_inclusive": hi });
        }
        meta["overlays"]["entries"] = entries.into();
    }
    let pack = &mut meta["pack"];
    pack["pack_format"] = format.into();
    pack["supported_formats"]["min_inclusive"] = format.into();
    pack["min_format"] = serde_json::json!([format, 0]);
    let mut json = serde_json::to_vec_pretty(&meta)
        .map_err(|e| format!("Failed to write pack.mcmeta: {e}"))?;
    json.push(b'\n');
    Ok(json)
}

/// The range an installed tall-world datapack declares, as `(min_y, max_y)`. A run into the
/// world has to keep it: its chunks were written for it, and a heightmap that happens to have
/// the length another range expects is read against the wrong floor.
pub fn tall_datapack_range(world_path: &Path) -> Option<(i32, i32)> {
    let json = fs::read(
        world_path
            .join("datapacks")
            .join(TALL_DATAPACK_NAME)
            .join("data/minecraft/dimension_type/overworld.json"),
    )
    .ok()?;
    let dimension: serde_json::Value = serde_json::from_slice(&json).ok()?;
    let min_y = dimension["min_y"].as_i64()?;
    let max_y = min_y.checked_add(dimension["height"].as_i64()?)? - 1;
    // Only a range Arnis could have written: on section bounds, within the pack's and
    // holding vanilla's, which the terrain base and its bedrock assume.
    let (full_min, full_max) = TALL_DATAPACK_FULL_RANGE;
    let vanilla = i64::from(crate::world_editor::DEFAULT_MIN_Y)
        ..=i64::from(crate::world_editor::DEFAULT_MAX_Y);
    let fits = min_y.rem_euclid(16) == 0
        && max_y.rem_euclid(16) == 15
        && (i64::from(full_min)..=*vanilla.start()).contains(&min_y)
        && (*vanilla.end()..=i64::from(full_max)).contains(&max_y);
    fits.then_some((min_y as i32, max_y as i32))
}

/// The whole range the tall-world datapack can declare, which a One World always takes.
pub const TALL_DATAPACK_FULL_RANGE: (i32, i32) = (-2032, 2031);

/// A bundled dimension type, its height range set to `min_y..=max_y`.
fn dimension_with_range(bundled: &[u8], min_y: i32, max_y: i32) -> Result<Vec<u8>, String> {
    let mut dimension: serde_json::Value = serde_json::from_slice(bundled)
        .map_err(|e| format!("Failed to read the bundled overworld.json: {e}"))?;
    let fields = dimension
        .as_object_mut()
        .ok_or("The bundled overworld.json is not an object")?;
    let height = max_y + 1 - min_y;
    fields.insert("min_y".to_string(), min_y.into());
    fields.insert("height".to_string(), height.into());
    fields.insert("logical_height".to_string(), height.into());
    let mut json = serde_json::to_vec_pretty(&dimension)
        .map_err(|e| format!("Failed to write overworld.json: {e}"))?;
    json.push(b'\n');
    Ok(json)
}

/// Appends `file/<pack_dir_name>` to `Data.DataPacks.Enabled` if missing, so the
/// folder pack in `<world>/datapacks/<pack_dir_name>` loads when the world opens.
/// Expected to run on a fresh level.dat template whose Enabled list starts with
/// `["vanilla"]`, so the appended entry naturally lands after vanilla and the
/// pack's overrides win.
pub fn enable_datapack_in_level_dat(world_path: &Path, pack_dir_name: &str) -> Result<(), String> {
    let level_path = world_path.join("level.dat");
    if !level_path.exists() {
        return Err(format!("level.dat not found at {level_path:?}"));
    }

    let raw = fs::read(&level_path).map_err(|e| format!("Failed to read level.dat: {e}"))?;
    let mut decoder = GzDecoder::new(raw.as_slice());
    let mut decompressed = Vec::new();
    decoder
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("Failed to decompress level.dat: {e}"))?;

    let mut root: Value = fastnbt::from_bytes(&decompressed)
        .map_err(|e| format!("Failed to parse level.dat NBT: {e}"))?;

    let entry = format!("file/{pack_dir_name}");

    {
        let data = match root {
            Value::Compound(ref mut r) => match r.get_mut("Data") {
                Some(Value::Compound(ref mut d)) => d,
                _ => return Err("level.dat missing Data compound".to_string()),
            },
            _ => return Err("level.dat root is not a compound".to_string()),
        };

        let data_packs = data
            .entry("DataPacks".to_string())
            .or_insert_with(|| Value::Compound(Default::default()));
        let Value::Compound(ref mut dp) = data_packs else {
            return Err("level.dat Data.DataPacks is not a compound".to_string());
        };

        let enabled = dp
            .entry("Enabled".to_string())
            .or_insert_with(|| Value::List(Vec::new()));
        let Value::List(ref mut list) = enabled else {
            return Err("level.dat Data.DataPacks.Enabled is not a list".to_string());
        };

        let already_enabled = list
            .iter()
            .any(|v| matches!(v, Value::String(s) if s == &entry));
        if !already_enabled {
            list.push(Value::String(entry));
        }
    }

    let serialized =
        fastnbt::to_bytes(&root).map_err(|e| format!("Failed to serialize level.dat: {e}"))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&serialized)
        .map_err(|e| format!("Failed to compress level.dat: {e}"))?;
    let compressed = encoder
        .finish()
        .map_err(|e| format!("Failed to finalize level.dat compression: {e}"))?;
    replace_file_atomically(&level_path, &compressed)
        .map_err(|e| format!("Failed to write level.dat: {e}"))?;

    Ok(())
}

/// Turns the overworld's flat generator into the vanilla "The Void" preset: one layer of air
/// over the void biome, without the start platform, lakes or structures, so everything the
/// area does not cover stays empty. No-op when the overworld is not a flat generator.
fn make_void_generator(root: &mut Value) {
    let Value::Compound(root_map) = root else {
        return;
    };
    let Some(Value::Compound(data)) = root_map.get_mut("Data") else {
        return;
    };
    let Some(Value::Compound(settings)) = data.get_mut("WorldGenSettings") else {
        return;
    };
    let Some(Value::Compound(dimensions)) = settings.get_mut("dimensions") else {
        return;
    };
    let Some(Value::Compound(overworld)) = dimensions.get_mut("minecraft:overworld") else {
        return;
    };
    let Some(Value::Compound(generator)) = overworld.get_mut("generator") else {
        return;
    };
    if !matches!(generator.get("type"), Some(Value::String(t)) if t == "minecraft:flat") {
        return;
    }
    let Some(Value::Compound(flat)) = generator.get_mut("settings") else {
        return;
    };
    let mut air = std::collections::HashMap::new();
    air.insert(
        "block".to_string(),
        Value::String("minecraft:air".to_string()),
    );
    air.insert("height".to_string(), Value::Int(1));
    flat.insert(
        "layers".to_string(),
        Value::List(vec![Value::Compound(air)]),
    );
    flat.insert(
        "biome".to_string(),
        Value::String("minecraft:the_void".to_string()),
    );
    // The void biome's one feature is the stone start platform at the origin.
    flat.insert("features".to_string(), Value::Byte(0));
    flat.insert("lakes".to_string(), Value::Byte(0));
    flat.insert("structure_overrides".to_string(), Value::List(Vec::new()));
}

/// Lifts the superflat generator plane to `base_y` by prepending an air layer.
/// Flat layers stack up from the dimension floor, so with the tall datapack's -2032 floor the
/// terrain outside the written regions would sit up to ~2000 blocks above the generated plane.
/// No-op when the plane already lands on `base_y` (a vanilla floor with an unlifted base) and
/// on worlds whose overworld is not a flat generator.
fn raise_superflat_floor(root: &mut Value, base_y: i32, min_y: i32) {
    let air_height = base_y - min_y - 2;
    if air_height <= 0 {
        return;
    }

    let Value::Compound(root_map) = root else {
        return;
    };
    let Some(Value::Compound(data)) = root_map.get_mut("Data") else {
        return;
    };
    let Some(Value::Compound(settings)) = data.get_mut("WorldGenSettings") else {
        return;
    };
    let Some(Value::Compound(dimensions)) = settings.get_mut("dimensions") else {
        return;
    };
    let Some(Value::Compound(overworld)) = dimensions.get_mut("minecraft:overworld") else {
        return;
    };
    let Some(Value::Compound(generator)) = overworld.get_mut("generator") else {
        return;
    };
    if !matches!(generator.get("type"), Some(Value::String(t)) if t == "minecraft:flat") {
        return;
    }
    let Some(Value::Compound(flat)) = generator.get_mut("settings") else {
        return;
    };
    let Some(Value::List(layers)) = flat.get_mut("layers") else {
        return;
    };

    match layers.first_mut() {
        Some(Value::Compound(bottom)) if matches!(bottom.get("block"), Some(Value::String(b)) if b == "minecraft:air") =>
        {
            bottom.insert("height".to_string(), Value::Int(air_height));
        }
        _ => {
            let mut air = std::collections::HashMap::new();
            air.insert(
                "block".to_string(),
                Value::String("minecraft:air".to_string()),
            );
            air.insert("height".to_string(), Value::Int(air_height));
            layers.insert(0, Value::Compound(air));
        }
    }
}

/// Sets `LastPlayed` to now, which lists the world first in Minecraft.
pub fn touch_last_played(world_path: &Path) -> Result<(), String> {
    let level_path = world_path.join("level.dat");
    let raw = fs::read(&level_path).map_err(|e| format!("Failed to read level.dat: {e}"))?;
    let mut decompressed = Vec::new();
    GzDecoder::new(raw.as_slice())
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("Failed to decompress level.dat: {e}"))?;
    let mut root: Value = fastnbt::from_bytes(&decompressed)
        .map_err(|e| format!("Failed to parse level.dat NBT: {e}"))?;
    let Value::Compound(ref mut top) = root else {
        return Err("level.dat root is not a compound".to_string());
    };
    let Some(Value::Compound(data)) = top.get_mut("Data") else {
        return Err("level.dat missing Data compound".to_string());
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("Failed to read the clock: {e}"))?
        .as_millis() as i64;
    data.insert("LastPlayed".to_string(), Value::Long(now_ms));

    let serialized =
        fastnbt::to_bytes(&root).map_err(|e| format!("Failed to serialize level.dat: {e}"))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&serialized)
        .map_err(|e| format!("Failed to compress level.dat: {e}"))?;
    let compressed = encoder
        .finish()
        .map_err(|e| format!("Failed to compress level.dat: {e}"))?;
    replace_file_atomically(&level_path, &compressed)
}

/// DataVersion of 26.1, which keeps dimensions under `dimensions/` and maps under
/// `data/minecraft/maps/`. The game moves an older world there when it first opens it.
pub const DIMENSION_FOLDERS_DATA_VERSION: i32 = 4772;

/// Where a Java world keeps its overworld chunks and its maps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WorldLayout {
    /// Before 26.1, and every world Arnis creates.
    #[default]
    Legacy,
    /// 26.1 and later.
    Dimensions,
}

impl WorldLayout {
    /// The layout `level.dat` declares. An unreadable one counts as legacy.
    pub fn of(world: &Path) -> Self {
        match level_data_version(world) {
            Some(v) if v >= DIMENSION_FOLDERS_DATA_VERSION => WorldLayout::Dimensions,
            _ => WorldLayout::Legacy,
        }
    }

    /// Folder holding the overworld's `region/`, `entities/` and `poi/`.
    pub fn overworld_dir(self, world: &Path) -> PathBuf {
        match self {
            WorldLayout::Legacy => world.to_path_buf(),
            WorldLayout::Dimensions => world.join("dimensions").join("minecraft").join("overworld"),
        }
    }

    /// Folder holding the map files and the map id counter.
    pub fn maps_dir(self, world: &Path) -> PathBuf {
        match self {
            WorldLayout::Legacy => world.join("data"),
            WorldLayout::Dimensions => world.join("data").join("minecraft").join("maps"),
        }
    }
}

fn read_gzip_nbt(path: &Path) -> Result<Value, String> {
    let raw = fs::read(path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
    let mut decompressed = Vec::new();
    GzDecoder::new(raw.as_slice())
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("Failed to decompress {}: {e}", path.display()))?;
    fastnbt::from_bytes(&decompressed)
        .map_err(|e| format!("Failed to parse {}: {e}", path.display()))
}

fn write_gzip_nbt(path: &Path, value: &Value) -> Result<(), String> {
    let serialized = fastnbt::to_bytes(value)
        .map_err(|e| format!("Failed to serialize {}: {e}", path.display()))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&serialized)
        .map_err(|e| format!("Failed to compress {}: {e}", path.display()))?;
    let compressed = encoder
        .finish()
        .map_err(|e| format!("Failed to compress {}: {e}", path.display()))?;
    replace_file_atomically(path, &compressed)
        .map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

/// Centres the world border on `rect`, with its longer side as the border's
/// size, so players stay inside the generated area. Damage and warnings keep
/// the world's values.
pub fn set_world_border(
    world_path: &Path,
    rect: &crate::coordinate_system::cartesian::XZBBox,
) -> Result<(), String> {
    let (min_x, min_z) = (f64::from(rect.min_x()), f64::from(rect.min_z()));
    let (max_x, max_z) = (f64::from(rect.max_x()) + 1.0, f64::from(rect.max_z()) + 1.0);
    let (center_x, center_z) = ((min_x + max_x) / 2.0, (min_z + max_z) / 2.0);
    let size = (max_x - min_x).max(max_z - min_z);
    if WorldLayout::of(world_path) == WorldLayout::Dimensions {
        // 26.1+ keeps the border as the overworld's saved data, which the game writes
        // when it upgrades the world; the old level.dat fields are no longer read.
        let path = WorldLayout::Dimensions
            .overworld_dir(world_path)
            .join("data")
            .join("minecraft")
            .join("world_border.dat");
        // A new world has no such file until the game saves one: start it with the keys set here.
        let mut root = if path.is_file() {
            read_gzip_nbt(&path)?
        } else {
            let mut top = std::collections::HashMap::from([(
                "data".to_string(),
                Value::Compound(std::collections::HashMap::new()),
            )]);
            if let Some(v) = level_data_version(world_path) {
                top.insert("DataVersion".to_string(), Value::Int(v));
            }
            fs::create_dir_all(path.parent().unwrap_or(world_path))
                .map_err(|e| format!("Failed to create {}: {e}", path.display()))?;
            Value::Compound(top)
        };
        let Value::Compound(ref mut top) = root else {
            return Err(format!("{} root is not a compound", path.display()));
        };
        let Some(Value::Compound(border)) = top.get_mut("data") else {
            return Err(format!("{} has no data compound", path.display()));
        };
        border.insert("center_x".to_string(), Value::Double(center_x));
        border.insert("center_z".to_string(), Value::Double(center_z));
        border.insert("size".to_string(), Value::Double(size));
        border.insert("lerp_target".to_string(), Value::Double(size));
        border.insert("lerp_time".to_string(), Value::Long(0));
        return write_gzip_nbt(&path, &root);
    }
    let level_path = world_path.join("level.dat");
    let mut root = read_gzip_nbt(&level_path)?;
    let Value::Compound(ref mut top) = root else {
        return Err("level.dat root is not a compound".to_string());
    };
    let Some(Value::Compound(data)) = top.get_mut("Data") else {
        return Err("level.dat missing Data compound".to_string());
    };
    data.insert("BorderCenterX".to_string(), Value::Double(center_x));
    data.insert("BorderCenterZ".to_string(), Value::Double(center_z));
    data.insert("BorderSize".to_string(), Value::Double(size));
    data.insert("BorderSizeLerpTarget".to_string(), Value::Double(size));
    data.insert("BorderSizeLerpTime".to_string(), Value::Long(0));
    write_gzip_nbt(&level_path, &root)
}

/// Survival on Normal, for the Zombie Outbreak: the template is Creative on Peaceful, where
/// zombies despawn. The outbreak's start function sets both again for worlds Minecraft has
/// already upgraded past these keys.
pub fn start_in_survival(world: &Path) -> Result<(), String> {
    let path = world.join("level.dat");
    let mut root = read_gzip_nbt(&path)?;
    let Value::Compound(ref mut r) = root else {
        return Err("level.dat root is not a compound".to_string());
    };
    let Some(Value::Compound(data)) = r.get_mut("Data") else {
        return Err("level.dat missing Data compound".to_string());
    };
    data.insert("GameType".to_string(), Value::Int(0));
    data.insert("Difficulty".to_string(), Value::Byte(2));
    if let Some(Value::Compound(player)) = data.get_mut("Player") {
        player.insert("playerGameType".to_string(), Value::Int(0));
    }
    write_gzip_nbt(&path, &root)
}

/// Why `name` cannot name a world folder, if it cannot.
fn bad_world_name(name: &str) -> Option<&'static str> {
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    if name.is_empty() {
        Some("The name is empty.")
    } else if name.chars().count() > 80 {
        Some("The name is longer than 80 characters.")
    } else if name
        .chars()
        .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        Some(r#"The name cannot hold < > : " / \ | ? *"#)
    } else if name.ends_with(['.', ' ']) || name.starts_with(' ') {
        Some("The name cannot start with a space or end with a space or dot.")
    } else if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        Some("Windows reserves that name.")
    } else {
        None
    }
}

/// Renames the world folder `old` in `save` to `new` and sets its `LevelName` to match.
/// Refused while Minecraft or a run holds the world; returns the new folder name.
pub fn rename_world(save: &Path, old: &str, new: &str) -> Result<String, String> {
    let new = new.trim();
    if let Some(why) = bad_world_name(new) {
        return Err(why.to_string());
    }
    let from = save.join(old);
    if bad_world_name(old).is_some() || !from.join("level.dat").is_file() {
        return Err(format!("{old} is not a world in this folder."));
    }
    if new == old {
        return Ok(new.to_string());
    }
    let to = save.join(new);
    // A change of case only is the same folder on Windows and macOS.
    if to.exists() && new.to_lowercase() != old.to_lowercase() {
        return Err(format!("A world named {new} already exists."));
    }
    drop(SessionLock::acquire(&from).map_err(|_| {
        "The world is in use; close it in Minecraft or wait for the run.".to_string()
    })?);
    let mut level = read_gzip_nbt(&from.join("level.dat"))?;
    match &mut level {
        Value::Compound(root) => match root.get_mut("Data") {
            Some(Value::Compound(data)) => {
                data.insert("LevelName".to_string(), Value::String(new.to_string()));
            }
            _ => return Err("level.dat has no Data compound.".to_string()),
        },
        _ => return Err("level.dat root is not a compound.".to_string()),
    }
    fs::rename(&from, &to).map_err(|e| format!("Failed to rename the world folder: {e}"))?;
    if let Err(e) = write_gzip_nbt(&to.join("level.dat"), &level) {
        // Folder and name change together or not at all.
        let _ = fs::rename(&to, &from);
        return Err(e);
    }
    Ok(new.to_string())
}

/// Hands the One World `name` in `save` to `remove`; refused for other folders and while held.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn remove_one_world(
    save: &Path,
    name: &str,
    remove: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let world = save.join(name);
    if bad_world_name(name).is_some()
        || !world.join("level.dat").is_file()
        || !crate::one_world::Manifest::path_in(&world).is_file()
    {
        return Err(format!("{name} is not a One World in this folder."));
    }
    let lock = SessionLock::acquire(&world).map_err(|_| {
        "The world is in use; close it in Minecraft or wait for the run.".to_string()
    })?;
    // Held through the move so no run starts in it; on Windows an open file would pin the folder.
    if cfg!(windows) {
        drop(lock);
        return remove(&world);
    }
    let moved = remove(&world);
    drop(lock);
    moved
}

/// The folder for a new One World typed as `raw`: it must land on disk as typed and be free.
#[cfg_attr(not(feature = "gui"), allow(dead_code))]
pub fn new_world_name(save: &Path, raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if let Some(why) = bad_world_name(name) {
        return Err(why.to_string());
    }
    // Minecraft's own Create World screen takes 32 characters.
    const LONGEST: usize = 32;
    if name.chars().count() > LONGEST {
        return Err(format!("The name is longer than {LONGEST} characters."));
    }
    if !save.is_dir() {
        return Err("The saves folder does not exist.".to_string());
    }
    if save.join(name).exists() {
        return Err(format!("A world named {name} already exists."));
    }
    Ok(name.to_string())
}

/// `Data.LevelName` of a world's `level.dat`.
pub(crate) fn level_name(world: &Path) -> Option<String> {
    let Ok(Value::Compound(root)) = read_gzip_nbt(&world.join("level.dat")) else {
        return None;
    };
    match root.get("Data") {
        Some(Value::Compound(data)) => match data.get("LevelName") {
            Some(Value::String(name)) => Some(name.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Marks a new world's `level.dat` as last played in `version`.
pub fn stamp_java_version(
    world: &Path,
    version: crate::java_version::JavaVersion,
) -> Result<(), String> {
    let path = world.join("level.dat");
    let mut root = read_gzip_nbt(&path)?;
    let Value::Compound(ref mut map) = root else {
        return Err("level.dat root is not a compound".to_string());
    };
    crate::java_version::stamp_level_dat(map, version);
    write_gzip_nbt(&path, &root)
}

/// `Data.DataVersion` of a world's `level.dat`.
pub(crate) fn level_data_version(world: &Path) -> Option<i32> {
    let Ok(Value::Compound(root)) = read_gzip_nbt(&world.join("level.dat")) else {
        return None;
    };
    match root.get("Data") {
        Some(Value::Compound(data)) => match data.get("DataVersion") {
            Some(Value::Int(v)) => Some(*v),
            _ => None,
        },
        _ => None,
    }
}

/// The singleplayer player's file in a 26.1+ world, named by `Data.singleplayer_uuid`.
pub(crate) fn singleplayer_file(
    world: &Path,
    data: &std::collections::HashMap<String, Value>,
) -> Option<PathBuf> {
    let Some(Value::IntArray(uuid)) = data.get("singleplayer_uuid") else {
        return None;
    };
    if uuid.len() != 4 {
        return None;
    }
    let hex: String = uuid.iter().map(|w| format!("{:08x}", *w as u32)).collect();
    let name = format!(
        "{}-{}-{}-{}-{}.dat",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    );
    Some(world.join("players").join("data").join(name))
}

/// Natural spawning, in the template's 1.21.4 game rule names: 1.21.11 renames them to
/// `spawn_mobs` and `mob_griefing` when it upgrades the world. Monsters need a difficulty
/// above the template's Peaceful, and mob griefing off keeps creepers and endermen from
/// taking the city apart. All three are written whatever the choice, so a level.dat written
/// before with another one does not keep its difficulty or griefing.
fn apply_mob_spawning(
    data: &mut std::collections::HashMap<String, Value>,
    mobs: crate::args::MobSpawning,
) {
    let flag = |on: bool| Value::String(on.to_string());
    if let Value::Compound(rules) = data
        .entry("GameRules".to_string())
        .or_insert_with(|| Value::Compound(Default::default()))
    {
        rules.insert("doMobSpawning".to_string(), flag(mobs.spawns()));
        rules.insert("mobGriefing".to_string(), flag(!mobs.monsters()));
    }
    data.insert(
        "Difficulty".to_string(),
        Value::Byte(mobs.java_difficulty()),
    );
}

// Writes GameType, DayTime, the player's game mode, what spawns and what the game generates
// around the area into an existing level.dat.
pub fn apply_java_world_settings(
    world_path: &Path,
    game_mode: crate::args::GameMode,
    world_time: i64,
    world_type: crate::args::WorldType,
    mob_spawning: crate::args::MobSpawning,
) -> Result<(), String> {
    let level_path = world_path.join("level.dat");
    if !level_path.exists() {
        return Err(format!("level.dat not found at {level_path:?}"));
    }

    let raw = fs::read(&level_path).map_err(|e| format!("Failed to read level.dat: {e}"))?;
    let mut decoder = GzDecoder::new(raw.as_slice());
    let mut decompressed = Vec::new();
    decoder
        .read_to_end(&mut decompressed)
        .map_err(|e| format!("Failed to decompress level.dat: {e}"))?;

    let mut root: Value = fastnbt::from_bytes(&decompressed)
        .map_err(|e| format!("Failed to parse level.dat NBT: {e}"))?;

    {
        let data = match root {
            Value::Compound(ref mut r) => match r.get_mut("Data") {
                Some(Value::Compound(ref mut d)) => d,
                _ => return Err("level.dat missing Data compound".to_string()),
            },
            _ => return Err("level.dat root is not a compound".to_string()),
        };

        let game_type = game_mode.java_game_type();
        data.insert("GameType".to_string(), Value::Int(game_type));
        data.insert("DayTime".to_string(), Value::Long(world_time));
        if let Some(Value::Compound(ref mut player)) = data.get_mut("Player") {
            player.insert("playerGameType".to_string(), Value::Int(game_type));
        }
        apply_mob_spawning(data, mob_spawning);
    }

    // Folded into this rewrite rather than a second read/write: both need the post-generation
    // base, which is only known once the terrain has been scaled.
    match world_type {
        crate::args::WorldType::Void => make_void_generator(&mut root),
        crate::args::WorldType::Flat => raise_superflat_floor(
            &mut root,
            crate::world_editor::base_chunk_y(),
            crate::world_editor::min_y(),
        ),
    }

    let serialized =
        fastnbt::to_bytes(&root).map_err(|e| format!("Failed to serialize level.dat: {e}"))?;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&serialized)
        .map_err(|e| format!("Failed to compress level.dat: {e}"))?;
    let compressed = encoder
        .finish()
        .map_err(|e| format!("Failed to finalize level.dat compression: {e}"))?;
    replace_file_atomically(&level_path, &compressed)
        .map_err(|e| format!("Failed to write level.dat: {e}"))?;

    Ok(())
}

/// Sets the player spawn point in an existing Java Edition level.dat file.
///
/// Updates both the world spawn point (SpawnX/SpawnY/SpawnZ) and the player
/// position if a Player compound exists. Callers derive `spawn_y` from the
/// generated terrain so the player spawns above ground even in extended-height
/// worlds where terrain may reach Y≈2000.
pub fn set_spawn_in_level_dat(
    world_path: &Path,
    spawn_x: i32,
    spawn_y: i32,
    spawn_z: i32,
) -> Result<(), String> {
    let level_path = world_path.join("level.dat");
    if !level_path.exists() {
        return Err(format!("level.dat not found at {level_path:?}"));
    }

    // Read and decompress
    let level_data = fs::read(&level_path).map_err(|e| format!("Failed to read level.dat: {e}"))?;

    let mut decoder = GzDecoder::new(level_data.as_slice());
    let mut decompressed_data = Vec::new();
    decoder
        .read_to_end(&mut decompressed_data)
        .map_err(|e| format!("Failed to decompress level.dat: {e}"))?;

    let mut nbt_data: Value = fastnbt::from_bytes(&decompressed_data)
        .map_err(|e| format!("Failed to parse level.dat NBT data: {e}"))?;

    // Update spawn point
    let data = match nbt_data {
        Value::Compound(ref mut root) => match root.get_mut("Data") {
            Some(Value::Compound(ref mut data)) => data,
            _ => {
                return Err(
                    "Invalid level.dat structure: missing or non-compound \"Data\" section"
                        .to_string(),
                );
            }
        },
        _ => {
            return Err(
                "Invalid level.dat structure: root NBT value is not a compound".to_string(),
            );
        }
    };

    // 1.21.9+ keeps the spawn in a `spawn` compound.
    if let Some(Value::Compound(spawn)) = data.get_mut("spawn") {
        spawn.insert(
            "pos".to_string(),
            Value::IntArray(fastnbt::IntArray::new(vec![spawn_x, spawn_y, spawn_z])),
        );
        spawn.insert(
            "dimension".to_string(),
            Value::String("minecraft:overworld".to_string()),
        );
    } else {
        data.insert("SpawnX".to_string(), Value::Int(spawn_x));
        data.insert("SpawnY".to_string(), Value::Int(spawn_y));
        data.insert("SpawnZ".to_string(), Value::Int(spawn_z));
    }

    // 26.1+ keeps the player in a file of their own.
    let player_file = if data.contains_key("Player") {
        None
    } else {
        singleplayer_file(world_path, data)
    };
    if let Some(Value::Compound(ref mut player)) = data.get_mut("Player") {
        move_player(player, spawn_x, spawn_y, spawn_z);
    }

    // Serialize, compress, and write back
    let serialized_data = fastnbt::to_bytes(&nbt_data)
        .map_err(|e| format!("Failed to serialize updated level.dat: {e}"))?;

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&serialized_data)
        .map_err(|e| format!("Failed to compress updated level.dat: {e}"))?;
    let compressed_data = encoder
        .finish()
        .map_err(|e| format!("Failed to finalize compression for level.dat: {e}"))?;

    replace_file_atomically(&level_path, &compressed_data)
        .map_err(|e| format!("Failed to write updated level.dat: {e}"))?;

    if let Some(path) = player_file.filter(|p| p.is_file()) {
        let mut player = read_gzip_nbt(&path)?;
        if let Value::Compound(ref mut player) = player {
            move_player(player, spawn_x, spawn_y, spawn_z);
        }
        write_gzip_nbt(&path, &player)?;
    }

    Ok(())
}

/// Puts a player at the spawn, in the overworld wherever they logged out.
fn move_player(
    player: &mut std::collections::HashMap<String, Value>,
    spawn_x: i32,
    spawn_y: i32,
    spawn_z: i32,
) {
    if player.contains_key("Dimension") {
        player.insert(
            "Dimension".to_string(),
            Value::String("minecraft:overworld".to_string()),
        );
    }
    if let Some(Value::List(ref mut pos)) = player.get_mut("Pos") {
        for (slot, v) in pos.iter_mut().zip([spawn_x, spawn_y, spawn_z]) {
            if let Value::Double(ref mut p) = slot {
                *p = v as f64;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::java_version::JavaVersion;
    use crate::world_editor::WorldFormat;

    #[test]
    fn new_worlds_get_seeds_of_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let seed_of = |name: &str| {
            let world = dir.path().join(name);
            write_world_skeleton(&world, name, true).unwrap();
            let Value::Compound(root) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
                panic!("root");
            };
            let Some(Value::Compound(data)) = root.get("Data") else {
                panic!("Data");
            };
            let Some(Value::Compound(settings)) = data.get("WorldGenSettings") else {
                panic!("WorldGenSettings");
            };
            match settings.get("seed") {
                Some(Value::Long(seed)) => *seed,
                other => panic!("seed is {other:?}"),
            }
        };
        let seeds: std::collections::HashSet<i64> =
            (0..6).map(|i| seed_of(&format!("World {i}"))).collect();
        assert!(!seeds.contains(&-1743857021154781143));
        // Six worlds in a row sharing one seed by chance is about 2^-60.
        assert!(seeds.len() > 1, "{seeds:?}");
    }

    #[test]
    fn level_seeds_are_stable_and_distinct() {
        let t = 1_800_000_000;
        let seed = |secs, build, salt| level_seed(secs, "3.5.0", build, salt);
        assert_eq!(seed(t, "abc1234", 7), seed(t, "abc1234", 7));
        assert_ne!(seed(t, "abc1234", 7), seed(t, "abc1234-dirty", 7));
        assert_ne!(seed(t, "abc1234", 7), seed(t, "unknown", 7));
        assert_ne!(
            level_seed(t, "3.5.0", "abc1234", 7),
            level_seed(t, "3.5.1", "abc1234", 7)
        );
        let salts: std::collections::HashSet<i64> =
            (0..4096).map(|salt| seed(t, "abc1234", salt)).collect();
        assert_eq!(salts.len(), 4096);
        let days: std::collections::HashSet<i64> = (0..5000)
            .map(|d| seed(t + d * 86_400, "abc1234", 7))
            .collect();
        assert_eq!(days.len(), 5000);
    }

    #[test]
    fn a_new_world_name_must_be_free_and_land_as_typed() {
        let save = tempfile::tempdir().unwrap();
        fs::create_dir(save.path().join("Paris")).unwrap();
        assert_eq!(new_world_name(save.path(), "  Tokyo ").unwrap(), "Tokyo");
        assert!(new_world_name(save.path(), "Paris")
            .unwrap_err()
            .contains("already exists"));
        assert!(new_world_name(save.path(), &"x".repeat(32)).is_ok());
        let long = "x".repeat(33);
        for refused in ["", "   ", "a/b", "..", "CON", "Tokyo.", &long] {
            assert!(
                new_world_name(save.path(), refused).is_err(),
                "{refused:?} must be refused"
            );
        }
        assert!(new_world_name(&save.path().join("missing"), "Tokyo").is_err());
    }

    #[test]
    fn only_a_one_world_that_is_not_in_use_is_removed() {
        let save = tempfile::tempdir().unwrap();
        let make = |name: &str, one_world: bool| {
            let world = save.path().join(name);
            fs::create_dir_all(&world).unwrap();
            fs::write(world.join("level.dat"), b"x").unwrap();
            if one_world {
                fs::write(crate::one_world::Manifest::path_in(&world), b"{}").unwrap();
            }
            world
        };
        let paris = make("Paris", true);
        make("Plain", false);
        let mut removed = Vec::new();
        let mut remove = |name: &str| {
            remove_one_world(save.path(), name, |w| {
                removed.push(w.to_path_buf());
                Ok(())
            })
        };
        for refused in ["Plain", "Missing", "..", "../Paris", "Paris/", ""] {
            assert!(remove(refused).is_err(), "{refused:?} must be refused");
        }
        let held = SessionLock::acquire(&paris).unwrap();
        assert!(remove("Paris").unwrap_err().contains("in use"));
        drop(held);
        remove("Paris").unwrap();
        assert_eq!(removed, [paris]);
    }

    /// A rename moves the folder and the LevelName together, and refuses a clash, path
    /// characters, reserved names and a world in use.
    #[test]
    fn a_world_is_renamed_with_its_level_name() {
        let save = tempfile::tempdir().unwrap();
        let world = create_new_world_with_name(save.path(), Some("First")).unwrap();
        create_new_world_with_name(save.path(), Some("Taken")).unwrap();
        assert_eq!(
            rename_world(save.path(), "First", " Second ").unwrap(),
            "Second"
        );
        assert!(!Path::new(&world).exists());
        assert_eq!(
            super::level_name(&save.path().join("Second")).as_deref(),
            Some("Second")
        );
        for bad in [
            "Taken",
            "a/b",
            r"a\b",
            "x:y",
            "",
            "CON",
            "nul.txt",
            "dot.",
            &"x".repeat(81),
        ] {
            assert!(rename_world(save.path(), "Second", bad).is_err(), "{bad:?}");
        }
        assert!(rename_world(save.path(), "..", "Third").is_err());
        let held = SessionLock::acquire(&save.path().join("Second")).unwrap();
        assert!(rename_world(save.path(), "Second", "Third").is_err());
        drop(held);
        assert_eq!(
            rename_world(save.path(), "Second", "second").unwrap(),
            "second"
        );
        assert_eq!(
            super::level_name(&save.path().join("second")).as_deref(),
            Some("second")
        );
    }

    /// Finished worlds of the 3.4 build with the window's defaults, in MiB: 1 km² at scale 1
    /// unless the name says, the Alps around Zermatt, Bedrock as its .mcworld.
    fn measured_worlds() -> Vec<(&'static str, f64, WorldFormat, WorldSizeOptions, f64)> {
        use WorldFormat::{BedrockMcWorld, JavaAnvil};
        let o = WorldSizeOptions::default();
        let with = |f: fn(&mut WorldSizeOptions)| {
            let mut w = o;
            f(&mut w);
            w
        };
        let tall = with(|w| w.tall = true);
        let interior = with(|w| w.interior = true);
        let fill = with(|w| w.fillground = true);
        let caves = with(|w| (w.caves, w.fillground) = (true, true));
        let at = |w: WorldSizeOptions, ground_level| WorldSizeOptions { ground_level, ..w };
        let up = |w: WorldSizeOptions| WorldSizeOptions { tall: true, ..w };
        vec![
            ("farmland", 1.002, JavaAnvil, o, 15.67),
            ("sea", 0.998, JavaAnvil, o, 15.58),
            ("suburb", 1.004, JavaAnvil, o, 16.06),
            ("Munich", 1.003, JavaAnvil, o, 16.74),
            ("Munich 4 km²", 4.01, JavaAnvil, o, 66.53),
            ("Munich scale 2", 0.995, JavaAnvil, o, 16.41),
            ("Munich scale 0.5", 1.003, JavaAnvil, o, 18.75),
            ("Manhattan", 1.003, JavaAnvil, o, 18.81),
            ("forest", 1.0, JavaAnvil, o, 21.7),
            ("Alps", 0.998, JavaAnvil, tall, 16.25),
            ("Alps vanilla", 0.998, JavaAnvil, o, 15.85),
            ("Moon", 0.59, JavaAnvil, o, 9.48),
            ("Mars", 0.37, JavaAnvil, o, 5.88),
            ("Munich interior", 1.003, JavaAnvil, interior, 21.43),
            ("Manhattan interior", 1.003, JavaAnvil, interior, 35.4),
            (
                "Munich light",
                1.003,
                JavaAnvil,
                with(|w| w.bake_lighting = true),
                28.07,
            ),
            (
                "Munich Voxy",
                1.003,
                JavaAnvil,
                with(|w| w.voxy_lod = true),
                39.66,
            ),
            (
                "Munich DH",
                1.003,
                JavaAnvil,
                with(|w| w.dh_lod = true),
                36.22,
            ),
            ("Munich at 63", 1.003, JavaAnvil, at(o, 63), 16.74),
            ("Munich filled", 1.003, JavaAnvil, fill, 16.96),
            ("Munich filled at 0", 1.003, JavaAnvil, at(fill, 0), 18.32),
            ("Munich filled at 63", 1.003, JavaAnvil, at(fill, 63), 19.25),
            ("Munich caves", 1.003, JavaAnvil, caves, 19.79),
            ("Munich caves at 0", 1.003, JavaAnvil, at(caves, 0), 33.25),
            ("Munich caves at 63", 1.003, JavaAnvil, at(caves, 63), 34.88),
            ("suburb caves", 1.004, JavaAnvil, caves, 16.07),
            ("suburb caves at 63", 1.004, JavaAnvil, at(caves, 63), 32.53),
            ("forest filled", 1.0, JavaAnvil, fill, 29.16),
            ("forest caves", 1.0, JavaAnvil, caves, 42.51),
            ("Alps filled", 0.998, JavaAnvil, up(fill), 36.6),
            ("Alps caves", 0.998, JavaAnvil, up(caves), 63.87),
            ("Alps vanilla filled", 0.998, JavaAnvil, fill, 24.27),
            ("Alps vanilla caves", 0.998, JavaAnvil, caves, 41.66),
            ("Munich Bedrock", 1.003, BedrockMcWorld, o, 6.45),
            ("Manhattan Bedrock", 1.003, BedrockMcWorld, o, 9.26),
            ("forest Bedrock", 1.0, BedrockMcWorld, o, 10.64),
            (
                "Munich Bedrock caves at 63",
                1.003,
                BedrockMcWorld,
                at(caves, 63),
                17.9,
            ),
        ]
    }

    #[test]
    fn the_size_table_follows_every_measured_world() {
        // The window's range: no measured world far under its flat end or far over its
        // mountain end (Bedrock's forest came to 1.39 times it).
        for (name, km2, format, opts, measured) in measured_worlds() {
            let (flat, mountains) = typical_world_mib(km2, format, opts).unwrap();
            assert!(
                measured >= 0.75 * flat && measured <= 1.4 * mountains,
                "{name}: {measured} MiB is not about {flat:.1}-{mountains:.1}"
            );
        }
        assert_eq!(
            typical_world_mib(1.0, WorldFormat::LuantiWorld, WorldSizeOptions::default()),
            None
        );
    }

    #[test]
    fn the_disk_estimate_covers_every_measured_world_and_little_more() {
        use crate::world_editor::WorldFormat::{BedrockMcWorld, JavaAnvil, LuantiWorld};
        // Bedrock and Luanti at the peak of a 9 km² run, with the staging folder (Oct 2026).
        let o = WorldSizeOptions::default();
        let peaks = [
            ("Munich Bedrock peak", 9.0, BedrockMcWorld, o, 94.7),
            ("Manhattan Bedrock peak", 9.0, BedrockMcWorld, o, 116.0),
            ("Munich Luanti peak", 9.0, LuantiWorld, o, 84.5),
            ("Manhattan Luanti peak", 9.0, LuantiWorld, o, 112.5),
        ];
        let worlds: Vec<_> = measured_worlds().into_iter().chain(peaks).collect();
        // MiB per km² the check charges, without the few MiB every world has.
        let rate = |format, opts| {
            let bytes = estimated_world_bytes(1000.0, format, opts)
                - estimated_world_bytes(0.0, format, opts);
            bytes as f64 / 1000.0 / (1024.0 * 1024.0)
        };
        // A world takes at least what a measured one with the same switches takes on less rock
        // and a column no taller; a Bedrock or Luanti run at its peak, at least its measured
        // share of that Java world.
        let switches = |w: &WorldSizeOptions| {
            (
                w.interior,
                w.bake_lighting,
                w.voxy_lod,
                w.dh_lod,
                w.caves,
                w.fillground,
            )
        };
        let below = |w: &WorldSizeOptions, v: &WorldSizeOptions| {
            switches(v) == switches(w) && v.ground_level <= w.ground_level && (w.tall || !v.tall)
        };
        let peak_share = |format| match format {
            JavaAnvil => 1.0,
            BedrockMcWorld => BEDROCK_PEAK_SHARE,
            _ => OTHER_PEAK_SHARE,
        };
        for (name, km2, format, opts, measured) in &worlds {
            let charged = rate(*format, *opts);
            assert!(
                charged * km2 >= *measured,
                "{name}: {charged:.1} MiB per km² is under the {measured} measured"
            );
            let largest = worlds
                .iter()
                .filter(|v| below(opts, &v.3))
                .filter_map(|(_, k, f, _, m)| {
                    if f == format {
                        Some(m / k)
                    } else if *f == JavaAnvil {
                        Some(m / k * peak_share(*format))
                    } else {
                        None
                    }
                })
                .fold(0.0, f64::max);
            assert!(
                charged <= 1.3 * largest,
                "{name}: {charged:.1} MiB per km² is far over the {largest:.1} measured"
            );
        }
    }

    #[test]
    fn off_earth_blocks_follow_the_body_scale() {
        use clap::Parser;
        let cmd = [
            "arnis",
            "--output-dir",
            ".",
            "--bbox",
            "-10,-10,10,10",
            "--body",
            "moon",
        ];
        let mut args = crate::args::Args::parse_from(cmd);
        crate::args::apply_body_defaults(&mut args);
        let bbox = args.bbox.unwrap();
        let got = blocks_km2(&args, &bbox);
        let want = bbox.area_km2() * args.scale * args.scale;
        assert!((got / want - 1.0).abs() < 0.02, "{got} vs {want}");
    }

    #[test]
    fn a_world_larger_than_the_disk_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        // A volume that reports nothing to compare against lets every run go, by design.
        if !fs2::available_space(dir.path()).is_ok_and(|free| free > 0) {
            return;
        }
        let e = check_disk_space(&dir.path().join("not yet made"), u64::MAX / 2).unwrap_err();
        assert!(e.starts_with("Not enough disk space"), "{e}");
    }
    use std::collections::HashMap;

    #[test]
    fn a_spawn_move_follows_a_world_minecraft_has_upgraded() {
        let dir = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(dir.path()).unwrap());
        assert_eq!(WorldLayout::of(&world), WorldLayout::Legacy);

        // What 26.3 leaves: the spawn in a compound and the player in a file of their own.
        let mut level = read_gzip_nbt(&world.join("level.dat")).unwrap();
        let Value::Compound(ref mut root) = level else {
            panic!("level root");
        };
        let Some(Value::Compound(data)) = root.get_mut("Data") else {
            panic!("level data");
        };
        for key in ["Player", "SpawnX", "SpawnY", "SpawnZ"] {
            data.remove(key);
        }
        data.insert("DataVersion".to_string(), Value::Int(5023));
        let spawn = HashMap::from([
            (
                "pos".to_string(),
                Value::IntArray(fastnbt::IntArray::new(vec![0, 0, 0])),
            ),
            (
                "dimension".to_string(),
                Value::String("minecraft:overworld".to_string()),
            ),
        ]);
        data.insert("spawn".to_string(), Value::Compound(spawn));
        let uuid = vec![-993932354, 1062356475, -1621421405, -1681526930];
        data.insert(
            "singleplayer_uuid".to_string(),
            Value::IntArray(fastnbt::IntArray::new(uuid)),
        );
        write_gzip_nbt(&world.join("level.dat"), &level).unwrap();
        let player_path = world.join("players/data/c4c1cbbe-3f52-45fb-9f5b-12a39bc5ef6e.dat");
        fs::create_dir_all(player_path.parent().unwrap()).unwrap();
        let player = HashMap::from([
            (
                "Pos".to_string(),
                Value::List(vec![
                    Value::Double(1.0),
                    Value::Double(2.0),
                    Value::Double(3.0),
                ]),
            ),
            (
                "Dimension".to_string(),
                Value::String("minecraft:the_nether".to_string()),
            ),
        ]);
        write_gzip_nbt(&player_path, &Value::Compound(player)).unwrap();
        assert_eq!(WorldLayout::of(&world), WorldLayout::Dimensions);
        assert_eq!(
            WorldLayout::Dimensions.overworld_dir(&world),
            world.join("dimensions/minecraft/overworld")
        );

        set_spawn_in_level_dat(&world, 100, 64, -200).unwrap();

        let Value::Compound(root) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
            panic!("level root");
        };
        let Some(Value::Compound(data)) = root.get("Data") else {
            panic!("level data");
        };
        let Some(Value::Compound(spawn)) = data.get("spawn") else {
            panic!("spawn");
        };
        let Some(Value::IntArray(pos)) = spawn.get("pos") else {
            panic!("spawn pos");
        };
        assert_eq!(&pos[..], &[100, 64, -200]);
        assert!(!data.contains_key("SpawnX"));

        let Value::Compound(player) = read_gzip_nbt(&player_path).unwrap() else {
            panic!("player");
        };
        assert_eq!(
            player.get("Pos"),
            Some(&Value::List(vec![
                Value::Double(100.0),
                Value::Double(64.0),
                Value::Double(-200.0)
            ]))
        );
        assert_eq!(
            player.get("Dimension"),
            Some(&Value::String("minecraft:overworld".to_string()))
        );
    }

    fn level_name(world: &Path) -> String {
        let raw = fs::read(world.join("level.dat")).unwrap();
        let mut decompressed = Vec::new();
        GzDecoder::new(raw.as_slice())
            .read_to_end(&mut decompressed)
            .unwrap();
        let root: Value = fastnbt::from_bytes(&decompressed).unwrap();
        let Value::Compound(root) = root else {
            panic!("root not a compound");
        };
        let Some(Value::Compound(data)) = root.get("Data") else {
            panic!("missing Data");
        };
        let Some(Value::String(name)) = data.get("LevelName") else {
            panic!("missing LevelName");
        };
        name.clone()
    }

    #[test]
    fn create_new_world_with_name_uses_custom_name() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            PathBuf::from(create_new_world_with_name(tmp.path(), Some("My Cool World")).unwrap());
        assert_eq!(world.file_name().unwrap(), "My Cool World");
        assert_eq!(level_name(&world), "My Cool World");
    }

    #[test]
    fn create_new_world_with_name_dedupes_on_collision() {
        let tmp = tempfile::tempdir().unwrap();
        let first =
            PathBuf::from(create_new_world_with_name(tmp.path(), Some("Metropolis")).unwrap());
        let second =
            PathBuf::from(create_new_world_with_name(tmp.path(), Some("Metropolis")).unwrap());
        let third =
            PathBuf::from(create_new_world_with_name(tmp.path(), Some("Metropolis")).unwrap());
        assert_eq!(first.file_name().unwrap(), "Metropolis");
        assert_eq!(second.file_name().unwrap(), "Metropolis (2)");
        assert_eq!(third.file_name().unwrap(), "Metropolis (3)");
    }

    #[test]
    fn create_new_world_with_name_sanitizes_invalid_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let world =
            PathBuf::from(create_new_world_with_name(tmp.path(), Some("My:World/Name?")).unwrap());
        assert_eq!(world.file_name().unwrap(), "My_World_Name_");
    }

    #[test]
    fn create_new_world_with_name_falls_back_when_blank() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world_with_name(tmp.path(), Some("   ")).unwrap());
        assert_eq!(world.file_name().unwrap(), "Arnis World 1");
    }

    #[test]
    fn create_new_world_with_name_accepts_literal_unknown_location() {
        // Regression guard: must not be confused with sanitize_for_filename's
        // internal fallback label for a genuinely empty/invalid name.
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(
            create_new_world_with_name(tmp.path(), Some("Unknown Location")).unwrap(),
        );
        assert_eq!(world.file_name().unwrap(), "Unknown Location");
    }

    #[test]
    fn create_new_world_with_name_none_uses_default_scheme() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world_with_name(tmp.path(), None).unwrap());
        assert_eq!(world.file_name().unwrap(), "Arnis World 1");
    }

    #[test]
    fn a_bedrock_world_off_earth_is_named_after_the_body() {
        let bbox = LLBBox::new(10.0, 10.0, 12.0, 12.0).unwrap();
        let (path, level) = build_bedrock_output(&bbox, PathBuf::from("out"), CelestialBody::Moon);
        assert_eq!(path, PathBuf::from("out").join("Arnis Moon.mcworld"));
        assert_eq!(level, "Arnis World: Moon");
    }

    #[test]
    fn sanitize_for_filename_strips_trailing_dots() {
        // Windows silently drops trailing dots/spaces from directory names,
        // so a sanitized name must not end in one or the created directory
        // would end up named differently than what we return.
        assert_eq!(sanitize_for_filename("My World..."), "My World");
        assert_eq!(sanitize_for_filename("My World. "), "My World");
        assert_eq!(sanitize_for_filename("Trailing.dot."), "Trailing.dot");
    }

    #[test]
    fn a_full_length_custom_name_survives_in_any_script() {
        // A name of exactly MAX_CUSTOM_WORLD_NAME_CHARS characters must come back untouched -
        // in every script, not just Latin-1. A byte-based cap would quietly
        // cut a Japanese or Cyrillic name to a third of what was typed.
        let tmp = tempfile::tempdir().unwrap();
        for name in [
            "a".repeat(MAX_CUSTOM_WORLD_NAME_CHARS),
            "あ".repeat(MAX_CUSTOM_WORLD_NAME_CHARS),
            "Мир"
                .chars()
                .cycle()
                .take(MAX_CUSTOM_WORLD_NAME_CHARS)
                .collect(),
        ] {
            let world = PathBuf::from(create_new_world_with_name(tmp.path(), Some(&name)).unwrap());
            assert_eq!(
                world.file_name().unwrap().to_str().unwrap().chars().count(),
                MAX_CUSTOM_WORLD_NAME_CHARS,
                "{name} was truncated"
            );
            assert_eq!(world.file_name().unwrap(), name.as_str());
        }
    }

    #[test]
    fn area_names_keep_the_tighter_byte_budget() {
        // Area names are wrapped in longer strings ("Arnis {name}.mcworld"),
        // so they stay on the 64-byte budget, while a custom world name the
        // user typed is capped by characters. Same input, deliberately
        // different results - roughly 22 characters is all a 64-byte budget
        // buys in a 3-bytes-per-character script (the cut keeps the character
        // that starts inside the budget, so it can spill a couple of bytes
        // past it), and that is what custom names used to be cut down to.
        let long = "あ".repeat(MAX_CUSTOM_WORLD_NAME_CHARS);
        assert_eq!(sanitize_for_filename(&long).chars().count(), 22);
        assert_eq!(
            sanitize_custom_world_name(&long).chars().count(),
            MAX_CUSTOM_WORLD_NAME_CHARS
        );
    }

    #[test]
    fn an_over_length_custom_name_is_capped_by_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let long = "あ".repeat(MAX_CUSTOM_WORLD_NAME_CHARS + 20);
        let world = PathBuf::from(create_new_world_with_name(tmp.path(), Some(&long)).unwrap());
        assert_eq!(
            world.file_name().unwrap(),
            "あ".repeat(MAX_CUSTOM_WORLD_NAME_CHARS).as_str()
        );
    }

    #[test]
    fn only_an_untouched_template_region_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        let region = world.join("region").join("r.0.0.mca");
        assert!(region.is_file());
        remove_untouched_template_region(&world);
        assert!(!region.exists(), "the template goes");

        let mut written = region_template();
        written[8192] ^= 1;
        fs::write(&region, &written).unwrap();
        remove_untouched_template_region(&world);
        assert!(region.exists(), "a region something wrote to stays");
    }

    #[test]
    fn apply_java_world_settings_writes_gametype_and_daytime() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        apply_java_world_settings(
            &world,
            crate::args::GameMode::Survival,
            13000,
            crate::args::WorldType::Void,
            crate::args::MobSpawning::Off,
        )
        .unwrap();

        let raw = fs::read(world.join("level.dat")).unwrap();
        let mut decompressed = Vec::new();
        GzDecoder::new(raw.as_slice())
            .read_to_end(&mut decompressed)
            .unwrap();
        let root: Value = fastnbt::from_bytes(&decompressed).unwrap();
        let Value::Compound(root) = root else {
            panic!("root not a compound");
        };
        let Some(Value::Compound(data)) = root.get("Data") else {
            panic!("missing Data");
        };
        assert_eq!(data.get("GameType"), Some(&Value::Int(0)));
        assert_eq!(data.get("DayTime"), Some(&Value::Long(13000)));
        if let Some(Value::Compound(player)) = data.get("Player") {
            assert_eq!(player.get("playerGameType"), Some(&Value::Int(0)));
        }
    }

    #[test]
    fn mob_spawning_sets_the_game_rules_and_the_difficulty_monsters_need() {
        use crate::args::MobSpawning;
        let tmp = tempfile::tempdir().unwrap();
        // Each choice applied in turn to one new world.
        let written = |choices: &[MobSpawning]| {
            let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
            for &mobs in choices {
                apply_java_world_settings(
                    &world,
                    crate::args::GameMode::Survival,
                    6000,
                    crate::args::WorldType::Void,
                    mobs,
                )
                .unwrap();
            }
            let Value::Compound(mut root) = level_dat_root(&world) else {
                panic!("root not a compound");
            };
            let Some(Value::Compound(mut data)) = root.remove("Data") else {
                panic!("missing Data");
            };
            let Some(Value::Compound(rules)) = data.remove("GameRules") else {
                panic!("missing GameRules");
            };
            let rule = |name: &str| match rules.get(name) {
                Some(Value::String(v)) => v.clone(),
                other => panic!("{name}: {other:?}"),
            };
            (
                rule("doMobSpawning"),
                rule("mobGriefing"),
                data.get("Difficulty").cloned(),
            )
        };
        let peaceful = Some(Value::Byte(0));
        let off = ("false".into(), "true".into(), peaceful.clone());
        assert_eq!(
            written(&[MobSpawning::Off]),
            off,
            "the template as it always was"
        );
        assert_eq!(
            written(&[MobSpawning::Animals]),
            ("true".into(), "true".into(), peaceful)
        );
        assert_eq!(
            written(&[MobSpawning::All]),
            ("true".into(), "false".into(), Some(Value::Byte(2)))
        );
        assert_eq!(
            written(&[MobSpawning::All, MobSpawning::Off]),
            off,
            "nothing of an earlier choice is left behind"
        );
    }

    fn flat_layers(root: &Value) -> Vec<(String, i32)> {
        let mut node = root;
        for key in [
            "Data",
            "WorldGenSettings",
            "dimensions",
            "minecraft:overworld",
            "generator",
            "settings",
            "layers",
        ] {
            let Value::Compound(map) = node else {
                panic!("{key} parent not a compound");
            };
            node = map.get(key).unwrap_or_else(|| panic!("missing {key}"));
        }
        let Value::List(layers) = node else {
            panic!("layers not a list");
        };
        layers
            .iter()
            .map(|l| {
                let Value::Compound(l) = l else {
                    panic!("layer not a compound");
                };
                match (l.get("block"), l.get("height")) {
                    (Some(Value::String(b)), Some(Value::Int(h))) => (b.clone(), *h),
                    _ => panic!("malformed layer"),
                }
            })
            .collect()
    }

    #[test]
    fn superflat_floor_follows_the_extended_world_floor() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        let raw = fs::read(world.join("level.dat")).unwrap();
        let mut decompressed = Vec::new();
        GzDecoder::new(raw.as_slice())
            .read_to_end(&mut decompressed)
            .unwrap();
        let mut root: Value = fastnbt::from_bytes(&decompressed).unwrap();
        let vanilla = flat_layers(&root);

        raise_superflat_floor(&mut root, -62, crate::world_editor::DEFAULT_MIN_Y);
        assert_eq!(flat_layers(&root), vanilla);

        raise_superflat_floor(&mut root, -1876, -2032);
        let layers = flat_layers(&root);
        assert_eq!(layers[0], ("minecraft:air".to_string(), 154));
        assert_eq!(layers[1..], vanilla[..]);
        // grass lands exactly on the terrain base
        assert_eq!(-2032 + layers.iter().map(|l| l.1).sum::<i32>() - 1, -1876);

        raise_superflat_floor(&mut root, -1876, -2032);
        assert_eq!(flat_layers(&root), layers);
    }

    fn level_dat_root(world: &Path) -> Value {
        let raw = fs::read(world.join("level.dat")).unwrap();
        let mut decompressed = Vec::new();
        GzDecoder::new(raw.as_slice())
            .read_to_end(&mut decompressed)
            .unwrap();
        fastnbt::from_bytes(&decompressed).unwrap()
    }

    #[test]
    fn applying_world_settings_lifts_the_superflat_plane_to_the_terrain_base() {
        let _g = crate::world_editor::FLOOR_TEST_LOCK
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();

        let vanilla = PathBuf::from(create_new_world(tmp.path()).unwrap());
        crate::world_editor::set_world_bounds(
            crate::world_editor::DEFAULT_MIN_Y,
            crate::world_editor::DEFAULT_MAX_Y,
        );
        crate::world_editor::set_base_chunk_y(-62);
        apply_java_world_settings(
            &vanilla,
            crate::args::GameMode::Creative,
            6000,
            crate::args::WorldType::Flat,
            crate::args::MobSpawning::Off,
        )
        .unwrap();
        let vanilla_layers = flat_layers(&level_dat_root(&vanilla));

        let tall = PathBuf::from(create_new_world(tmp.path()).unwrap());
        crate::world_editor::set_world_bounds(-2032, 2031);
        crate::world_editor::set_base_chunk_y(-1876);
        apply_java_world_settings(
            &tall,
            crate::args::GameMode::Creative,
            6000,
            crate::args::WorldType::Flat,
            crate::args::MobSpawning::Off,
        )
        .unwrap();
        let tall_layers = flat_layers(&level_dat_root(&tall));

        crate::world_editor::set_world_bounds(
            crate::world_editor::DEFAULT_MIN_Y,
            crate::world_editor::DEFAULT_MAX_Y,
        );
        crate::world_editor::set_base_chunk_y(-62);

        assert_eq!(vanilla_layers[0].0, "minecraft:dirt");
        assert_eq!(tall_layers[0], ("minecraft:air".to_string(), 154));
        assert_eq!(tall_layers[1..], vanilla_layers[..]);
    }

    #[test]
    fn a_void_world_gets_the_void_preset_whatever_the_floor() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        apply_java_world_settings(
            &world,
            crate::args::GameMode::Creative,
            6000,
            crate::args::WorldType::Void,
            crate::args::MobSpawning::Off,
        )
        .unwrap();
        let root = level_dat_root(&world);
        assert_eq!(
            flat_layers(&root),
            vec![("minecraft:air".to_string(), 1)],
            "nothing but air past the area"
        );

        let mut node = &root;
        for key in [
            "Data",
            "WorldGenSettings",
            "dimensions",
            "minecraft:overworld",
            "generator",
            "settings",
        ] {
            let Value::Compound(map) = node else {
                panic!("{key} parent not a compound");
            };
            node = map.get(key).unwrap();
        }
        let Value::Compound(settings) = node else {
            panic!("settings not a compound");
        };
        assert_eq!(
            settings.get("biome"),
            Some(&Value::String("minecraft:the_void".to_string()))
        );
        assert_eq!(settings.get("features"), Some(&Value::Byte(0)));
        assert_eq!(
            settings.get("structure_overrides"),
            Some(&Value::List(vec![]))
        );
    }

    /// Highest format that still allows the deprecated `formats` key.
    const LAST_PRE_MINOR_DATA_FORMAT: u64 = 81;

    fn install_pack_for_test(tmp: &std::path::Path) -> PathBuf {
        let world = PathBuf::from(create_new_world(tmp).unwrap());
        let (min_y, max_y) = TALL_DATAPACK_FULL_RANGE;
        install_tall_datapack(&world, min_y, max_y, JavaVersion::default()).unwrap();
        world.join("datapacks").join(TALL_DATAPACK_NAME)
    }

    #[test]
    fn a_1_21_1_world_gets_a_tall_pack_it_takes_as_its_own_format() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        install_tall_datapack(&world, -128, 399, JavaVersion::V1_21_1).unwrap();
        let meta = read_json(
            &world
                .join("datapacks")
                .join(TALL_DATAPACK_NAME)
                .join("pack.mcmeta"),
        );
        assert_eq!(meta["pack"]["pack_format"], 48);
        assert_eq!(meta["pack"]["supported_formats"]["min_inclusive"], 48);
        assert_eq!(meta["pack"]["min_format"], serde_json::json!([48, 0]));
        let bundled: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../assets/minecraft/datapack_tall/pack.mcmeta"
        ))
        .unwrap();
        assert_eq!(meta["overlays"], bundled["overlays"]);
        assert_eq!(meta["pack"]["max_format"], bundled["pack"]["max_format"]);
    }

    #[test]
    fn a_1_20_1_tall_pack_has_its_own_dimension_and_later_versions_theirs() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        install_tall_datapack(&world, -128, 399, JavaVersion::V1_20_1).unwrap();
        let pack = world.join("datapacks").join(TALL_DATAPACK_NAME);
        let meta = read_json(&pack.join("pack.mcmeta"));
        assert_eq!(meta["pack"]["pack_format"], 15);
        let entries = meta["overlays"]["entries"].as_array().unwrap();
        assert_eq!(entries[0]["directory"], "overlay_flat");
        assert_eq!(entries.len(), 3);
        // Read from 1.20.2 on, and by 1.21.9 and later as well.
        for e in entries {
            assert_eq!(e["formats"]["min_inclusive"], e["min_format"][0], "{e}");
            assert_eq!(e["formats"]["max_inclusive"], e["max_format"][0], "{e}");
        }
        let dim = |dir: &str| {
            read_json(
                &pack
                    .join(dir)
                    .join("data/minecraft/dimension_type/overworld.json"),
            )
        };
        let base = dim("");
        assert_eq!(base["min_y"], -128);
        assert_eq!(
            base["monster_spawn_light_level"]["value"],
            serde_json::json!({ "min_inclusive": 0, "max_inclusive": 7 })
        );
        let flat = dim("overlay_flat");
        assert_eq!(flat["min_y"], -128);
        assert_eq!(flat["monster_spawn_light_level"]["max_inclusive"], 7);
        // The range the world was written for reads back from the 1.20.1 base too.
        assert_eq!(tall_datapack_range(&world), Some((-128, 399)));
    }

    #[test]
    fn a_stamped_level_dat_names_1_21_1() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        assert_eq!(level_data_version(&world), Some(4189));
        stamp_java_version(&world, JavaVersion::V1_21_1).unwrap();
        assert_eq!(level_data_version(&world), Some(3955));
        let Value::Compound(root) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
            panic!("no root");
        };
        let Some(Value::Compound(data)) = root.get("Data") else {
            panic!("no Data");
        };
        let Some(Value::Compound(version)) = data.get("Version") else {
            panic!("no Version");
        };
        assert_eq!(version.get("Name"), Some(&Value::String("1.21.1".into())));
    }

    #[test]
    fn every_copy_of_the_dimension_declares_the_range_it_is_given() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        install_tall_datapack(&world, -128, 399, JavaVersion::default()).unwrap();
        let root = world.join("datapacks").join(TALL_DATAPACK_NAME);
        for overlay in ["", "overlay_attributes", "overlay_2601"] {
            let dim = read_json(
                &root
                    .join(overlay)
                    .join("data/minecraft/dimension_type/overworld.json"),
            );
            assert_eq!(dim["min_y"], -128, "{overlay}");
            assert_eq!(dim["height"], 528, "{overlay}");
            assert_eq!(dim["logical_height"], 528, "{overlay}");
            // Everything else is the bundled file's.
            assert_eq!(dim["has_skylight"], true, "{overlay}");
        }
        let bundled: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../assets/minecraft/datapack_tall/overlay_2601/data/minecraft/dimension_type/overworld.json"
        ))
        .unwrap();
        let mut written =
            read_json(&root.join("overlay_2601/data/minecraft/dimension_type/overworld.json"));
        for key in ["min_y", "height", "logical_height"] {
            written[key] = bundled[key].clone();
        }
        assert_eq!(written, bundled);
    }

    #[test]
    fn the_declared_range_reads_back_from_the_installed_pack() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        assert_eq!(tall_datapack_range(&world), None);
        install_tall_datapack(&world, -128, 399, JavaVersion::default()).unwrap();
        assert_eq!(tall_datapack_range(&world), Some((-128, 399)));
        let (min_y, max_y) = TALL_DATAPACK_FULL_RANGE;
        install_tall_datapack(&world, min_y, max_y, JavaVersion::default()).unwrap();
        assert_eq!(tall_datapack_range(&world), Some(TALL_DATAPACK_FULL_RANGE));
        // A pack edited by hand past what the world can hold is not taken as its range.
        for (min_y, max_y) in [(0, 255), (-4096, 2031), (-128, 4095)] {
            install_tall_datapack(&world, min_y, max_y, JavaVersion::default()).unwrap();
            assert_eq!(tall_datapack_range(&world), None, "{min_y}..{max_y}");
        }
        let dim = world
            .join("datapacks")
            .join(TALL_DATAPACK_NAME)
            .join("data/minecraft/dimension_type/overworld.json");
        fs::write(&dim, r#"{"min_y": 9223372036854775807, "height": 16}"#).unwrap();
        assert_eq!(tall_datapack_range(&world), None);
    }

    fn read_json(path: &Path) -> serde_json::Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    /// Picks the overlay covering `format`, or the base `data/` tree if none does.
    fn resolve_overworld(dp_root: &Path, format: u64) -> serde_json::Value {
        let mcmeta = read_json(&dp_root.join("pack.mcmeta"));
        let dir = mcmeta["overlays"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| {
                let min = e["min_format"][0].as_u64().unwrap();
                let max = e["max_format"][0].as_u64().unwrap();
                (min..=max).contains(&format)
            })
            .map(|e| e["directory"].as_str().unwrap().to_string())
            .unwrap_or_default();

        let mut path = dp_root.to_path_buf();
        if !dir.is_empty() {
            path.push(dir);
        }
        read_json(&path.join("data/minecraft/dimension_type/overworld.json"))
    }

    #[test]
    fn an_installed_tall_datapack_is_detected() {
        let tmp = tempfile::tempdir().unwrap();
        let fresh = PathBuf::from(create_new_world(tmp.path()).unwrap());
        assert!(!has_tall_datapack(&fresh));
        let tall = install_pack_for_test(tmp.path());
        assert!(has_tall_datapack(tall.parent().unwrap().parent().unwrap()));
    }

    #[test]
    fn tall_datapack_overlays_omit_deprecated_formats_key() {
        let tmp = tempfile::tempdir().unwrap();
        let dp_root = install_pack_for_test(tmp.path());
        let mcmeta = read_json(&dp_root.join("pack.mcmeta"));

        let entries = mcmeta["overlays"]["entries"].as_array().unwrap();
        assert!(!entries.is_empty());

        let lowest = entries
            .iter()
            .map(|e| e["min_format"][0].as_u64().unwrap())
            .min()
            .unwrap();
        assert!(
            lowest > LAST_PRE_MINOR_DATA_FORMAT,
            "an overlay reaching <= {LAST_PRE_MINOR_DATA_FORMAT} would make `formats` mandatory again"
        );

        for entry in entries {
            let dir = entry["directory"].as_str().unwrap();
            assert!(
                entry.get("formats").is_none(),
                "overlay {dir} carries the deprecated `formats` key, 1.21.9+ drops all overlays"
            );
            assert!(
                entry.get("min_format").is_some(),
                "overlay {dir} lacks min_format"
            );
            assert!(
                entry.get("max_format").is_some(),
                "overlay {dir} lacks max_format"
            );
            assert!(
                dp_root.join(dir).is_dir(),
                "overlay dir {dir} was not installed"
            );
        }

        // Root declares support down to 61, so it has to keep the old keys.
        assert_eq!(mcmeta["pack"]["min_format"][0].as_u64().unwrap(), 61);
        assert!(mcmeta["pack"]["pack_format"].is_number());
        assert!(mcmeta["pack"]["supported_formats"].is_object());
    }

    #[test]
    fn tall_datapack_resolves_correct_schema_per_pack_format() {
        let tmp = tempfile::tempdir().unwrap();
        let dp_root = install_pack_for_test(tmp.path());

        // (data pack format, Minecraft version)
        for (format, label) in [(61, "1.21.4"), (88, "1.21.10")] {
            let dim = resolve_overworld(&dp_root, format);
            assert!(
                dim["natural"].is_boolean(),
                "{label}: legacy schema needs `natural`"
            );
            assert!(
                dim["bed_works"].is_boolean(),
                "{label}: legacy schema needs `bed_works`"
            );
        }

        // Without `timelines` the day/night cycle freezes on 1.21.11.
        let dim = resolve_overworld(&dp_root, 94);
        assert_eq!(dim["timelines"], "#minecraft:in_overworld");
        assert!(dim["attributes"].is_object());

        // 26.1 drives `/time` through `default_clock` and requires `has_ender_dragon_fight`.
        for (format, label) in [(101, "26.1"), (107, "26.2"), (121, "26.3")] {
            let dim = resolve_overworld(&dp_root, format);
            assert_eq!(dim["default_clock"], "minecraft:overworld", "{label}");
            assert_eq!(dim["timelines"], "#minecraft:in_overworld", "{label}");
            assert!(
                dim["has_ender_dragon_fight"].is_boolean(),
                "{label}: required field missing, dimension_type won't parse"
            );
        }

        // Every era still needs the extended build height.
        for format in [61, 88, 94, 101, 107, 121, 999] {
            let dim = resolve_overworld(&dp_root, format);
            assert_eq!(dim["min_y"], -2032, "format {format}");
            assert_eq!(dim["height"], 4064, "format {format}");
            assert_eq!(dim["logical_height"], 4064, "format {format}");
        }
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn a_world_without_a_lock_file_is_free() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!world_is_locked(dir.path()));
    }

    #[test]
    fn a_session_lock_excludes_a_second_one_and_goes_away_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let lock = SessionLock::acquire(dir.path()).unwrap();
        assert!(dir.path().join("session.lock").is_file());
        assert!(!world_is_locked(dir.path()));
        assert!(SessionLock::acquire(dir.path()).is_err());
        drop(lock);
        assert!(!dir.path().join("session.lock").exists());
        assert!(!world_is_locked(dir.path()));
    }

    #[cfg(windows)]
    #[test]
    fn a_lock_held_through_another_handle_is_seen() {
        use fs2::FileExt;
        let dir = tempfile::tempdir().unwrap();
        let file = fs::File::create(dir.path().join("session.lock")).unwrap();
        file.try_lock_exclusive().unwrap();
        assert!(world_is_locked(dir.path()));
        file.unlock().unwrap();
        assert!(!world_is_locked(dir.path()));
    }

    /// Another process holds the lock, the way Minecraft does. The test binary
    /// runs itself as that process.
    #[test]
    fn a_lock_held_by_another_process_is_seen_and_kept() {
        const HOLD: &str = "ARNIS_TEST_HOLD_SESSION_LOCK";
        const TEST: &str =
            "world_utils::lock_tests::a_lock_held_by_another_process_is_seen_and_kept";
        if let Ok(dir) = std::env::var(HOLD) {
            let dir = PathBuf::from(dir);
            let _lock = SessionLock::acquire(&dir).unwrap();
            fs::write(dir.join("ready"), b"").unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !dir.join("done").exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([TEST, "--exact", "--test-threads=1"])
            .env(HOLD, dir.path())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !dir.path().join("ready").exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the holder never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let seen = world_is_locked(dir.path());
        let taken = SessionLock::acquire(dir.path()).is_ok();
        // Windows also blocks reads of a locked range; the in-process test covers it there.
        #[cfg(unix)]
        let content = fs::read(dir.path().join("session.lock")).unwrap_or_default();
        fs::write(dir.path().join("done"), b"").unwrap();
        assert!(child.wait().unwrap().success());

        assert!(seen, "a lock held by another process must be reported");
        assert!(!taken, "a lock held by another process must not be taken");
        #[cfg(unix)]
        assert_eq!(
            content,
            "\u{2603}".as_bytes(),
            "the holder's file must stay as it was"
        );
        assert!(!world_is_locked(dir.path()));
    }

    #[test]
    fn world_folder_names_are_sanitized() {
        assert_eq!(world_folder_name("  My City  ").as_deref(), Some("My City"));
        assert_eq!(world_folder_name("a/b:c").as_deref(), Some("a_b_c"));
        assert_eq!(world_folder_name(".."), None);
        assert_eq!(world_folder_name("   "), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_held_lock_file_is_left_as_it_was() {
        use fs2::FileExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.lock");
        fs::write(&path, "held").unwrap();
        let holder = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        holder.try_lock_exclusive().unwrap();
        assert!(SessionLock::acquire(dir.path()).is_err());
        holder.unlock().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "held");
    }

    #[test]
    fn a_stale_lock_file_nobody_holds_is_free() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("session.lock"), "\u{2603}").unwrap();
        assert!(!world_is_locked(dir.path()));
        let lock = SessionLock::acquire(dir.path()).unwrap();
        drop(lock);
    }

    #[test]
    fn last_played_is_moved_to_now() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(create_new_world(tmp.path()).unwrap());
        let read = || {
            let raw = fs::read(world.join("level.dat")).unwrap();
            let mut plain = Vec::new();
            GzDecoder::new(raw.as_slice())
                .read_to_end(&mut plain)
                .unwrap();
            let Value::Compound(root) = fastnbt::from_bytes::<Value>(&plain).unwrap() else {
                panic!("root not a compound");
            };
            let Some(Value::Compound(data)) = root.get("Data") else {
                panic!("no Data");
            };
            match data.get("LastPlayed") {
                Some(Value::Long(t)) => *t,
                other => panic!("LastPlayed is {other:?}"),
            }
        };
        let before = read();
        std::thread::sleep(std::time::Duration::from_millis(5));
        touch_last_played(&world).unwrap();
        assert!(read() > before);
    }

    #[test]
    fn the_skeleton_is_a_complete_world() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("Named World");
        write_world_skeleton(&world, "Named World", true).unwrap();
        assert!(world.join("level.dat").is_file());
        assert!(world.join("icon.png").is_file());
        assert!(world.join("region").join("r.0.0.mca").is_file());

        let bare = dir.path().join("One");
        write_world_skeleton(&bare, "One", false).unwrap();
        assert!(bare.join("level.dat").is_file());
        assert!(bare.join("region").is_dir());
        assert!(!bare.join("region").join("r.0.0.mca").exists());
    }

    #[test]
    fn world_border_is_written_where_the_layout_keeps_it() {
        use crate::coordinate_system::cartesian::XZBBox;
        let dir = tempfile::tempdir().unwrap();
        let area = XZBBox::rect_from_min_max(-50, 10, 49, 49).unwrap();
        let world = PathBuf::from(create_new_world(dir.path()).unwrap());
        set_world_border(&world, &area).unwrap();
        let Value::Compound(root) = read_gzip_nbt(&world.join("level.dat")).unwrap() else {
            panic!("root");
        };
        let Some(Value::Compound(data)) = root.get("Data") else {
            panic!("Data");
        };
        assert_eq!(data["BorderCenterX"], Value::Double(0.0));
        assert_eq!(data["BorderCenterZ"], Value::Double(30.0));
        assert_eq!(data["BorderSize"], Value::Double(100.0));

        // 26.1: the overworld's saved data, not level.dat.
        let mut level = read_gzip_nbt(&world.join("level.dat")).unwrap();
        let Value::Compound(ref mut top) = level else {
            panic!("root");
        };
        let Some(Value::Compound(data)) = top.get_mut("Data") else {
            panic!("Data");
        };
        data.insert(
            "DataVersion".to_string(),
            Value::Int(DIMENSION_FOLDERS_DATA_VERSION),
        );
        write_gzip_nbt(&world.join("level.dat"), &level).unwrap();
        let path = world.join("dimensions/minecraft/overworld/data/minecraft/world_border.dat");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old = Value::Compound(std::collections::HashMap::from([(
            "data".to_string(),
            Value::Compound(std::collections::HashMap::from([(
                "damage_per_block".to_string(),
                Value::Double(0.2),
            )])),
        )]));
        write_gzip_nbt(&path, &old).unwrap();
        set_world_border(&world, &area).unwrap();
        let Value::Compound(root) = read_gzip_nbt(&path).unwrap() else {
            panic!("root");
        };
        let Some(Value::Compound(border)) = root.get("data") else {
            panic!("data");
        };
        assert_eq!(border["center_z"], Value::Double(30.0));
        assert_eq!(border["size"], Value::Double(100.0));
        assert_eq!(border["damage_per_block"], Value::Double(0.2));

        // A fresh 26.1 world has no such file yet: it is created.
        fs::remove_file(&path).unwrap();
        set_world_border(&world, &area).unwrap();
        let Value::Compound(root) = read_gzip_nbt(&path).unwrap() else {
            panic!("root");
        };
        let Some(Value::Compound(border)) = root.get("data") else {
            panic!("data");
        };
        assert_eq!(border["center_x"], Value::Double(0.0));
        assert_eq!(border["lerp_time"], Value::Long(0));
        assert!(root.contains_key("DataVersion"));
    }
}
