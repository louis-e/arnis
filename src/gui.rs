use crate::args::Args;
use crate::coordinate_system::cartesian::{XZBBox, XZPoint};
use crate::coordinate_system::geographic::{LLBBox, LLPoint, LLShapes};
use crate::coordinate_system::transformation::CoordTransformer;
use crate::data_processing::{self, GenerationOptions};
use crate::element_processing::christmas::season::ChristmasMode;
use crate::ground::{self, Ground};
use crate::map_preview;
use crate::map_transformation;
use crate::map_transformation::turned_area::TurnedArea;
use crate::osm_parser;
use crate::overture;
use crate::progress::{self, emit_gui_progress_update};
use crate::retrieve_data;
use crate::telemetry::{self, send_log, LogLevel};
use crate::version_check;
use crate::world_editor::WorldFormat;
use colored::Colorize;
use fastnbt::Value;
use flate2::read::GzDecoder;
use log::LevelFilter;
use rfd::FileDialog;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{env, fs, io::Write};
use tauri_plugin_log::{Builder as LogBuilder, Target, TargetKind};

use crate::world_utils::SessionLock;

/// Removes a freshly created Java world directory. Called whenever generation
/// bails out before producing anything useful, so the user isn't left with a
/// growing pile of empty "Arnis World N" folders.
fn remove_new_java_world(path: &Path) {
    if path.exists() {
        if let Err(e) = fs::remove_dir_all(path) {
            eprintln!("Failed to remove newly created world after failure: {e}");
        }
    }
}

/// RAII guard that removes a newly created Java world on drop unless disarmed.
/// Must be declared *before* any `SessionLock` so the lock's file handle is
/// released first (Windows blocks folder removal otherwise).
struct NewWorldCleanup {
    path: PathBuf,
    armed: bool,
}

impl NewWorldCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for NewWorldCleanup {
    fn drop(&mut self) {
        if self.armed {
            remove_new_java_world(&self.path);
        }
    }
}

/// Whether a One World job that failed takes its world with it: only one it
/// created, that held no area before and finished no piece.
fn remove_failed_new_world(
    created_by_this_job: bool,
    areas_before: usize,
    pieces_done: usize,
) -> bool {
    created_by_this_job && areas_before == 0 && pieces_done == 0
}

/// Whether a pieces job that finished keeps its world: a `--prewarm` one only filled the
/// caches (the coordinator warms each piece and drops its job folder), so a world made
/// for it goes with the cleanup guard.
fn pieces_job_keeps_world(prewarm: bool) -> bool {
    !prewarm
}

/// Whether a run made `selected_world` for itself, so it sets that world's spawn and removes it
/// when the run fails. A prewarm writes no world: whatever the window sends, the selected one
/// (or none) is left as it is.
fn owns_selected_world(is_new_world: bool, one_world: bool, flags: &[String]) -> bool {
    is_new_world && !one_world && !flags.iter().any(|f| f == "--prewarm")
}

/// Whether a run names and places its output. A prewarm writes none, so it asks Nominatim for
/// no Bedrock place name and creates no Luanti worlds folder.
fn names_output(prewarm: bool) -> bool {
    !prewarm
}

/// Whether the window's format string is Java, whose new world the frontend made itself.
fn java_format(world_format: &str) -> bool {
    world_format != "bedrock" && world_format != "hytale" && !world_format.starts_with("luanti")
}

/// Runs `f` in the run's own pool (`--threads`), else where it is.
fn in_pool<R: Send>(pool: Option<&rayon::ThreadPool>, f: impl FnOnce() -> R + Send) -> R {
    match pool {
        Some(p) => p.install(f),
        None => f(),
    }
}

/// Runs `f` on a thread of its own when called on a pool worker, which meanwhile helps with the
/// pool's jobs: what `f` waits for may be one of them, in a pool of one thread too.
fn off_worker<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if rayon::current_thread_index().is_none() {
        return f();
    }
    std::thread::scope(|s| {
        let h = s.spawn(f);
        while !h.is_finished() {
            if rayon::yield_now() != Some(rayon::Yield::Executed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))
    })
}

/// The folder a run works in: the selected world, or the One World named in its saves folder.
/// A prewarm writes no world, so its path never comes from `selected_world` (the window sends
/// none): it works in `scratch`, a folder under the OS temp directory that the run removes.
fn run_world_path(
    selected_world: &str,
    one_world_name: Option<&str>,
    scratch: Option<&Path>,
) -> PathBuf {
    match (scratch, one_world_name) {
        (Some(dir), Some(name)) => dir.join(one_world_dir("", name)),
        (Some(dir), None) => dir.to_path_buf(),
        (None, Some(name)) => one_world_dir(selected_world, name),
        (None, None) => PathBuf::from(selected_world),
    }
}

/// A One World prewarm warms what the build will read: the frame, areas and elevation source
/// of the world it extends, from a copy of that world's manifest in the scratch folder.
fn seed_prewarm_world(world: &Path, scratch_world: &Path) -> Result<(), String> {
    if !world.join(crate::one_world::MANIFEST_FILE).is_file() {
        return Ok(());
    }
    fs::create_dir_all(scratch_world)
        .map_err(|e| format!("Failed to create {}: {e}", scratch_world.display()))?;
    // `prepare` opens a manifest only beside a level.dat.
    for name in [crate::one_world::MANIFEST_FILE, "level.dat"] {
        let from = world.join(name);
        if from.is_file() {
            fs::copy(&from, scratch_world.join(name))
                .map_err(|e| format!("Failed to copy {}: {e}", from.display()))?;
        }
    }
    Ok(())
}

/// A name in the shared temp folder that no other user can guess and create first.
fn unguessable_temp(prefix: &str, suffix: &str) -> PathBuf {
    env::temp_dir().join(format!("{prefix}{:016x}{suffix}", rand::random::<u64>()))
}

/// A prewarm's scratch folder, removed with the guard. Made new, never taken over.
fn prewarm_scratch() -> Result<NewWorldCleanup, String> {
    let dir = unguessable_temp("arnis-prewarm-", "");
    fs::create_dir(&dir).map_err(|e| format!("Failed to create {}: {e}", dir.display()))?;
    Ok(NewWorldCleanup::new(dir))
}

pub fn run_gui() -> Result<(), String> {
    // Before any thread reads the environment; the runs the app starts inherit it.
    unsafe {
        env::set_var(crate::retrieve_data::APP_RUN_ENV, "1");
    }

    // Configure thread pool with 90% CPU cap to keep system responsive
    crate::floodfill_cache::configure_rayon_thread_pool(0.9);

    // Old cached elevation tiles are swept once the window has sent its Offline Mode.
    remove_old_plan_masks(&env::temp_dir(), std::time::Duration::from_secs(24 * 3600));

    // Launch the UI
    println!("Launching UI...");

    // Install panic hook for crash reporting
    telemetry::install_panic_hook();

    // Workaround WebKit2GTK issue with NVIDIA drivers and graphics issues
    // Source: https://github.com/tauri-apps/tauri/issues/10702
    #[cfg(target_os = "linux")]
    unsafe {
        // Disable problematic GPU features that cause map loading issues
        env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");

        // Force software rendering for better compatibility.
        // Only set if not already configured by the user, allowing manual override
        // for systems where software rendering causes EGL_BAD_PARAMETER (see #1247),
        // and left out where the launcher found that only the GPU driver starts.
        let gpu = crate::linux_gui::current() == Some(crate::linux_gui::Renderer::Gpu);
        if !gpu && env::var("LIBGL_ALWAYS_SOFTWARE").is_err() {
            env::set_var("LIBGL_ALWAYS_SOFTWARE", "1");
        }
        if !gpu && env::var("GALLIUM_DRIVER").is_err() {
            env::set_var("GALLIUM_DRIVER", "softpipe");
        }

        // Note: Removed sandbox disabling for security reasons
        // Note: Removed Qt WebEngine flags as they don't apply to Tauri
    }

    tauri::Builder::default()
        .plugin(
            LogBuilder::default()
                .level(LevelFilter::Info)
                .targets([
                    Target::new(TargetKind::LogDir {
                        file_name: Some("arnis".into()),
                    }),
                    Target::new(TargetKind::Stdout),
                ])
                .build(),
        )
        .plugin(tauri_plugin_shell::init())
        .invoke_handler(tauri::generate_handler![
            gui_create_world,
            gui_get_default_save_path,
            gui_get_default_bedrock_save_path,
            gui_get_default_luanti_save_path,
            gui_get_default_hytale_save_path,
            gui_set_save_path,
            gui_pick_save_directory,
            gui_start_generation,
            gui_pause_generation,
            gui_default_archive_folder,
            gui_data_plan,
            gui_prepare_plan,
            gui_bake_archive,
            gui_cancel_bake,
            gui_stop_generation,
            gui_cells_control,
            gui_cells_remove,
            gui_one_world_upkeep,
            gui_get_version,
            gui_get_update_info,
            gui_get_platform,
            gui_clear_tile_caches,
            gui_get_cache_size,
            gui_get_mapillary_attributions,
            gui_get_world_map_data,
            gui_show_in_folder,
            gui_get_3d_model_attributions,
            gui_turn_preview,
            gui_precompute_facades,
            gui_cancel_precompute,
            gui_one_world_info,
            gui_world_size_estimate,
            gui_list_one_worlds,
            gui_world_thumbnail,
            gui_set_place_name,
            gui_rename_world,
            gui_new_one_world_name,
            gui_trash_one_world,
            gui_one_world_overlap,
            gui_get_one_world_overlays,
            gui_plan_job,
            gui_write_plan_mask,
            gui_log,
            gui_set_telemetry_consent,
            gui_set_discord_status,
            gui_set_offline_mode,
            gui_discord_available,
            gui_live_info,
            gui_live_start,
            gui_live_stop,
            gui_live_status,
            gui_live_eula_accepted,
            gui_live_teleport,
            gui_live_player
        ])
        .setup(|app| {
            let app_handle = app.handle();
            let main_window = tauri::Manager::get_webview_window(app_handle, "main")
                .ok_or_else(|| std::io::Error::other("Failed to get main window"))?;
            #[cfg(target_os = "linux")]
            crate::linux_gui::watch_web_process(&main_window);
            progress::set_main_window(main_window);
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|e| format!("Error while starting the application UI (Tauri): {e}"))?
        .run(|_, event| {
            if let tauri::RunEvent::Exit = event {
                // A bake's arnis-tiles would run on without the window: stop it, and let the
                // bake tidy up what it cut off.
                BAKE_CANCEL.store(true, std::sync::atomic::Ordering::Release);
                let asked = std::time::Instant::now();
                while BUSY.load(std::sync::atomic::Ordering::Acquire) == BUSY_BAKE
                    && asked.elapsed() < std::time::Duration::from_secs(10)
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                // The server holds the world; let it save before the process goes.
                let session = LIVE_SESSION
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(session) = session {
                    session.stop_and_wait();
                }
            }
        });
    Ok(())
}

static LIVE_SESSION: std::sync::Mutex<Option<crate::live::Session>> = std::sync::Mutex::new(None);

/// Whether a live session is running on the world at `world_dir`.
fn live_plays(world_dir: &Path) -> bool {
    LIVE_SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|s| !s.is_finished() && s.world_dir() == world_dir)
}

#[derive(serde::Serialize)]
struct LiveInfo {
    versions: Vec<String>,
    default_version: Option<String>,
    last_played: Option<String>,
    /// The version that last saved the world; older servers cannot load it.
    world_version: Option<String>,
    eula_accepted: bool,
    eula_url: &'static str,
    status: Option<crate::live::Status>,
    error: Option<String>,
}

/// What the live settings offer: versions to pick from, the EULA, and the session if one runs.
#[tauri::command(async)]
fn gui_live_info(save_path: String, world_name: String) -> LiveInfo {
    use crate::live::{mojang, server};
    let dir = server::server_dir();
    let world_version = crate::live::world_game_version(&one_world_dir(&save_path, &world_name));
    let status = LIVE_SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|s| s.status());
    let mut info = LiveInfo {
        versions: Vec::new(),
        default_version: None,
        last_played: None,
        world_version: world_version.clone(),
        eula_accepted: server::eula_accepted(&dir),
        eula_url: server::EULA_URL,
        status,
        error: None,
    };
    // Loading the release list can refresh the server manifest over the
    // network, even if the player has not pressed Play yet.
    if crate::net::offline_mode() {
        info.error = Some("Turn off Offline Mode to play Live.".into());
        return info;
    }
    match mojang::Manifest::load(&dir) {
        Ok(manifest) => {
            info.last_played = mojang::game_dir(Path::new(&save_path))
                .and_then(|g| mojang::last_played(&g, &manifest))
                .filter(|v| manifest.is_supported(v));
            info.versions = manifest.supported_releases();
            if let Some(v) = &info.last_played {
                if !info.versions.contains(v) {
                    info.versions.insert(0, v.clone());
                }
            }
            // Servers older than the world would load it empty.
            if let Some(w) = world_version
                .as_ref()
                .and_then(|w| manifest.release_time(w))
            {
                info.versions
                    .retain(|v| manifest.release_time(v).is_none_or(|t| t >= w));
            }
            info.default_version =
                crate::live::default_version(&manifest, info.last_played.clone(), world_version);
        }
        Err(e) => info.error = Some(e),
    }
    info
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveStartOptions {
    save_path: String,
    world_name: String,
    version: Option<String>,
    view_distance: u32,
    #[serde(default)]
    lan: bool,
    accept_eula: bool,
    bbox_text: Option<String>,
    spawn_point: Option<(f64, f64)>,
    world_scale: f64,
    height_multiplier: f64,
    /// Only a world this session creates takes it; an existing one keeps its own.
    #[serde(default)]
    ground_level: Option<i32>,
    generation_mode: String,
    winter_enabled: bool,
    /// Auto, on or off; missing reads as auto.
    #[serde(default)]
    christmas: String,
    post_apocalyptic_enabled: bool,
    interior_enabled: bool,
    fillground_enabled: bool,
    caves_enabled: bool,
    legacy_trees_enabled: bool,
    max_tree_size: String,
    field_preset: String,
    canopy_height_enabled: bool,
    lidar_enabled: bool,
    garden_detail_enabled: bool,
    measured_trees_enabled: bool,
    measured_heights_enabled: bool,
    measured_roofs_enabled: bool,
    lidar_max_mb: u32,
    overture_enabled: bool,
    use_3d_enabled: bool,
    aws_only_elevation: bool,
    bake_lighting_enabled: bool,
    signage: String,
    mapillary_token: String,
    facades_enabled: bool,
    facade_mode: String,
    gamemode: String,
    world_time: i64,
    mob_spawning: String,
    #[serde(default)]
    messages: crate::live::Messages,
}

/// The clock is explicit in the window. Selecting Moon or Mars already
/// moves its slider to midnight, and the user may move it back to noon.
fn apply_window_defaults(args: &mut Args) {
    let time = args.world_time;
    crate::args::apply_body_defaults(args);
    args.world_time = time;
    crate::args::apply_feature_needs(args);
    crate::args::apply_season(args);
}

/// Starts live mode on the One World, from where the user marked or selected, or
/// where the players left off.
#[tauri::command(async)]
fn gui_live_start(options: LiveStartOptions) -> Result<(), String> {
    use crate::live::server;
    use clap::Parser;
    if crate::net::offline_mode() {
        return Err("Turn off Offline Mode to play Live.".into());
    }
    let mut slot = LIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|s| !s.is_finished()) {
        return Err("Live mode is already running.".to_string());
    }
    let saves = PathBuf::from(&options.save_path);
    if options.save_path.trim().is_empty() || !saves.is_dir() {
        return Err("Set the Minecraft saves folder in Settings first.".to_string());
    }
    let world_name = crate::world_utils::world_folder_name(&options.world_name)
        .unwrap_or_else(|| crate::one_world::DEFAULT_WORLD_NAME.to_string());
    let dir = server::server_dir();
    if !server::eula_accepted(&dir) {
        if !options.accept_eula {
            return Err("Agree to the Minecraft EULA to start live mode.".to_string());
        }
        server::accept_eula(&dir)?;
    }
    let bbox = options
        .bbox_text
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "0.000000 0.000000 0.000000 0.000000")
        .map(LLBBox::from_str)
        .transpose()
        .map_err(|e| format!("Failed to parse bounding box: {e}"))?;
    // The spawn marker if there is one, else the middle of the selection.
    let start = bbox.map(|b| {
        spawn_marker(options.spawn_point, &b, None).map_or(
            (
                (b.min().lat() + b.max().lat()) / 2.0,
                (b.min().lng() + b.max().lng()) / 2.0,
            ),
            |p| (p.lat(), p.lng()),
        )
    });

    let mut argv = vec![
        "arnis".to_string(),
        "--one-world".to_string(),
        "--live".to_string(),
        format!("--output-dir={}", saves.display()),
        format!("--world-name={world_name}"),
        format!("--scale={}", options.world_scale),
        format!("--height-multiplier={}", options.height_multiplier),
    ];
    if let Some(b) = bbox {
        argv.push(format!(
            "--bbox={},{},{},{}",
            b.min().lat(),
            b.min().lng(),
            b.max().lat(),
            b.max().lng()
        ));
    }
    let mut args = Args::try_parse_from(&argv).map_err(|e| e.to_string())?;
    if let Some(level) = options.ground_level {
        args.ground_level = level;
    }
    args.mode = crate::args::GenerationMode::from_name(&options.generation_mode);
    args.winter = options.winter_enabled;
    args.christmas = ChristmasMode::from_str_lossy(&options.christmas);
    args.post_apocalyptic = options.post_apocalyptic_enabled;
    args.interior = options.interior_enabled;
    args.fillground = options.fillground_enabled;
    args.caves = options.caves_enabled;
    args.legacy_trees = options.legacy_trees_enabled;
    args.max_tree_size =
        crate::trees::tree_library::TreeSize::from_str_lossy(&options.max_tree_size);
    args.fields = crate::element_processing::field_texture::FieldPreset::from_str_lossy(
        &options.field_preset,
    );
    args.canopy_height = options.canopy_height_enabled;
    args.lidar = options.lidar_enabled;
    args.garden_detail = options.garden_detail_enabled;
    args.measured_trees = options.measured_trees_enabled;
    args.measured_heights = options.measured_heights_enabled;
    args.measured_roofs = options.measured_roofs_enabled;
    args.lidar_max_mb = options.lidar_max_mb;
    args.overture = options.overture_enabled;
    args.use_3d = options.use_3d_enabled;
    args.aws_only_elevation = options.aws_only_elevation;
    args.bake_lighting = options.bake_lighting_enabled;
    args.signage = crate::args::SignageLevel::from_str_lossy(&options.signage);
    args.mapillary_facades = Some(options.facades_enabled);
    args.mapillary_token =
        Some(options.mapillary_token.trim().to_string()).filter(|t| !t.is_empty());
    args.mapillary_facade_mode = crate::args::FacadeMode::from_str_lossy(&options.facade_mode);
    args.gamemode = crate::args::GameMode::from_str_lossy(&options.gamemode);
    args.world_time = options.world_time.clamp(0, 23999);
    args.mob_spawning = crate::args::MobSpawning::from_str_lossy(&options.mob_spawning);
    args.timeout = Some(std::time::Duration::from_secs(40));
    apply_window_defaults(&mut args);
    crate::args::validate_args(&args)?;

    let config = crate::live::Config {
        saves_dir: saves,
        world_name,
        start,
        version: options.version.filter(|v| !v.trim().is_empty()),
        view_distance: options.view_distance.clamp(4, 32),
        port: None,
        lan: options.lan,
        messages: options.messages,
    };
    let notify = std::sync::Arc::new(|s: &crate::live::Status| progress::emit_live_status(s));
    *slot = Some(crate::live::Session::start(config, args, notify));
    Ok(())
}

#[tauri::command]
fn gui_live_stop() {
    if let Some(s) = LIVE_SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        s.request_stop();
    }
}

/// Moves the players to a place picked on the map, once its land is generated.
#[tauri::command]
fn gui_live_teleport(lat: f64, lng: f64) -> Result<(), String> {
    if !(lat.is_finite() && lng.is_finite()) {
        return Err("Not a place on the map".to_string());
    }
    match LIVE_SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        Some(s) if !s.is_finished() => {
            s.teleport(lat, lng);
            Ok(())
        }
        _ => Err("Live mode is not running.".to_string()),
    }
}

/// Ops, deops, kicks, bans or unbans a player from the player list.
#[tauri::command]
fn gui_live_player(name: String, action: String) -> Result<(), String> {
    let action = crate::live::PlayerAction::parse(&action).ok_or("Unknown action")?;
    match LIVE_SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        Some(s) if !s.is_finished() => {
            s.player_action(&name, action);
            Ok(())
        }
        _ => Err("Live mode is not running.".to_string()),
    }
}

/// Whether Mojang's EULA is accepted, without the version list's network round trip.
#[tauri::command]
fn gui_live_eula_accepted() -> bool {
    crate::live::server::eula_accepted(&crate::live::server::server_dir())
}

#[tauri::command]
fn gui_live_status() -> Option<crate::live::Status> {
    LIVE_SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|s| s.status())
}

/// Detects the default Minecraft Java Edition saves directory for the current OS.
/// Checks standard install paths including Flatpak on Linux.
/// Falls back to Desktop, then current directory.
fn detect_minecraft_saves_directory() -> PathBuf {
    // Try standard Minecraft saves directories per OS
    let mc_saves: Option<PathBuf> = if cfg!(target_os = "windows") {
        env::var("APPDATA")
            .ok()
            .map(|appdata| PathBuf::from(appdata).join(".minecraft").join("saves"))
    } else if cfg!(target_os = "macos") {
        dirs::home_dir().map(|home| {
            home.join("Library/Application Support/minecraft")
                .join("saves")
        })
    } else if cfg!(target_os = "linux") {
        dirs::home_dir().map(|home| {
            let flatpak_path = home.join(".var/app/com.mojang.Minecraft/.minecraft/saves");
            if flatpak_path.exists() {
                flatpak_path
            } else {
                home.join(".minecraft/saves")
            }
        })
    } else {
        None
    };

    if let Some(saves_dir) = mc_saves {
        if saves_dir.exists() {
            return saves_dir;
        }
    }

    // Fallback to Desktop
    if let Some(desktop) = dirs::desktop_dir() {
        if desktop.exists() {
            return desktop;
        }
    }

    // Last resort: current directory
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Returns the default save path (auto-detected on first run).
/// The frontend stores/retrieves this via localStorage and passes it here for validation.
#[tauri::command]
fn gui_get_default_save_path() -> String {
    detect_minecraft_saves_directory().display().to_string()
}

/// Returns the default directory for Bedrock .mcworld files (the Desktop). Checked for
/// write access only when a world is generated, so a launch writes nothing there.
#[tauri::command]
fn gui_get_default_bedrock_save_path() -> String {
    crate::world_utils::default_bedrock_output_directory()
        .display()
        .to_string()
}

/// Returns the configured Bedrock output directory, or the default if it is unusable.
fn resolve_bedrock_output_dir(configured: &str) -> PathBuf {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let configured_dir = PathBuf::from(trimmed);
        if crate::world_utils::is_writable_dir(&configured_dir) {
            return configured_dir;
        }
        eprintln!(
            "Warning: Bedrock save path '{trimmed}' is not a writable directory, using the default instead."
        );
    }
    crate::world_utils::get_bedrock_output_directory()
}

/// Returns the default directory for Luanti/Minetest worlds.
#[tauri::command]
fn gui_get_default_luanti_save_path() -> String {
    crate::world_utils::get_luanti_worlds_directory()
        .display()
        .to_string()
}

/// Returns the default Hytale saves directory.
#[tauri::command]
fn gui_get_default_hytale_save_path() -> String {
    crate::world_utils::get_hytale_saves_directory()
        .display()
        .to_string()
}

/// Returns the configured worlds directory for `game`, or `default` if it is unusable.
fn resolve_sandbox_output_dir(configured: &str, game: &str, default: fn() -> PathBuf) -> PathBuf {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let configured_dir = PathBuf::from(trimmed);
        if configured_dir.is_dir() {
            return configured_dir;
        }
        eprintln!(
            "Warning: {game} save path '{trimmed}' is not a directory, using the default instead."
        );
    }
    default()
}

#[derive(serde::Serialize)]
struct AttributionRow {
    label: String,
    artist: String,
    license: String,
    license_url: Option<String>,
    source_url: String,
}

#[tauri::command]
fn gui_get_3d_model_attributions() -> Vec<AttributionRow> {
    crate::models_3d::wikidata::PERMISSIVE_ATTRIBUTIONS
        .iter()
        .map(|e| AttributionRow {
            label: e.label.clone(),
            artist: e
                .artist
                .clone()
                .unwrap_or_else(|| "Wikimedia contributor".into()),
            license: e.license.clone(),
            license_url: e.license_url.clone(),
            source_url: e.url.clone(),
        })
        .collect()
}

/// Validates and returns a user-provided save path.
/// Returns the path string if valid, or an error message.
#[tauri::command]
fn gui_set_save_path(path: String) -> Result<String, String> {
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Err("Path does not exist.".to_string());
    }
    if !p.is_dir() {
        return Err("Path is not a directory.".to_string());
    }
    Ok(path)
}

/// Sink for frontend diagnostics (tile/network failures, uncaught errors).
///
/// The webview console is unreachable in a release build, so anything the UI
/// learns about the user's network never reached the log file users are asked
/// to attach to bug reports. Routing it through `log` puts it in the same
/// LogDir target as the backend's own output.
#[tauri::command]
fn gui_log(level: String, message: String) {
    // The frontend is not a trusted formatter: cap the length so a runaway
    // handler cannot fill the log file, and keep it on one line so the file
    // stays greppable.
    const MAX_LEN: usize = 2000;
    let mut message: String = message.replace(['\n', '\r'], " ");
    if message.chars().count() > MAX_LEN {
        message = message.chars().take(MAX_LEN).collect::<String>() + "...[truncated]";
    }

    match level.as_str() {
        "error" => log::error!(target: "webview", "{message}"),
        "warn" => log::warn!(target: "webview", "{message}"),
        _ => log::info!(target: "webview", "{message}"),
    }
}

/// Trims `area_name` so "<base_name>: <area_name>" stays within 30 characters.
/// `None` when the base name leaves no room. Custom names can start with
/// "Arnis World " and already be that long, so the budget saturates.
fn fit_area_name(base_name: &str, area_name: String) -> Option<String> {
    let max_len = 30usize.saturating_sub(base_name.chars().count() + 2); // 2 for ": "
    if max_len == 0 {
        None
    } else if area_name.chars().count() > max_len {
        Some(area_name.chars().take(max_len).collect())
    } else {
        Some(area_name)
    }
}

/// Mirrors the frontend's consent record into the backend. Called on startup and
/// whenever the user answers or flips it, so crashes before the first generation
/// are covered and a withdrawal takes effect immediately rather than at the next
/// generation.
#[tauri::command]
fn gui_set_telemetry_consent(consent: bool) {
    telemetry::set_telemetry_consent(consent);
}

/// The Discord status toggle in Settings, sent at start-up and on every change.
#[tauri::command]
fn gui_set_discord_status(enabled: bool) {
    crate::discord::set_enabled(enabled);
}

/// The Offline Mode setting, sent at start-up and on every change: on, telemetry and the
/// update check stay in. The start-up sweep of old elevation tiles waits for the first one:
/// offline, the cache is all there is.
#[tauri::command]
fn gui_set_offline_mode(offline: bool) {
    crate::net::set_offline_mode(offline);
    static STARTUP: std::sync::Once = std::sync::Once::new();
    STARTUP.call_once(|| {
        if !offline {
            crate::elevation_data::cleanup_old_cached_tiles();
        }
    });
}

/// Whether the build has a Discord application, without which the toggle is hidden.
#[tauri::command]
fn gui_discord_available() -> bool {
    crate::discord::available()
}

/// Opens a native folder-picker dialog and returns the chosen path.
#[tauri::command]
fn gui_pick_save_directory(start_path: String) -> Result<String, String> {
    let start = PathBuf::from(&start_path);
    let mut dialog = FileDialog::new();
    if start.is_dir() {
        dialog = dialog.set_directory(&start);
    }
    match dialog.pick_folder() {
        Some(folder) => Ok(folder.display().to_string()),
        None => Ok(start_path),
    }
}

/// Creates a new Java Edition world in the given base save directory.
/// Called when the user clicks "Create World".
///
/// `world_name` is `Some` only when the user has enabled the custom world
/// name setting and typed a name; it is sanitized and de-duplicated by
/// [`crate::world_utils::create_new_world_with_name`], which falls back to
/// the default "Arnis World N" scheme when it is `None` or unusable.
// `(async)` rather than a plain command: a bare `#[tauri::command]` runs on the
// main thread, and this one copies a world template onto disk while the user is
// looking at a button that has just gone grey.
#[tauri::command(async)]
fn gui_create_world(save_path: String, world_name: Option<String>) -> Result<String, i32> {
    let trimmed = save_path.trim();
    if trimmed.is_empty() {
        return Err(3);
    }
    let base = PathBuf::from(trimmed);
    if !base.is_dir() {
        return Err(3); // Error code 3: Failed to create new world
    }
    create_new_world(&base, world_name.as_deref()).map_err(|_| 3)
}

fn create_new_world(base_path: &Path, custom_name: Option<&str>) -> Result<String, String> {
    crate::world_utils::create_new_world_with_name(base_path, custom_name)
}

/// Adds localized area name to the world name in level.dat
fn add_localized_world_name(
    world_path: PathBuf,
    bbox: &LLBBox,
    body: crate::celestial::CelestialBody,
) -> PathBuf {
    // Only proceed if the path exists
    if !world_path.exists() {
        return world_path;
    }

    // Check the level.dat file first to get the current name
    let level_path = world_path.join("level.dat");

    if !level_path.exists() {
        return world_path;
    }

    // Try to read the current world name from level.dat
    let Ok(level_data) = std::fs::read(&level_path) else {
        return world_path;
    };

    let mut decoder = GzDecoder::new(level_data.as_slice());
    let mut decompressed_data = Vec::new();
    if decoder.read_to_end(&mut decompressed_data).is_err() {
        return world_path;
    }

    let Ok(Value::Compound(ref root)) = fastnbt::from_bytes::<Value>(&decompressed_data) else {
        return world_path;
    };

    let Some(Value::Compound(ref data)) = root.get("Data") else {
        return world_path;
    };

    let Some(Value::String(current_name)) = data.get("LevelName") else {
        return world_path;
    };

    // Only modify if it's an Arnis world and doesn't already have an area name
    if !current_name.starts_with("Arnis World ") || current_name.contains(": ") {
        return world_path;
    }

    // Calculate center coordinates of bbox
    let center_lat = (bbox.min().lat() + bbox.max().lat()) / 2.0;
    let center_lon = (bbox.min().lng() + bbox.max().lng()) / 2.0;

    // Nominatim would reverse-geocode lunar coordinates into a terrestrial place.
    let area_name = if !body.is_earth() {
        body.display_name().to_string()
    } else {
        match retrieve_data::fetch_area_name(center_lat, center_lon) {
            Ok(Some(name)) => name,
            _ => return world_path, // Keep original name if no area name found
        }
    };

    let base_name = current_name.clone();
    let Some(truncated_area_name) = fit_area_name(&base_name, area_name) else {
        return world_path;
    };

    let new_name = format!("{base_name}: {truncated_area_name}");
    let mut write_succeeded = false;

    // Update the level.dat file with the new name
    if let Ok(level_data) = std::fs::read(&level_path) {
        let mut decoder = GzDecoder::new(level_data.as_slice());
        let mut decompressed_data = Vec::new();
        if decoder.read_to_end(&mut decompressed_data).is_ok() {
            if let Ok(mut nbt_data) = fastnbt::from_bytes::<Value>(&decompressed_data) {
                // Update the level name in NBT data
                if let Value::Compound(ref mut root) = nbt_data {
                    if let Some(Value::Compound(ref mut data)) = root.get_mut("Data") {
                        data.insert("LevelName".to_string(), Value::String(new_name.clone()));

                        // Save the updated NBT data
                        if let Ok(serialized_data) = fastnbt::to_bytes(&nbt_data) {
                            let mut encoder = flate2::write::GzEncoder::new(
                                Vec::new(),
                                flate2::Compression::default(),
                            );
                            if encoder.write_all(&serialized_data).is_ok() {
                                if let Ok(compressed_data) = encoder.finish() {
                                    match std::fs::write(&level_path, compressed_data) {
                                        Ok(_) => write_succeeded = true,
                                        Err(e) => {
                                            eprintln!(
                                                "Failed to update level.dat with area name: {e}"
                                            );
                                            #[cfg(feature = "gui")]
                                            send_log(
                                                LogLevel::Warning,
                                                "Failed to update level.dat with area name",
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if write_succeeded {
        progress::emit_world_name_update(&new_name);
    }

    // Return the original path since we didn't change the directory name
    world_path
}

/// The map marker, unless it lies outside the area: the map keeps it when the area moves.
/// The map repeats sideways, so a marker on another copy of it comes with a longitude past
/// 180 degrees, while the area has been brought back into range.
fn spawn_marker(
    spawn_point: Option<(f64, f64)>,
    bbox: &LLBBox,
    shapes: Option<&LLShapes>,
) -> Option<LLPoint> {
    spawn_point
        .and_then(|(lat, lng)| LLPoint::new(lat, (lng + 180.0).rem_euclid(360.0) - 180.0).ok())
        .filter(|p| bbox.contains(p) && shapes.is_none_or(|s| s.contains(p)))
}

/// Turn the world and keep its original frame for the north-up map preview.
/// A manual angle applies even if the run loads no OpenStreetMap elements.
fn turn_world_for_window(
    angle: f64,
    turned_area: Option<&TurnedArea>,
    elements: &mut Vec<osm_parser::ProcessedElement>,
    area: &mut XZBBox,
    ground: &mut Ground,
) -> Result<Option<(f64, XZBBox)>, String> {
    if angle.abs() <= f64::EPSILON {
        return Ok(None);
    }
    let angle = angle.clamp(-90.0, 90.0);
    let before = area.clone();
    let onto = turned_area
        .map(|turned| turned.world_rect(area))
        .transpose()?;
    map_transformation::rotate::rotate_world_onto(angle, elements, area, ground, onto)
        .map_err(|e| format!("Rotation failed: {e}"))?;
    if turned_area.is_some() {
        map_transformation::turned_area::clip_to_world(elements, area);
    }
    Ok(Some((angle, before)))
}

/// Turns the spawn placed on the unturned area with the world, in the options and a new level.dat.
fn turn_spawn_with_world(
    args: &Args,
    pre_rotation: &XZBBox,
    options: &mut GenerationOptions,
    new_world: Option<&Path>,
) {
    let turn = |(x, z): (i32, i32)| {
        map_transformation::rotate::rotate_xz_point(x, z, args.rotation, pre_rotation)
    };
    options.spawn_point = options.spawn_point.map(turn);
    let Some(dir) = new_world else {
        return;
    };
    if let Some((x, z)) = crate::map_item::read_spawn_xz(dir).map(turn) {
        if let Err(e) = set_player_spawn_in_level_dat(&dir.display().to_string(), x, z) {
            eprintln!("Warning: Failed to turn the spawn point: {e}");
        }
    }
}

/// Sets the player spawn point in level.dat using Minecraft XZ coordinates.
/// The Y coordinate is set to a temporary value (150) and will be updated
/// after terrain generation by `update_player_spawn_y_after_generation`.
fn set_player_spawn_in_level_dat(
    world_path: &str,
    spawn_x: i32,
    spawn_z: i32,
) -> Result<(), String> {
    // Default y spawn position since terrain elevation cannot be determined yet
    let y = 150.0;

    // Read and update the level.dat file
    let level_path = PathBuf::from(world_path).join("level.dat");
    if !level_path.exists() {
        return Err(format!("Level.dat not found at {level_path:?}"));
    }

    // Read the level.dat file
    let level_data = match std::fs::read(&level_path) {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to read level.dat: {e}")),
    };

    // Decompress and parse the NBT data
    let mut decoder = GzDecoder::new(level_data.as_slice());
    let mut decompressed_data = Vec::new();
    if let Err(e) = decoder.read_to_end(&mut decompressed_data) {
        return Err(format!("Failed to decompress level.dat: {e}"));
    }

    let mut nbt_data = match fastnbt::from_bytes::<Value>(&decompressed_data) {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to parse level.dat NBT data: {e}")),
    };

    // Update player position and world spawn point
    if let Value::Compound(ref mut root) = nbt_data {
        if let Some(Value::Compound(ref mut data)) = root.get_mut("Data") {
            // Set world spawn point
            data.insert("SpawnX".to_string(), Value::Int(spawn_x));
            data.insert("SpawnY".to_string(), Value::Int(y as i32));
            data.insert("SpawnZ".to_string(), Value::Int(spawn_z));

            // Update player position if Player compound exists
            if let Some(Value::Compound(ref mut player)) = data.get_mut("Player") {
                if let Some(Value::List(ref mut pos)) = player.get_mut("Pos") {
                    // Safely update position values with bounds checking
                    if pos.len() >= 3 {
                        if let Some(Value::Double(ref mut pos_x)) = pos.get_mut(0) {
                            *pos_x = spawn_x as f64;
                        }
                        if let Some(Value::Double(ref mut pos_y)) = pos.get_mut(1) {
                            *pos_y = y;
                        }
                        if let Some(Value::Double(ref mut pos_z)) = pos.get_mut(2) {
                            *pos_z = spawn_z as f64;
                        }
                    }
                }
            }
        }
    }

    // Serialize and save the updated level.dat
    let serialized_data = match fastnbt::to_bytes(&nbt_data) {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to serialize updated level.dat: {e}")),
    };

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    if let Err(e) = encoder.write_all(&serialized_data) {
        return Err(format!("Failed to compress updated level.dat: {e}"));
    }

    let compressed_data = match encoder.finish() {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to finalize compression for level.dat: {e}")),
    };

    // Write the updated level.dat file
    if let Err(e) = std::fs::write(level_path, compressed_data) {
        return Err(format!("Failed to write updated level.dat: {e}"));
    }

    Ok(())
}

// Puts the player on the spawn column above the generated surface.
// `xzbbox` must be the box the world was generated from, post-rotation when a
// rotation was applied, since `ground` is indexed against it.
pub fn update_player_spawn_y_after_generation(
    world_path: &Path,
    xzbbox: &XZBBox,
    ground: &Ground,
) -> Result<(), String> {
    // Read the current level.dat file to get existing spawn coordinates
    let level_path = PathBuf::from(world_path).join("level.dat");
    if !level_path.exists() {
        return Err(format!("Level.dat not found at {level_path:?}"));
    }

    // Read the level.dat file
    let level_data = match std::fs::read(&level_path) {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to read level.dat: {e}")),
    };

    // Decompress and parse the NBT data
    let mut decoder = GzDecoder::new(level_data.as_slice());
    let mut decompressed_data = Vec::new();
    if let Err(e) = decoder.read_to_end(&mut decompressed_data) {
        return Err(format!("Failed to decompress level.dat: {e}"));
    }

    let mut nbt_data = match fastnbt::from_bytes::<Value>(&decompressed_data) {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to parse level.dat NBT data: {e}")),
    };

    // Get existing spawn coordinates and calculate new Y based on terrain
    let (existing_spawn_x, existing_spawn_z) = if let Value::Compound(ref root) = nbt_data {
        if let Some(Value::Compound(ref data)) = root.get("Data") {
            let spawn_x = data.get("SpawnX").and_then(|v| {
                if let Value::Int(x) = v {
                    Some(*x)
                } else {
                    None
                }
            });
            let spawn_z = data.get("SpawnZ").and_then(|v| {
                if let Value::Int(z) = v {
                    Some(*z)
                } else {
                    None
                }
            });

            match (spawn_x, spawn_z) {
                (Some(x), Some(z)) => (x, z),
                _ => {
                    return Err("Spawn coordinates not found in level.dat".to_string());
                }
            }
        } else {
            return Err("Invalid level.dat structure: no Data compound".to_string());
        }
    } else {
        return Err("Invalid level.dat structure: root is not a compound".to_string());
    };

    // Calculate terrain-based Y coordinate
    let spawn_y = if ground.elevation_enabled {
        // Deriving the bbox from lat/lng here would give the pre-rotation
        // extents and sample the wrong point on rotated worlds.
        let relative_x = existing_spawn_x - xzbbox.min_x();
        let relative_z = existing_spawn_z - xzbbox.min_z();
        let terrain_point = XZPoint::new(relative_x, relative_z);

        ground.level(terrain_point) + 3 // Add 3 blocks above terrain for safety
    } else {
        // Flat worlds can have a custom base or a higher floor for Disasters.
        ground.base_level() + 1
    };

    // Update player position and world spawn point
    if let Value::Compound(ref mut root) = nbt_data {
        if let Some(Value::Compound(ref mut data)) = root.get_mut("Data") {
            data.insert("SpawnY".to_string(), Value::Int(spawn_y));

            // The template pins Pos to (-5, -5), a column that is neither the spawn point
            // nor inside the generated regions. Move it onto the column just sampled,
            // matching what set_spawn_in_level_dat writes.
            if let Some(Value::Compound(ref mut player)) = data.get_mut("Player") {
                if let Some(Value::List(ref mut pos)) = player.get_mut("Pos") {
                    if let Some(Value::Double(ref mut pos_x)) = pos.get_mut(0) {
                        *pos_x = existing_spawn_x as f64;
                    }
                    if let Some(Value::Double(ref mut pos_y)) = pos.get_mut(1) {
                        *pos_y = spawn_y as f64;
                    }
                    if let Some(Value::Double(ref mut pos_z)) = pos.get_mut(2) {
                        *pos_z = existing_spawn_z as f64;
                    }
                }
            }
        }
    }

    // Serialize and save the updated level.dat
    let serialized_data = match fastnbt::to_bytes(&nbt_data) {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to serialize updated level.dat: {e}")),
    };

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    if let Err(e) = encoder.write_all(&serialized_data) {
        return Err(format!("Failed to compress updated level.dat: {e}"));
    }

    let compressed_data = match encoder.finish() {
        Ok(data) => data,
        Err(e) => return Err(format!("Failed to finalize compression for level.dat: {e}")),
    };

    // Write the updated level.dat file
    crate::world_utils::replace_file_atomically(&level_path, &compressed_data)
        .map_err(|e| format!("Failed to write updated level.dat: {e}"))
}

/// What the map shows for a selection with Align to Streets or a typed angle.
#[derive(serde::Serialize)]
struct TurnPreview {
    /// Clockwise degrees the world turns; 0 when it stays as it is.
    angle: f64,
    /// The turned area the run builds, as (lat, lng); empty when there is none to show.
    corners: Vec<(f64, f64)>,
}

/// Both the map outline and Download Plan have to decide whether the turned
/// rectangle is cached. Use the same sources and body defaults as a build.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreviewSources {
    world_scale: f64,
    generation_mode: String,
    celestial_body_name: String,
    canopy_height_enabled: bool,
    lidar_enabled: bool,
    garden_detail_enabled: bool,
    measured_trees_enabled: bool,
    measured_heights_enabled: bool,
    measured_roofs_enabled: bool,
    lidar_max_mb: u32,
    overture_enabled: bool,
    aws_only_elevation: bool,
    offline: bool,
}

impl PreviewSources {
    fn args(
        &self,
        bbox: LLBBox,
        rotation_angle: f64,
        align_to_streets: bool,
        flags: &[String],
    ) -> Result<Args, String> {
        // Never retry invalid settings against the default (online) archive.
        let mut args = window_flag_args(flags, false, "java", false)?;
        args.body = crate::celestial::CelestialBody::from_str_lossy(&self.celestial_body_name);
        if args.body.is_earth() {
            crate::args::validate_scale(self.world_scale)?;
        }
        args.bbox = Some(bbox);
        args.scale = self.world_scale;
        args.mode = crate::args::GenerationMode::from_name(&self.generation_mode);
        args.projection = crate::projection::ProjectionKind::Local;
        args.canopy_height = self.canopy_height_enabled;
        args.lidar = self.lidar_enabled;
        args.garden_detail = self.garden_detail_enabled;
        args.measured_trees = self.measured_trees_enabled;
        args.measured_heights = self.measured_heights_enabled;
        args.measured_roofs = self.measured_roofs_enabled;
        args.lidar_max_mb = self.lidar_max_mb;
        args.overture = self.overture_enabled;
        args.aws_only_elevation = self.aws_only_elevation;
        args.offline |= self.offline;
        args.align_to_streets = align_to_streets;
        args.rotation = if align_to_streets {
            0.0
        } else {
            rotation_angle.clamp(-90.0, 90.0)
        };
        apply_window_defaults(&mut args);
        Ok(args)
    }
}

/// The turned area a run would build for the selection. Align to Streets votes on the
/// selection's buildings from the tile archive, which the run then reads from the cache.
#[tauri::command]
async fn gui_turn_preview(
    bbox_text: String,
    sources: PreviewSources,
    rotation_angle: f64,
    align_to_streets: bool,
    flags: Vec<String>,
) -> Result<TurnPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bbox = LLBBox::from_str(&bbox_text)?;
        let mut args = sources.args(bbox, rotation_angle, align_to_streets, &flags)?;
        args.offline |= crate::net::offline_mode();
        // Where the run measures after the download instead, its turn is not known yet.
        if align_to_streets && map_transformation::align::measures_before_fetch(&args) {
            let _preview = crate::net::preview()?;
            args.rotation = map_transformation::align::measure_selection(&args, &bbox)
                .map_or(0.0, |decision| decision.rotation);
        }
        let corners = TurnedArea::for_run(&args, &bbox)
            .ok()
            .flatten()
            .map(|turned| turned.corners.to_vec())
            .unwrap_or_default();
        Ok(TurnPreview {
            angle: args.rotation,
            corners,
        })
    })
    .await
    .map_err(|e| format!("Turn preview task failed: {e}"))?
}

#[tauri::command]
fn gui_get_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Latest release info from the GitHub Releases API + a comparison to the running version.
///
/// Off the main thread for the same reason as [`gui_get_cache_size`]: this is a
/// blocking HTTPS request with a 5s connect and 10s read timeout, the front end
/// asks for it while the window is already on screen, and a command without
/// `async` runs inline on the thread that owns the webview. On a network that
/// drops the connection to GitHub rather than refusing it, that timeout was the
/// window not repainting.
#[tauri::command]
async fn gui_get_update_info() -> Result<version_check::UpdateInfo, String> {
    tauri::async_runtime::spawn_blocking(|| {
        version_check::check_for_updates().map_err(|e| format!("Update check failed: {e}"))
    })
    .await
    .map_err(|e| format!("Update check task failed: {e}"))?
}

/// Compile-time target platform: "windows" / "macos" / "linux" / "unknown".
#[tauri::command]
fn gui_get_platform() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "unknown"
    }
}

/// How much disk every Arnis cache holds together, as a short string like
/// "812 MB". The settings panel shows it next to the clear button so the user
/// can tell whether clearing is worth it.
///
/// Off the main thread, because the cost is in the number of cached files
/// rather than in their size, and a `#[tauri::command]` without `async` runs
/// inline on the thread that owns the webview. A tile cache with a Mapillary
/// facade run in it reaches tens of thousands of files, and the walk was
/// freezing the window for seconds at a time; a late number is fine, a frozen
/// window is not.
#[tauri::command]
async fn gui_get_cache_size() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(cache_size_string)
        .await
        .map_err(|e| format!("Cache size task failed: {e}"))
}

/// Every cache root's size added up, as a short human string.
fn cache_size_string() -> String {
    use crate::elevation::cache::{dir_size_bytes, format_size, get_base_cache_dir};

    // The tile cache root already contains the Mapillary facade cache, which
    // lives under it as its own provider directory.
    let mut total = dir_size_bytes(&get_base_cache_dir());
    total = total.saturating_add(dir_size_bytes(&crate::land_cover::land_cover_cache_dir()));
    total = total.saturating_add(dir_size_bytes(&crate::canopy::canopy_cache_dir()));
    total = total.saturating_add(dir_size_bytes(&crate::survey::cache_root()));
    // Its own root beside the tile cache, and Clear Cache deletes it.
    total = total.saturating_add(dir_size_bytes(&crate::overture::cache_root()));
    for d in [crate::osm_tiles::cache_root(), crate::osm_pbf::cache_dir()]
        .into_iter()
        .flatten()
    {
        total = total.saturating_add(dir_size_bytes(&d));
    }
    for root in crate::models_3d::model_cache_roots() {
        total = total.saturating_add(dir_size_bytes(&root));
    }
    format_size(total)
}

/// The Mapillary imagery this generation used, one row per photograph, for the
/// License and Credits panel. Mapillary imagery is CC BY-SA and every image has
/// to name its photographer, so this is an obligation, not a nicety.
#[tauri::command]
fn gui_get_mapillary_attributions() -> Vec<MapillaryCreditRow> {
    crate::mapillary::credits::list()
        .into_iter()
        .map(|c| MapillaryCreditRow {
            title: c.title.clone(),
            username: c.uploader().to_string(),
            image_url: c.image_url(),
            // Empty where the export named no uploader; the panel then shows
            // the name as plain text rather than as a link that goes nowhere.
            profile_url: c.profile_url(),
        })
        .collect()
}

#[derive(serde::Serialize)]
struct MapillaryCreditRow {
    title: String,
    username: String,
    image_url: String,
    profile_url: String,
}

/// Wipe the elevation-tile, ESA-land-cover and Mapillary facade on-disk caches,
/// so subsequent generations re-download from the upstream providers. This is
/// what the "Clean tile cache" button in the GUI's Application settings panel
/// calls into.
///
/// Returns a single human-readable status line on success (the JS side
/// surfaces it as a toast-style notification), and an `Err` only when
/// one or more files couldn't be deleted; that case is rare (usually
/// a file still locked by a live generation run) but worth making
/// visible so the user knows the wipe was partial.
///
/// The cache roots themselves are left on disk; only their *contents*
/// are removed, so the next elevation/land-cover fetch doesn't have to
/// recreate the directory tree.
#[tauri::command]
async fn gui_clear_tile_caches() -> Result<String, String> {
    // Held for the whole wipe, not checked once: a generation that took the
    // slot while the files were still going would read its caches out from
    // under itself.
    let slot = BusySlot::acquire(BUSY_CLEAR)
        .map_err(|e| format!("{e} Clear the caches once it has finished."))?;
    // Off the webview thread for the same reason as `gui_get_cache_size`: the
    // cost is in the number of files, and a facade cache reaches tens of
    // thousands.
    tauri::async_runtime::spawn_blocking(move || {
        let _slot = slot;
        clear_tile_caches_now()
    })
    .await
    .map_err(|e| format!("Cache clear task failed: {e}"))?
}

fn clear_tile_caches_now() -> Result<String, String> {
    use crate::elevation::cache::clear_all_cached_tiles;
    use crate::land_cover::clear_land_cover_cache;
    use crate::models_3d::clear_model_caches;

    let combined = clear_all_cached_tiles()
        .combined(clear_land_cover_cache())
        .combined(crate::canopy::clear_canopy_cache())
        .combined(crate::survey::clear_cache())
        .combined(crate::overture::clear_overture_cache())
        .combined(crate::osm_tiles::clear_osm_tiles_cache())
        .combined(crate::osm_pbf::clear_osm_pbf_cache())
        .combined(clear_model_caches());
    let megabytes = combined.bytes_freed as f64 / (1024.0 * 1024.0);

    if combined.errors > 0 {
        return Err(format!(
            "Cleared {} cached file{} ({:.1} MB), but {} file{} could not be removed",
            combined.files_deleted,
            if combined.files_deleted == 1 { "" } else { "s" },
            megabytes,
            combined.errors,
            if combined.errors == 1 { "" } else { "s" },
        ));
    }

    if combined.files_deleted == 0 {
        return Ok("Tile cache was already empty".to_string());
    }

    Ok(format!(
        "Cleared {} cached file{} ({:.1} MB freed)",
        combined.files_deleted,
        if combined.files_deleted == 1 { "" } else { "s" },
        megabytes,
    ))
}

/// Returns the world map image data as base64 and geo bounds for overlay display.
/// Returns None if the map image or metadata doesn't exist.
#[tauri::command]
fn gui_get_world_map_data(world_path: String) -> Result<Option<WorldMapData>, String> {
    // Prefer the just-finished generation's preview; Bedrock has no world dir.
    if let Some(r) = map_preview::last_preview_result() {
        if r.png_path.exists() {
            let image_data =
                fs::read(&r.png_path).map_err(|e| format!("Failed to read map image: {e}"))?;
            let base64_image =
                base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &image_data);
            return Ok(Some(WorldMapData {
                image_base64: format!("data:image/png;base64,{}", base64_image),
                min_lat: r.min_lat,
                max_lat: r.max_lat,
                min_lon: r.min_lon,
                max_lon: r.max_lon,
                min_mc_x: r.min_mc_x,
                max_mc_x: r.max_mc_x,
                min_mc_z: r.min_mc_z,
                max_mc_z: r.max_mc_z,
                turn: r.turn,
            }));
        }
    }

    // Empty for Bedrock; don't fall back to reading files from the CWD.
    if world_path.is_empty() {
        return Ok(None);
    }

    let world_dir = PathBuf::from(&world_path);
    let map_path = world_dir.join("arnis_world_map.png");
    let metadata_path = world_dir.join("metadata.json");

    // Check if both files exist
    if !map_path.exists() || !metadata_path.exists() {
        return Ok(None);
    }

    // Read and encode the map image as base64
    let image_data = fs::read(&map_path).map_err(|e| format!("Failed to read map image: {e}"))?;
    let base64_image =
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &image_data);

    // Read metadata
    let metadata_content =
        fs::read_to_string(&metadata_path).map_err(|e| format!("Failed to read metadata: {e}"))?;
    let metadata: serde_json::Value = serde_json::from_str(&metadata_content)
        .map_err(|e| format!("Failed to parse metadata: {e}"))?;

    // Extract geo bounds (metadata uses camelCase from serde)
    let min_lat = metadata["minGeoLat"]
        .as_f64()
        .ok_or("Missing minGeoLat in metadata")?;
    let max_lat = metadata["maxGeoLat"]
        .as_f64()
        .ok_or("Missing maxGeoLat in metadata")?;
    let min_lon = metadata["minGeoLon"]
        .as_f64()
        .ok_or("Missing minGeoLon in metadata")?;
    let max_lon = metadata["maxGeoLon"]
        .as_f64()
        .ok_or("Missing maxGeoLon in metadata")?;

    // Extract Minecraft coordinate bounds. A turned world's are not the map's, so none are given.
    let turned = metadata["rotation"].as_f64().is_some_and(|r| r != 0.0);
    let bound = |key: &str| {
        (!turned)
            .then(|| metadata[key].as_i64())
            .flatten()
            .unwrap_or(0) as i32
    };
    let min_mc_x = bound("minMcX");
    let max_mc_x = bound("maxMcX");
    let min_mc_z = bound("minMcZ");
    let max_mc_z = bound("maxMcZ");

    Ok(Some(WorldMapData {
        image_base64: format!("data:image/png;base64,{}", base64_image),
        min_lat,
        max_lat,
        min_lon,
        max_lon,
        min_mc_x,
        max_mc_x,
        min_mc_z,
        max_mc_z,
        turn: 0.0,
    }))
}

/// Data structure for world map overlay
#[derive(serde::Serialize)]
struct WorldMapData {
    image_base64: String,
    min_lat: f64,
    max_lat: f64,
    min_lon: f64,
    max_lon: f64,
    // Minecraft coordinate bounds for coordinate copying
    min_mc_x: i32,
    max_mc_x: i32,
    min_mc_z: i32,
    max_mc_z: i32,
    /// Clockwise degrees the world turns these blocks about their centre.
    turn: f64,
}

/// The image a world's thumbnail is made from: its map, else its newest area preview.
fn thumbnail_source(world: &Path) -> Option<PathBuf> {
    let map = world.join("arnis_world_map.png");
    if map.is_file() {
        return Some(map);
    }
    fs::read_dir(world.join(crate::one_world::PREVIEW_DIR))
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "png"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

/// Where a world's thumbnail is kept, so the list need not shrink the image every time.
const THUMB_FILE: &str = "arnis_one_world/thumb.png";
const THUMB_WIDTH: u32 = 320;

/// A small PNG of the world as a data URL, or None when it has no image.
#[tauri::command(async)]
fn gui_world_thumbnail(world_path: String) -> Result<Option<String>, String> {
    let world = PathBuf::from(world_path);
    let Some(source) = thumbnail_source(&world) else {
        return Ok(None);
    };
    let thumb = world.join(THUMB_FILE);
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    let kept = modified(&thumb).filter(|t| Some(*t) >= modified(&source));
    let png = match kept.and_then(|_| fs::read(&thumb).ok()) {
        Some(png) => png,
        None => {
            let img = image::open(&source)
                .map_err(|e| format!("Failed to read {}: {e}", source.display()))?;
            let img = if img.width() > THUMB_WIDTH {
                img.thumbnail(THUMB_WIDTH, u32::MAX)
            } else {
                img
            };
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .map_err(|e| format!("Failed to make a thumbnail: {e}"))?;
            // Not kept (a read-only folder, say): made again next time.
            let _ = fs::create_dir_all(world.join("arnis_one_world"))
                .and_then(|_| fs::write(&thumb, &png));
            png
        }
    };
    Ok(Some(format!(
        "data:image/png;base64,{}",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png)
    )))
}

/// What a world in use is refused with: Minecraft or a generation holds its session.lock.
const WORLD_IN_USE: &str = "The world is in use; close it in Minecraft or wait for the run.";

/// Stores the place the world shows; an empty name clears it.
#[tauri::command(async)]
fn gui_set_place_name(world_path: String, place_name: String) -> Result<(), String> {
    let world = PathBuf::from(world_path);
    if !crate::one_world::Manifest::path_in(&world).is_file() {
        return Err("Not a One World.".to_string());
    }
    // Locked before the read, so no run writes the manifest between the read and the save.
    let _lock = SessionLock::acquire(&world).map_err(|_| WORLD_IN_USE.to_string())?;
    let mut manifest = crate::one_world::Manifest::load(&world)?.ok_or("Not a One World.")?;
    let name = place_name.trim();
    manifest.place_name = (!name.is_empty()).then(|| name.to_string());
    manifest.save(&world)
}

/// Checks the name of a One World about to be started from Projects; returns its folder name.
#[tauri::command(async)]
fn gui_new_one_world_name(save_path: String, name: String) -> Result<String, String> {
    crate::world_utils::new_world_name(Path::new(save_path.trim()), &name)
}

/// Moves a One World to the system trash, where it can be restored; refused while it is in use.
#[tauri::command(async)]
fn gui_trash_one_world(save_path: String, world_name: String) -> Result<(), String> {
    let save = PathBuf::from(save_path.trim());
    if live_plays(&save.join(&world_name)) {
        return Err("Live mode is playing this world. Stop it first.".to_string());
    }
    crate::world_utils::remove_one_world(&save, &world_name, |world| {
        let world = world.to_path_buf();
        // Own thread: on Windows the trash crate panics if a pooled thread set up COM otherwise.
        std::thread::spawn(move || trash_world(&world))
            .join()
            .unwrap_or_else(|_| Err("Could not move the world to the trash.".to_string()))
    })
}

fn trash_world(world: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let bin = {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut bin = trash::TrashContext::new();
        // Finder's way asks for permission to control Finder first.
        bin.set_delete_method(DeleteMethod::NsFileManager);
        bin
    };
    #[cfg(not(target_os = "macos"))]
    let bin = trash::TrashContext::new();
    bin.delete(world)
        .map_err(|e| format!("Could not move the world to the trash: {e}"))
}

/// Renames a world's folder and its LevelName together; returns the new folder name.
#[tauri::command(async)]
fn gui_rename_world(
    save_path: String,
    old_name: String,
    new_name: String,
) -> Result<String, String> {
    crate::world_utils::rename_world(Path::new(save_path.trim()), &old_name, &new_name)
}

#[derive(serde::Serialize)]
struct OneWorldEntry {
    name: String,
    modified_ms: Option<u64>,
    #[serde(flatten)]
    info: OneWorldInfo,
    place_name: Option<String>,
    /// The areas' union, `[south, west, north, east]`; null without areas.
    bbox: Option<[f64; 4]>,
    jobs: Vec<JobEntry>,
    /// A preview image exists, so `gui_world_thumbnail` has something to show.
    preview: bool,
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct JobEntry {
    name: String,
    settings: Vec<String>,
    /// The area the job was started on, `[south, west, north, east]`; null for old jobs.
    bbox: Option<[f64; 4]>,
    done: u32,
    total: u32,
    finished: bool,
    last_run_ms: u64,
    /// The job was cut to an outline; `mask` is the kept copy, null when it was not kept.
    masked: bool,
    mask: Option<String>,
}

/// Outlines jobs were cut to, by the hash their job names end in (`_m<hash>`), so a Resume
/// or Rebuild runs the same job.
const MASKS_DIR: &str = "arnis_one_world/masks";

/// Keeps a copy of the outline a job in `world` is cut to.
fn keep_job_mask(world: &Path, mask: &Path) -> Result<(), String> {
    let (_, hash) = crate::work_units::Mask::read(mask)?;
    let dir = world.join(MASKS_DIR);
    let kept = dir.join(format!("{hash:016x}.geojson"));
    if kept.is_file() {
        return Ok(());
    }
    fs::create_dir_all(&dir)
        .and_then(|_| fs::copy(mask, &kept).map(|_| ()))
        .map_err(|e| format!("{}: {e}", kept.display()))
}

/// Whether job `name` is cut to an outline, and the kept copy of it.
fn job_mask(world: &Path, name: &str) -> (bool, Option<String>) {
    let Some(hash) = name
        .rsplit_once("_m")
        .map(|(_, h)| h)
        .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    else {
        return (false, None);
    };
    let kept = world.join(MASKS_DIR).join(format!("{hash}.geojson"));
    (true, kept.is_file().then(|| kept.display().to_string()))
}

/// Whether a world has an image for its thumbnail, without reading every preview's date.
fn has_thumbnail(world: &Path) -> bool {
    world.join("arnis_world_map.png").is_file()
        || fs::read_dir(world.join(crate::one_world::PREVIEW_DIR)).is_ok_and(|d| {
            d.flatten()
                .any(|e| e.path().extension().is_some_and(|x| x == "png"))
        })
}

#[derive(serde::Serialize)]
struct OneWorldInfo {
    world_path: String,
    exists: bool,
    /// The folder exists but is not a One World.
    foreign: bool,
    locked: bool,
    area_count: usize,
    scale: Option<f64>,
    height_multiplier: Option<f64>,
    ground_level: Option<i32>,
    terrain: Option<bool>,
    disable_height_limit: Option<bool>,
    aws_only_elevation: Option<bool>,
    /// Once the border is in place, each extension widens it automatically.
    world_border: bool,
    /// Only checked for the selected world, once its first area fixed the map item.
    map_item: Option<bool>,
    /// Blocks per metre are fixed at this latitude: the map shows how far the world can grow.
    origin_lat: Option<f64>,
    /// Land above this height is squashed.
    knee_m: Option<f64>,
    /// Changes whenever an area is recorded.
    revision: u32,
}

/// The settings the size of a world depends on, as a run would take them.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorldSizeRequest {
    /// Ground km² times the scale squared.
    blocks_km2: f64,
    world_format: String,
    interior: bool,
    bake_lighting: bool,
    voxy_lod: bool,
    dh_lod: bool,
    caves: bool,
    fillground: bool,
    tall: bool,
    ground_level: i32,
}

/// The estimate under the map: MiB on disk on flat land and in the Alps, from the table the
/// disk check uses; nothing for Luanti and Hytale.
#[tauri::command]
fn gui_world_size_estimate(request: WorldSizeRequest) -> Option<(f64, f64)> {
    let format = match request.world_format.as_str() {
        "java" => WorldFormat::JavaAnvil,
        "bedrock" => WorldFormat::BedrockMcWorld,
        _ => return None,
    };
    let options = crate::world_utils::WorldSizeOptions {
        interior: request.interior,
        bake_lighting: request.bake_lighting,
        voxy_lod: request.voxy_lod,
        dh_lod: request.dh_lod,
        caves: request.caves,
        fillground: request.fillground,
        tall: request.tall,
        ground_level: request.ground_level,
    };
    crate::world_utils::typical_world_mib(request.blocks_km2, format, options)
}

fn one_world_request(one_world: bool, world_format: &str, body: &str) -> Result<(), String> {
    if one_world && (world_format != "java" || body != "earth") {
        return Err("One World needs a Java world on Earth".to_string());
    }
    Ok(())
}

fn one_world_dir(save_path: &str, world_name: &str) -> PathBuf {
    let name = crate::world_utils::world_folder_name(world_name)
        .unwrap_or_else(|| crate::one_world::DEFAULT_WORLD_NAME.to_string());
    PathBuf::from(save_path.trim()).join(name)
}

#[tauri::command(async)]
fn gui_one_world_info(save_path: String, world_name: String) -> Result<OneWorldInfo, String> {
    one_world_info_at(&one_world_dir(&save_path, &world_name))
}

/// Every One World directly under the save folder, newest first.
#[tauri::command(async)]
fn gui_list_one_worlds(save_path: String) -> Result<Vec<OneWorldEntry>, String> {
    let Ok(dir) = fs::read_dir(save_path.trim()) else {
        return Ok(Vec::new());
    };
    let mut worlds: Vec<OneWorldEntry> = dir
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            // The window picks a One World by name; one it cannot name it could not open.
            if crate::world_utils::world_folder_name(&name).as_deref() != Some(name.as_str()) {
                return None;
            }
            let manifest = crate::one_world::Manifest::path_in(&e.path());
            let modified_ms = fs::metadata(manifest)
                .ok()?
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64);
            // A damaged manifest is skipped here; the info command reports it.
            let m = crate::one_world::Manifest::load(&e.path()).ok()?;
            let info = one_world_info_of(&e.path(), m.as_ref());
            let jobs = m.as_ref().map_or_else(Vec::new, |m| {
                m.jobs
                    .clone()
                    .into_iter()
                    .map(|j| {
                        let (masked, mask) = job_mask(&e.path(), &j.name);
                        JobEntry {
                            name: j.name,
                            settings: j.settings,
                            bbox: j.bbox,
                            done: j.status.done,
                            total: j.status.total,
                            finished: j.status.finished,
                            last_run_ms: j.status.last_run_ms,
                            masked,
                            mask,
                        }
                    })
                    .collect()
            });
            Some(OneWorldEntry {
                name,
                modified_ms,
                info,
                bbox: m.as_ref().and_then(|m| m.bounds()),
                place_name: m.and_then(|m| m.place_name),
                jobs,
                preview: has_thumbnail(&e.path()),
            })
        })
        .collect();
    worlds.sort_by_key(|w| std::cmp::Reverse(w.modified_ms));
    Ok(worlds)
}

fn one_world_info_at(world_path: &Path) -> Result<OneWorldInfo, String> {
    let manifest = crate::one_world::Manifest::load(world_path)?;
    let mut info = one_world_info_of(world_path, manifest.as_ref());
    // Read player and map files only for the selected world, never for a whole list.
    if let Some(m) = manifest.as_ref().filter(|m| !m.areas.is_empty()) {
        let layout = crate::world_utils::WorldLayout::of(world_path);
        info.map_item = Some(crate::map_item::existing_map_id(world_path, m, layout).is_some());
    }
    Ok(info)
}

fn one_world_info_of(
    world_path: &Path,
    manifest: Option<&crate::one_world::Manifest>,
) -> OneWorldInfo {
    let foreign = manifest.is_none()
        && world_path.exists()
        && fs::read_dir(world_path)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false);
    OneWorldInfo {
        world_path: world_path.display().to_string(),
        exists: manifest.is_some(),
        foreign,
        locked: manifest.is_some() && crate::world_utils::world_is_locked(world_path),
        area_count: manifest.as_ref().map(|m| m.areas.len()).unwrap_or(0),
        scale: manifest.as_ref().map(|m| m.scale),
        height_multiplier: manifest.as_ref().map(|m| m.height_multiplier),
        ground_level: manifest.as_ref().map(|m| m.ground_level),
        terrain: manifest.as_ref().map(|m| m.terrain),
        disable_height_limit: manifest.as_ref().map(|m| m.disable_height_limit),
        aws_only_elevation: manifest.as_ref().map(|m| m.aws_only_elevation),
        world_border: manifest.is_some_and(|m| m.world_border),
        map_item: None,
        origin_lat: manifest.as_ref().map(|m| m.origin_lat),
        knee_m: manifest
            .as_ref()
            .and_then(|m| m.elevation.as_ref()?.soft_top.as_ref().map(|t| t.knee_m)),
        revision: manifest.as_ref().map(|m| m.next_area_id).unwrap_or(0),
    }
}

/// Chunks of the selected area that already exist in the One World.
#[tauri::command(async)]
fn gui_one_world_overlap(
    save_path: String,
    world_name: String,
    bbox_text: String,
) -> Result<u64, String> {
    let world_path = one_world_dir(&save_path, &world_name);
    let Some(manifest) = crate::one_world::Manifest::load(&world_path)? else {
        return Ok(0);
    };
    let bbox = LLBBox::from_str(&bbox_text)?;
    let (rect, _) = crate::projection::snap_bbox_to_chunks(&manifest.projection(), &bbox)?;
    Ok(crate::one_world::existing_chunks(&world_path, &rect))
}

/// Map overlays plus the frame the teleport menu projects with.
#[derive(serde::Serialize)]
struct OneWorldOverlays {
    origin_lat: f64,
    origin_lon: f64,
    scale: f64,
    areas: Vec<WorldMapData>,
}

#[tauri::command(async)]
fn gui_get_one_world_overlays(world_path: String) -> Result<Option<OneWorldOverlays>, String> {
    let world_dir = PathBuf::from(world_path.trim());
    let Some(manifest) = crate::one_world::Manifest::load(&world_dir)? else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(manifest.areas.len());
    for area in &manifest.areas {
        let image_base64 = match area
            .preview
            .as_deref()
            .and_then(|rel| crate::one_world::safe_preview_path(&world_dir, rel))
        {
            Some(path) => match fs::read(path) {
                Ok(bytes) => format!(
                    "data:image/png;base64,{}",
                    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes)
                ),
                Err(_) => String::new(),
            },
            None => String::new(),
        };
        out.push(WorldMapData {
            image_base64,
            min_lat: area.min_lat,
            max_lat: area.max_lat,
            min_lon: area.min_lon,
            max_lon: area.max_lon,
            min_mc_x: area.min_x,
            max_mc_x: area.max_x,
            min_mc_z: area.min_z,
            max_mc_z: area.max_z,
            turn: 0.0,
        });
    }
    Ok(Some(OneWorldOverlays {
        origin_lat: manifest.origin_lat,
        origin_lon: manifest.origin_lon,
        scale: manifest.scale,
        areas: out,
    }))
}

/// How a job in pieces would cut the selection, with its estimates: the line `--plan-units`
/// prints, from the same plan the job runs. Reads the world, writes nothing.
#[tauri::command(async)]
fn gui_plan_job(
    save_path: String,
    world_name: String,
    bbox_text: String,
    world_scale: f64,
    flags: Vec<String>,
) -> Result<serde_json::Value, String> {
    let mut args = window_flag_args(&flags, true, "java", false)?;
    if !args.units.coordinates() {
        return Err("Only a job built in pieces has a plan.".to_string());
    }
    crate::args::validate_scale(world_scale)?;
    args.scale = world_scale;
    let size = args
        .units
        .unit_regions
        .unwrap_or(crate::args::UnitSize::N(crate::scale::DEFAULT_UNIT_REGIONS));
    let world_dir = one_world_dir(&save_path, &world_name);
    let bbox = LLBBox::from_str(&bbox_text)?;
    let mut line = crate::work_units::plan_line(&world_dir, &bbox, &args, size)?;
    let proj = crate::one_world::frame_for(&world_dir, &bbox, &args)?;
    // With an outline, the pieces it leaves out too, for the map to grey: the same plan
    // without it, less the pieces the outline touches.
    let mask = args.units.plan_mask.take();
    let all = crate::work_units::plan_in(&world_dir, &proj, &bbox, &args, size)?;
    // Pieces around the job still within 5% stretch, drawn faint: room to grow later. Auto
    // sizes show the job's largest piece.
    let n = match size {
        crate::args::UnitSize::N(n) => n,
        crate::args::UnitSize::Auto => all.units.iter().map(|u| u.size).max().unwrap_or(1),
    };
    line["room"] = crate::work_units::room(&proj, &all.rect, n, 0.05, 400)
        .iter()
        .map(|b| b.arg())
        .collect();
    if let Some(path) = mask {
        let mask = crate::work_units::Mask::load(&path, &proj, &all.rect)?;
        line["excluded"] = all
            .units
            .iter()
            .filter(|u| !mask.touches(&u.rect))
            .map(|u| u.bbox.arg())
            .collect();
    }
    Ok(line)
}

/// An outline picked on the map, as the file `--plan-mask` reads: a new file in the temp
/// folder (the same outline again keeps its file), read back the way the job reads it.
#[tauri::command(async)]
fn gui_write_plan_mask(geojson: String) -> Result<String, String> {
    use std::hash::Hasher;
    let mut h = fnv::FnvHasher::default();
    h.write(geojson.as_bytes());
    let hash = h.finish();
    static LAST: std::sync::Mutex<Option<(PathBuf, u64)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((path, _)) = last.as_ref().filter(|(p, h)| *h == hash && p.is_file()) {
        return Ok(path.display().to_string());
    }
    let path = unguessable_temp("arnis-plan-mask-", ".geojson");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let written = file.write_all(geojson.as_bytes());
    drop(file);
    if let Err(e) = written
        .map_err(|e| format!("{}: {e}", path.display()))
        .and_then(|_| crate::work_units::Mask::read(&path))
    {
        let _ = fs::remove_file(&path);
        return Err(e);
    }
    // The outline it replaces is read by nothing any more: a job loads its mask as it starts.
    if let Some((old, _)) = last.replace((path.clone(), hash)) {
        let _ = fs::remove_file(old);
    }
    Ok(path.display().to_string())
}

/// Removes the outlines [`gui_write_plan_mask`] left in `dir` older than `max_age`.
fn remove_old_plan_masks(dir: &Path, max_age: std::time::Duration) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > max_age));
        if old && name.starts_with("arnis-plan-mask-") && name.ends_with(".geojson") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Reveals a file or folder in the system file explorer.
/// On Windows, opens files with the default application (e.g. .mcworld with Minecraft
/// Bedrock), except OneDrive paths which are revealed in Explorer to avoid the shell's
/// "cannot find" error on unsynced/placeholder files. Directories always open in Explorer.
#[tauri::command]
fn gui_show_in_folder(path: String) -> Result<(), String> {
    show_in_file_manager(&path, false)
}

/// Shows `path` in the system file manager. With `select`, Windows opens the folder holding
/// it with it highlighted, as Finder and Linux file managers always do; without, it opens a
/// folder in place and a file with its app, a .mcworld with Minecraft.
#[cfg_attr(not(target_os = "windows"), allow(unused_variables))]
fn show_in_file_manager(path: &str, select: bool) -> Result<(), String> {
    let path = path.to_string();
    #[cfg(target_os = "windows")]
    {
        // Explorer opens a file with its default app (e.g. .mcworld with Minecraft Bedrock) and a
        // folder in place; no shell reads the path, so `&` in a world name stays a character.
        use std::os::windows::process::CommandExt;
        let mut explorer = std::process::Command::new("explorer");
        // OneDrive files can be cloud placeholders / mid-sync that cannot be launched
        // ("Windows cannot find <path>"), so reveal-and-highlight instead of opening.
        if select || path.to_lowercase().contains("onedrive") {
            explorer.arg("/select,");
        }
        explorer
            // Quoted by hand: Rust quotes only for spaces, and explorer splits a bare path
            // at its commas. No Windows path holds a quote.
            .raw_arg(format!("\"{}\"", path.replace('"', "")))
            .spawn()
            .map_err(|e| format!("Failed to open explorer: {}", e))?;
    }

    #[cfg(target_os = "macos")]
    {
        // On macOS, just reveal in Finder
        std::process::Command::new("open")
            .args(["-R", &path])
            .spawn()
            .map_err(|e| format!("Failed to open Finder: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        // On Linux, just show in file manager
        let path_parent = std::path::Path::new(&path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| path.clone());

        // Try nautilus with select first, then fall back to xdg-open on parent
        if std::process::Command::new("nautilus")
            .args(["--select", &path])
            .spawn()
            .is_err()
        {
            let _ = std::process::Command::new("xdg-open")
                .arg(&path_parent)
                .spawn();
        }
    }

    Ok(())
}

/// What the settings row shows after a precompute: one line and its tooltip.
///
/// `built` is what the row's colour means. Green is "there are facades here
/// now", so a run that was cancelled and a run that found nothing both come
/// back plain rather than as a success or as a failure: neither is something
/// the user did wrong, and neither left a facade behind.
#[derive(serde::Serialize)]
struct PrecomputeOutcome {
    summary: String,
    detail: String,
    built: bool,
}

/// Set by [`gui_cancel_precompute`] and read by the running pipeline.
///
/// One flag for the process, because [`BUSY`] already allows only one
/// precompute at a time. It is cleared when a precompute starts, so a cancel
/// left over from the previous one cannot stop the next before it begins.
static PRECOMPUTE_CANCEL: std::sync::OnceLock<Arc<std::sync::atomic::AtomicBool>> =
    std::sync::OnceLock::new();

fn precompute_cancel() -> &'static Arc<std::sync::atomic::AtomicBool> {
    PRECOMPUTE_CANCEL.get_or_init(|| Arc::new(std::sync::atomic::AtomicBool::new(false)))
}

/// Fetches the Mapillary imagery for the selected box and runs the whole facade
/// pipeline over it, so the walls are in the cache before any world asks.
///
/// Returns the line the settings row shows, `Ok` or `Err` alike: what came back
/// is what the user reads, because the point of the button is that pressing it
/// never leaves them wondering what happened. `Err` is only for a refusal or a
/// failure; a run that was cancelled or found nothing is an `Ok` with `built`
/// false, since neither is something the user did wrong.
#[tauri::command]
async fn gui_precompute_facades(
    bbox_text: String,
    mapillary_token: String,
) -> Result<PrecomputeOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || precompute_facades(&bbox_text, &mapillary_token))
        .await
        .map_err(|e| format!("Precompute task failed: {e}"))?
}

fn precompute_facades(bbox_text: &str, token: &str) -> Result<PrecomputeOutcome, String> {
    use crate::mapillary::{bbox_area_m2, PRECOMPUTE_MAX_AREA_M2};

    if crate::net::offline_mode() {
        return Err("Turn off Offline Mode to fetch Mapillary imagery.".into());
    }
    let token = token.trim();
    if token.is_empty() {
        return Err("Add a Mapillary token above: there is nothing to fetch without one.".into());
    }
    let bbox = LLBBox::from_str(bbox_text.trim())
        .map_err(|_| "Select an area on the map first.".to_string())?;

    // Before the slot, so a box that will be refused does not first make the
    // Generate button unavailable for as long as it takes to say so.
    let area = bbox_area_m2(bbox);
    if area > PRECOMPUTE_MAX_AREA_M2 {
        // The row is one line of the settings panel, so a refusal says what is
        // wrong there and puts the reason behind it after a blank line, which
        // the front end hangs on the row as its tooltip.
        return Err(format!(
            "This area is {:.2} km², over the {:.2} km² limit.\n\n\
             What the pipeline costs follows the ground the box covers: 0.034 km² of Munich \
             took under twenty minutes and 470 MB from cold, which puts this limit at the \
             better part of an hour already. Precompute a large area in pieces instead; the \
             cache keeps every wall each piece builds, and no piece redoes another's.",
            area / 1e6,
            PRECOMPUTE_MAX_AREA_M2 / 1e6,
        ));
    }

    let _slot = BusySlot::acquire(BUSY_PRECOMPUTE)?;
    let cancel = precompute_cancel();
    cancel.store(false, std::sync::atomic::Ordering::Release);

    match crate::mapillary::precompute(bbox, token, Arc::clone(cancel)) {
        Ok(report) => Ok(PrecomputeOutcome {
            summary: report.summary(),
            detail: report.detail(),
            built: report.walls > 0,
        }),
        // Not an error: the user asked for it. The pipeline stops between
        // stages, and the walls it had already finished are written per wall as
        // they are built rather than at the end, so they are kept and the next
        // precompute over this area starts from them.
        Err(e) if e == "cancelled" => Ok(PrecomputeOutcome {
            summary: "Precompute cancelled. The walls it had already built are cached.".to_string(),
            detail: format!(
                "Cancelling waits for the stage in flight, so the run may have gone on for some \
                 minutes after the button. Press Precompute again to carry on from what is in {}.",
                crate::mapillary::facade_cache_dir().display()
            ),
            built: false,
        }),
        // A refused token, an Overpass outage, a download that never arrived:
        // the pipeline's own words, said whole rather than summarised, because
        // they are the only thing that says which of those it was. The prefix
        // is here so the row is not a bare technical sentence with no subject.
        Err(e) => Err(format!("Precompute failed: {e}")),
    }
}

/// Asks a running precompute to stop.
///
/// It stops at the next stage boundary or the next wall, not immediately: the
/// imagery search and the registration stage are each one call and neither is
/// interruptible, so a cancel during the long middle of a cold run is noticed
/// when that stage ends. Idempotent, and harmless when nothing is running.
#[tauri::command]
fn gui_cancel_precompute() {
    precompute_cancel().store(true, std::sync::atomic::Ordering::Release);
}

/// What owns the process: nothing, a generation, or a facade precompute.
///
/// Set while a generation owns the process. The world floor, terrain floor and filler-chunk
/// base are process globals read from deep inside the block writers, and the terrain floor
/// is derived from the bbox's own elevation, so a second run would retune all three under the
/// first one's feet. The progress channel and world path are shared besides.
///
/// One value rather than a flag per job, because two atomics can be taken by
/// two callers at once. The precompute has to exclude a generation for a reason
/// of its own: `pipeline::run` clears the Mapillary attribution store on entry,
/// so a precompute started beside a generation would take the credits of the
/// world being built with it.
static BUSY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(BUSY_IDLE);
const BUSY_IDLE: u8 = 0;
const BUSY_GENERATION: u8 = 1;
const BUSY_PRECOMPUTE: u8 = 2;
const BUSY_CLEAR: u8 = 3;
const BUSY_BAKE: u8 = 4;

/// Owns [`BUSY`] for the length of one job and clears it on drop, including
/// on the early-return paths before the worker is spawned.
#[derive(Debug)]
struct BusySlot;

impl BusySlot {
    /// `Err` naming the holder when something else already owns the process.
    fn acquire(job: u8) -> Result<Self, String> {
        use std::sync::atomic::Ordering;
        match BUSY.compare_exchange(BUSY_IDLE, job, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(Self),
            // Short on purpose: `emit_gui_error` cuts a message at 35
            // characters, and a sentence that ends mid-word says less than a
            // short one that finishes.
            Err(BUSY_PRECOMPUTE) => Err("A precompute is running.".to_string()),
            Err(BUSY_CLEAR) => Err("The caches are being cleared.".to_string()),
            Err(BUSY_BAKE) => Err("A bake is running.".to_string()),
            Err(_) => Err("A generation is already running.".to_string()),
        }
    }
}

impl Drop for BusySlot {
    fn drop(&mut self) {
        BUSY.store(BUSY_IDLE, std::sync::atomic::Ordering::Release);
    }
}

/// The long flag names the window sends (`js/meld-features.js`). Anything else in `flags` is
/// refused: the pieces repeat `flags` verbatim, so a flag the parent ignores would reach them.
const WINDOW_FLAGS: &[&str] = &[
    "one-world-workers",
    "only-pieces",
    "unit-regions",
    "snap-regions",
    "margin-regions",
    "piece-order",
    "skip-built",
    "skip-cells",
    "stitch-map",
    "plan-mask",
    "threads",
    "ram-budget-mb",
    "seed",
    "min-y",
    "max-y",
    "road-detail",
    "surface-patches",
    "no-buildings",
    "props",
    "rocks",
    "rock-density",
    "bushes",
    "bush-density",
    "tree-realm",
    "tree-pack-dir",
    "tree-pack-mode",
    "cave-style",
    "cave-ores",
    "river-bed",
    "water-detail",
    "climate-mode",
    "origin",
    "world-border",
    "region-format",
    "blinear-level",
    "osm-pbf",
    "osm-pbf-url",
    "osm-tiles-url",
    "overpass-url",
    "offline",
    "prewarm",
];

/// `flags` as the window may send them: `--name` or `--name=value`, the name one of
/// [`WINDOW_FLAGS`] (all of them `--capabilities` flags).
fn check_window_flags(flags: &[String]) -> Result<(), String> {
    for flag in flags {
        let name = flag.strip_prefix("--").and_then(|f| f.split('=').next());
        if !name.is_some_and(|n| WINDOW_FLAGS.contains(&n)) {
            return Err(format!("{flag}: not a setting the window can pass."));
        }
    }
    Ok(())
}

/// The "Meld features" settings, parsed by the CLI's own parser so the window accepts exactly
/// what the flags accept, and checked the way `validate_args` checks them: the window never
/// runs it. No flags is the stock run.
fn window_flag_args(
    flags: &[String],
    one_world: bool,
    world_format: &str,
    is_new_world: bool,
) -> Result<Args, String> {
    use clap::Parser;
    check_window_flags(flags)?;
    let mut extra =
        Args::try_parse_from(std::iter::once("arnis").chain(flags.iter().map(String::as_str)))
            .map_err(|e| {
                let text = e.to_string();
                let line = text.lines().next().unwrap_or_default();
                line.trim_start_matches("error: ").to_string()
            })?;
    // The CLI also reads these from the environment; the window passes them only as flags.
    let sent = |name: &str| flags.iter().any(|f| f.split('=').next() == Some(name));
    if !sent("--offline") {
        extra.offline = false;
    }
    if !sent("--overpass-url") {
        extra.overpass_url.clear();
    }
    // Pieces are a One World feature; anywhere else the fields are inert.
    if !one_world {
        extra.units = Default::default();
    }
    extra.one_world = one_world;
    extra.bedrock = world_format == "bedrock";
    extra.luanti = world_format.starts_with("luanti");
    extra.hytale = world_format == "hytale";
    if extra.units.only_pieces.is_some() && !extra.units.coordinates() {
        return Err("Retrying pieces only applies to a job built in pieces.".to_string());
    }
    if extra.min_y.is_some() || extra.max_y.is_some() {
        if !(is_new_world || extra.prewarm) || !extra.java() {
            return Err("Lowest and highest Y only apply to a new Java world.".to_string());
        }
        extra.disable_height_limit = true;
    }
    crate::y_bounds::check(&extra)?;
    crate::output_args::validate(&extra)?;
    Ok(extra)
}

/// Check the assembled settings of a run. A download plan, archive bake or
/// cache warm-up has no need for the custom tree folder.
fn validate_run_settings(args: &Args) -> Result<(), String> {
    crate::args::validate_ground_level(args, "Ground Level")?;
    if !args.prewarm && !args.legacy_trees && args.body.is_earth() {
        crate::args::validate_tree_pack_dir(args, "Custom Tree Folder")?;
    }
    Ok(())
}

/// `flags` as a job keeps them for a later Resume or Rebuild: without paths, and servers
/// without credentials or query.
fn job_settings(flags: &[String]) -> Vec<String> {
    flags
        .iter()
        .filter_map(|f| crate::scale::kept_option(f))
        .collect()
}

/// The command line a job's pieces repeat. A piece is a run of this executable, and the window
/// was started without a command line, so it is rebuilt from the settings: the window's own
/// fields, then `flags`. `--bbox`, the spawn and the per-process knobs are the coordinator's
/// to set per piece.
/// `argv` with `--christmas` as the window was set, so the job settles auto itself.
fn with_season_choice(
    argv: Vec<std::ffi::OsString>,
    chosen: ChristmasMode,
) -> Vec<std::ffi::OsString> {
    argv.into_iter()
        .map(|a| {
            if a.to_string_lossy().starts_with("--christmas=") {
                format!("--christmas={}", chosen.name()).into()
            } else {
                a
            }
        })
        .collect()
}

fn piece_argv(args: &Args, world_path: &Path, flags: &[String]) -> Vec<std::ffi::OsString> {
    use clap::ValueEnum;
    fn name<T: ValueEnum>(v: &T) -> String {
        v.to_possible_value()
            .map(|p| p.get_name().to_string())
            .unwrap_or_default()
    }
    let mut out: Vec<std::ffi::OsString> = vec!["--one-world".into()];
    // One token each: a world named like a flag must stay a value.
    let joined = |flag: &str, value: &std::ffi::OsStr| {
        let mut token = std::ffi::OsString::from(format!("{flag}="));
        token.push(value);
        token
    };
    if let (Some(dir), Some(world)) = (world_path.parent(), world_path.file_name()) {
        out.push(joined("--output-dir", dir.as_os_str()));
        out.push(joined("--world-name", world));
    }
    let mut values = vec![
        format!("--downloader={}", args.downloader),
        format!("--scale={}", args.scale),
        format!("--height-multiplier={}", args.height_multiplier),
        format!("--body={}", name(&args.body)),
        format!("--projection={}", args.projection),
        format!("--ground-level={}", args.ground_level),
        format!("--mode={}", name(&args.mode)),
        format!("--post-apocalyptic={}", args.post_apocalyptic),
        format!("--winter={}", args.winter),
        format!("--christmas={}", args.christmas.name()),
        format!("--interior={}", args.interior),
        format!("--fields={}", name(&args.fields)),
        format!("--max-tree-size={}", name(&args.max_tree_size)),
        format!("--canopy-height={}", args.canopy_height),
        format!("--overture={}", args.overture),
        format!("--overture-source={}", name(&args.overture_source)),
        format!("--rotation={}", args.rotation),
        format!("--map-item={}", args.map_item),
        format!("--gamemode={}", name(&args.gamemode)),
        format!("--world-time={}", args.world_time),
        format!("--world-type={}", name(&args.world_type)),
        format!("--mob-spawning={}", name(&args.mob_spawning)),
        format!("--signage={}", name(&args.signage)),
        format!(
            "--mapillary-facade-mode={}",
            name(&args.mapillary_facade_mode)
        ),
        format!("--facade-detail={}", name(&args.facade_detail)),
        format!("--facade-px={}", args.facade_px),
    ];
    let switches = [
        ("--fillground", args.fillground),
        ("--caves", args.caves),
        ("--legacy-trees", args.legacy_trees),
        ("--no-3d", !args.use_3d),
        ("--debug", args.debug),
        ("--vanilla-height", args.vanilla_height),
        ("--disable-height-limit", args.disable_height_limit),
        ("--aws-only-elevation", args.aws_only_elevation),
        ("--bake-lighting", args.bake_lighting),
        ("--voxy-lod", args.voxy_lod),
        ("--dh-lod", args.dh_lod),
        ("--map-preview", args.map_preview),
        ("--building-facades", args.building_facades),
        ("--body-gravity", args.body_gravity),
        ("--traffic-lights", args.traffic_lights),
        ("--discoveries", args.discoveries),
        ("--pause-menu", args.pause_menu),
        ("--zombie-outbreak", args.zombie_outbreak),
        ("--disasters", args.disasters),
        ("--moving-vehicles", args.moving_vehicles),
        ("--police-chase", args.police_chase),
        ("--pedestrians", args.pedestrians),
        ("--rides", args.rides),
    ];
    values.extend(switches.iter().filter(|f| f.1).map(|f| f.0.to_string()));
    // Only when on, so a job started before the setting resumes without a changed one.
    if args.flood_level > 0.0 {
        values.push(format!("--flood-level={}", args.flood_level));
    }
    if let Some(t) = args.timeout {
        values.push(format!("--timeout={}", t.as_secs()));
    }
    if args.lidar {
        values.extend([
            "--lidar=true".to_string(),
            format!("--garden-detail={}", args.garden_detail),
            format!("--measured-trees={}", args.measured_trees),
            format!("--measured-heights={}", args.measured_heights),
            format!("--measured-roofs={}", args.measured_roofs),
            format!("--lidar-max-mb={}", args.lidar_max_mb),
        ]);
    }
    // Without a token a piece refuses the facades it is asked for; the window builds without.
    if let Some(on) = args.mapillary_facades {
        let on = on && args.mapillary_api_token().is_some();
        values.push(format!("--mapillary-facades={on}"));
    }
    // The Mapillary token is not here: the coordinator hands it to each piece in its
    // environment, where other processes cannot read it off the command line.
    out.extend(
        values
            .into_iter()
            .chain(flags.iter().cloned())
            .map(Into::into),
    );
    out
}

fn cache_root() -> PathBuf {
    crate::elevation::cache::user_cache_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// The Local Archive folder an empty field means.
#[tauri::command]
fn gui_default_archive_folder() -> String {
    crate::arnis_tiles::default_folder(&cache_root())
        .display()
        .to_string()
}

/// The archive folder a Local Archive field names; empty is the default.
fn archive_folder(folder: &str) -> Result<PathBuf, String> {
    let folder = folder.trim();
    let path = if folder.is_empty() {
        crate::arnis_tiles::default_folder(&cache_root())
    } else {
        crate::overture::pmtiles::local_path(folder)
            .ok_or_else(|| format!("{folder} is not a folder on this computer."))?
    };
    // arnis-tiles runs in a folder of its own, where a relative path is another place.
    std::path::absolute(&path).map_err(|e| format!("{}: {e}", path.display()))
}

/// The Download Plan panel: what a run of the selection with these settings reads, and how
/// much of it the caches already hold. Reads the disk only.
#[tauri::command(async)]
fn gui_data_plan(
    bbox_text: String,
    sources: PreviewSources,
    rotation_angle: f64,
    align_to_streets: bool,
    flags: Vec<String>,
) -> Result<crate::data_plan::DataPlan, String> {
    let bbox = LLBBox::from_str(&bbox_text)?;
    let mut args = sources.args(bbox, rotation_angle, align_to_streets, &flags)?;
    // A turned run reads the turned area; Align's turn is the one its preview measured.
    if map_transformation::align::measures_before_fetch(&args) {
        args.rotation =
            map_transformation::align::measured(&args, &bbox).map_or(0.0, |d| d.rotation);
    }
    let fetched = TurnedArea::for_run(&args, &bbox)
        .ok()
        .flatten()
        .map_or(bbox, |turned| turned.data_bbox);
    Ok(crate::data_plan::plan(&cache_root(), &args, fetched))
}

/// arnis-tiles' own index cache and scratch.
fn arnis_tiles_state() -> PathBuf {
    cache_root().join("arnis").join("arnis-tiles")
}

fn arnis_tiles_exe() -> Result<PathBuf, String> {
    crate::arnis_tiles::locate().ok_or_else(|| {
        format!(
            "arnis-tiles not found; get it from {}",
            crate::arnis_tiles::HOME
        )
    })
}

/// One extract of the Prepare Countries list.
#[derive(serde::Serialize)]
struct PrepareRow {
    #[serde(flatten)]
    extract: crate::arnis_tiles::Extract,
    /// The folder already holds its archive.
    baked: bool,
    /// Its archive: on disk once baked, else estimated from the download.
    archive_bytes: u64,
}

#[derive(serde::Serialize)]
struct PreparePlan {
    extracts: Vec<PrepareRow>,
    total_bytes: u64,
    uncovered_points: u64,
    /// The folder the archives go to, and the free space on its disk.
    folder: String,
    free_bytes: Option<u64>,
    /// The most a bake of the extracts not yet baked holds on disk at once.
    peak_bytes: u64,
}

/// Prepare Countries: the Geofabrik extracts covering the selection (`arnis-tiles prepare
/// --dry-run`), each marked baked when the folder already holds its archive, with the sizes
/// of what a bake downloads and leaves.
#[tauri::command(async)]
fn gui_prepare_plan(bbox_text: String, folder: String) -> Result<PreparePlan, String> {
    let bbox = LLBBox::from_str(&bbox_text)?;
    let folder = archive_folder(&folder)?;
    let exe = arnis_tiles_exe()?;
    let plan = crate::arnis_tiles::dry_run(&exe, &arnis_tiles_state(), &bbox)?;
    let archives = crate::osm_tiles::local_coverage(&folder, &bbox)
        .map(|c| c.archives)
        .unwrap_or_default();
    let on_disk = |id: &str| archives.iter().find(|a| a.name == id);
    let todo: Vec<u64> = plan
        .extracts
        .iter()
        .filter(|e| on_disk(&e.id).is_none())
        .map(|e| e.bytes)
        .collect();
    Ok(PreparePlan {
        extracts: plan
            .extracts
            .into_iter()
            .map(|e| {
                let baked = on_disk(&e.id);
                PrepareRow {
                    baked: baked.is_some(),
                    archive_bytes: baked
                        .and_then(|a| a.bytes)
                        .unwrap_or_else(|| crate::data_plan::archive_bytes(e.bytes)),
                    extract: e,
                }
            })
            .collect(),
        total_bytes: plan.total_bytes,
        uncovered_points: plan.uncovered_points,
        free_bytes: crate::data_plan::free_bytes(&folder),
        folder: folder.display().to_string(),
        peak_bytes: crate::data_plan::archive_peak_bytes(&todo),
    })
}

/// Set by Stop: ends a country bake.
static BAKE_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Download & Bake: `arnis-tiles prepare` for the selection into the folder, on the threads a
/// generation would get (`flags`), with its progress on the main bar. `Ok(false)` when stopped.
#[tauri::command(async)]
fn gui_bake_archive(bbox_text: String, folder: String, flags: Vec<String>) -> Result<bool, String> {
    let args = window_flag_args(&flags, false, "java", false)?;
    let cores = crate::transfer::cores();
    let threads = args.thread_count().unwrap_or(cores * 9 / 10).max(1);
    let bbox = LLBBox::from_str(&bbox_text)?;
    let folder = archive_folder(&folder)?;
    let exe = arnis_tiles_exe()?;
    let _slot = BusySlot::acquire(BUSY_BAKE)?;
    BAKE_CANCEL.store(false, std::sync::atomic::Ordering::Release);
    progress::reset_progress_floor();
    progress::emit_gui_progress_update(0.0, "Choosing the extracts to bake...");
    let result = crate::arnis_tiles::dry_run(&exe, &arnis_tiles_state(), &bbox).and_then(|plan| {
        crate::arnis_tiles::bake(
            &exe,
            &arnis_tiles_state(),
            &folder,
            &bbox,
            &plan.extracts,
            0.0,
            threads,
            &BAKE_CANCEL,
            &mut |pct, msg, t| progress::emit_gui_transfer(pct, msg, t),
        )
    });
    match &result {
        Ok(true) => progress::emit_gui_progress_update(100.0, "Done! The local archive is ready."),
        Ok(false) => progress::emit_gui_progress_update(
            progress::MESSAGE_ONLY,
            "Bake stopped. Finished countries are kept; nothing half written was left.",
        ),
        Err(e) => progress::emit_gui_error(e),
    }
    result
}

/// Stops a running bake. Harmless when nothing runs.
#[tauri::command]
fn gui_cancel_bake() {
    BAKE_CANCEL.store(true, std::sync::atomic::Ordering::Release);
}

/// What a prewarm says when not everything reached the cache, as the CLI does.
fn uncached_error(uncached: &[String]) -> Option<String> {
    (!uncached.is_empty()).then(|| {
        format!(
            "Not cached: {}. An Offline Mode run would stop on these.",
            uncached.join(", ")
        )
    })
}

/// Shows a finished world in the file manager, highlighted in the folder that holds it, as
/// Settings > Application asks. A world the run already showed there is not shown twice.
fn reveal_finished_world(path: &Path, already_shown: bool) {
    if already_shown {
        return;
    }
    let Some(path) = path.to_str() else {
        eprintln!("Warning: the world folder is not opened, its path is not valid text");
        return;
    };
    if let Err(e) = show_in_file_manager(path, true) {
        eprintln!("Warning: the world folder could not be opened: {e}");
    }
}

/// Whether the run itself already showed `path` in the file manager
/// (`data_processing::reveals_on_its_own`). On Windows its .mcworld was opened with Minecraft
/// instead, so the file manager has not shown it yet.
fn shown_by_run(path: &Path, format: WorldFormat) -> bool {
    data_processing::reveals_on_its_own(path, format)
        && !(cfg!(target_os = "windows") && format == WorldFormat::BedrockMcWorld)
}

/// The end of a `--prewarm` run: the caches are filled and no world is kept.
fn prewarmed(args: &Args, bbox: LLBBox) -> Result<(), String> {
    if let Some(msg) = uncached_error(&crate::net::uncached()) {
        progress::emit_gui_error(&msg);
        return Err(msg);
    }
    crate::data_plan::refresh(&cache_root(), args, bbox);
    emit_gui_progress_update(100.0, "Done! Inputs for this area are cached.");
    println!(
        "{}",
        "Done! Inputs for this area are cached; no world was written."
            .green()
            .bold()
    );
    Ok(())
}

/// Offline Mode stops a run the caches could not serve, naming what they lacked, rather than
/// build flat or empty ground there.
fn offline_complete() -> Result<(), String> {
    let missing = crate::net::offline_misses();
    if !crate::net::offline() || missing.is_empty() {
        return Ok(());
    }
    let what: Vec<String> = missing.into_iter().map(|(what, _)| what).collect();
    let msg = format!(
        "Offline Mode: not downloaded yet: {}. Turn it off to fetch the area first.",
        what.join(", ")
    );
    progress::emit_gui_error(&msg);
    Err(msg)
}

/// Pause holds a job's queue: the running pieces finish, none starts until Resume.
#[tauri::command]
fn gui_pause_generation(paused: bool) {
    crate::scale::PAUSE.store(paused, std::sync::atomic::Ordering::Release);
}

/// Stop: a job kills its running pieces and keeps the finished ones, so starting the same
/// area again resumes it.
#[tauri::command]
fn gui_stop_generation() {
    crate::scale::STOP.store(true, std::sync::atomic::Ordering::Release);
}

/// A cell action on the running job (`hold`, `resume`, `front`, `cancel`, `retry`, `skip`,
/// `include`) for the cells given by plan index; an error when no job runs.
#[tauri::command]
fn gui_cells_control(
    action: String,
    cells: Vec<u32>,
) -> Result<crate::scale::CellsControlResult, String> {
    crate::scale::control(&action, &cells)
}

/// Deletes the region files of the given cells (plan indexes) of `job` and takes them out of the
/// manifest; refused while a job, live mode or Minecraft has the world.
#[tauri::command(async)]
fn gui_cells_remove(
    world_path: String,
    cells: Vec<u32>,
    job: String,
    redraw_lods: Option<bool>,
) -> Result<crate::one_world::RemoveReport, String> {
    let world = PathBuf::from(world_path);
    if live_plays(&world) {
        return Err("Live mode is playing this world. Stop it first.".to_string());
    }
    crate::one_world::remove_cells(&world, &job, &cells, redraw_lods.unwrap_or(false))
}

/// Projects: bakes light into a One World's older areas and builds its LOD caches, as the
/// settings ask, without generating anything. One line per part.
#[tauri::command(async)]
fn gui_one_world_upkeep(
    world_path: String,
    light: bool,
    voxy: bool,
    dh: bool,
) -> Result<Vec<String>, String> {
    let world = PathBuf::from(world_path);
    if live_plays(&world) {
        return Err("Live mode is playing this world. Stop it first.".to_string());
    }
    if crate::scale::runs_on(&world) {
        return Err("A job is building this world; stop it first.".to_string());
    }
    let _lock = crate::world_utils::SessionLock::acquire(&world).map_err(|_| {
        "The world is in use (open in Minecraft, or another run writes it); close it first."
            .to_string()
    })?;
    if crate::one_world::Manifest::load(&world)?.is_none() {
        return Err("Not a One World.".to_string());
    }
    let upkeep = crate::one_world::Upkeep { light, voxy, dh };
    let lines = crate::one_world::upkeep(&world, upkeep, false);
    let failed = lines.iter().any(Result::is_err);
    let text: Vec<String> = lines.into_iter().map(|l| l.unwrap_or_else(|e| e)).collect();
    // On a failure the row still shows what finished, not only the error.
    if failed {
        return Err(text.join(" "));
    }
    Ok(text)
}

// Everything before the `spawn` below - the spawn point written into level.dat -
// runs synchronously in this call, and a plain
// `#[tauri::command]` would run all of it on the main thread with the window
// stalled behind it. `(async)` puts it on the async runtime instead, so the GUI
// stays live from the click until the first progress event.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)]
fn gui_start_generation(
    bbox_text: String,
    selected_world: String,
    bedrock_save_path: String,
    luanti_save_path: String,
    hytale_save_path: String,
    world_scale: f64,
    height_multiplier: f64,
    // Metres; missing reads as off.
    flood_level: Option<f64>,
    ground_level: i32,
    generation_mode: String,
    winter_enabled: bool,
    // Auto, on or off; missing reads as auto.
    christmas: Option<String>,
    post_apocalyptic_enabled: bool,
    interior_enabled: bool,
    fillground_enabled: bool,
    caves_enabled: bool,
    legacy_trees_enabled: bool,
    max_tree_size: String,
    field_preset: String,
    canopy_height_enabled: bool,
    lidar_enabled: bool,
    garden_detail_enabled: bool,
    measured_trees_enabled: bool,
    measured_heights_enabled: bool,
    measured_roofs_enabled: bool,
    lidar_max_mb: u32,
    overture_enabled: bool,
    use_3d_enabled: bool,
    disable_height_limit: bool,
    aws_only_elevation: bool,
    bake_lighting_enabled: bool,
    voxy_lod_enabled: bool,
    dh_lod_enabled: bool,
    is_new_world: bool,
    spawn_point: Option<(f64, f64)>,
    telemetry_consent: bool,
    world_format: String,
    rotation_angle: f64,
    align_to_streets: bool,
    lowered_streets: bool,
    gamemode: String,
    world_time: i64,
    world_type: String,
    mc_version: String,
    mob_spawning: String,
    map_item: bool,
    signage: String,
    mapillary_token: String,
    facades_enabled: bool,
    facade_mode: String,
    building_facades_enabled: bool,
    facade_detail: String,
    celestial_body_name: String,
    pause_menu: bool,
    discoveries: bool,
    traffic_lights: bool,
    zombie_outbreak: bool,
    disasters: bool,
    moving_vehicles: bool,
    police_chase: bool,
    pedestrians: bool,
    rides: bool,
    body_gravity: bool,
    one_world: bool,
    one_world_name: String,
    // The "Meld features" settings as CLI flags (`--name=value`); none when the switch is off.
    flags: Vec<String>,
    selection_shapes: Option<Vec<Vec<(f64, f64)>>>,
    // Settings > Application; missing reads as off.
    open_folder: Option<bool>,
) -> Result<(), String> {
    use progress::emit_gui_error;
    let open_folder = open_folder.unwrap_or(false);
    use LLBBox;
    let is_new_world = owns_selected_world(is_new_world, one_world, &flags);
    // The street turn is measured once the map is parsed; until then the world is unturned.
    let align_to_streets = align_to_streets && !one_world;
    let rotation_angle = if align_to_streets {
        0.0
    } else {
        rotation_angle
    };

    // Shapes replace the rectangle; the status line holds 35 characters, so details go to the log.
    let shapes = match selection_shapes.filter(|rings| !rings.is_empty()) {
        Some(rings) => match LLShapes::new(rings.into_iter().map(|ring| vec![ring]).collect()) {
            Ok(shapes) => Some(shapes),
            Err(e) => {
                let short = if e.contains("180") {
                    "Areas cross the 180° meridian."
                } else {
                    "The drawn area is not valid."
                };
                let e = format!("The drawn area cannot be used: {e}");
                eprintln!("{e}");
                emit_gui_error(short);
                // The frontend made a new world for this run.
                if is_new_world && java_format(&world_format) {
                    remove_new_java_world(&PathBuf::from(&selected_world));
                }
                return Err(e);
            }
        },
        None => None,
    };
    if shapes.is_some() && one_world {
        let e = "One World needs a rectangle.".to_string();
        emit_gui_error(&e);
        return Err(e);
    }
    // Full precision, so the parse below gives back exactly the shapes' extent.
    let bbox_text = match &shapes {
        Some(s) => {
            let b = s.bbox();
            format!(
                "{},{},{},{}",
                b.min().lat(),
                b.min().lng(),
                b.max().lat(),
                b.max().lng()
            )
        }
        None => bbox_text,
    };

    // A One World is resolved inside the worker, once `Args` exist. Refused rather than
    // dropped: `selected_world` is then the saves folder, which a new-world cleanup deletes.
    if let Err(e) = one_world_request(one_world, &world_format, &celestial_body_name) {
        emit_gui_error(&e);
        return Err(e);
    }
    // A prewarm works in a scratch folder, so live mode cannot be playing its world.
    let prewarm = flags.iter().any(|f| f == "--prewarm");
    if one_world && !prewarm && live_plays(&one_world_dir(&selected_world, &one_world_name)) {
        let e = "Live mode is playing this world. Stop it first.".to_string();
        emit_gui_error(&e);
        return Err(e);
    }

    // Claim the process before touching any shared state. The frontend disables its button
    // for the same reason; this is the authoritative check behind it.
    let generation_slot = match BusySlot::acquire(BUSY_GENERATION) {
        Ok(slot) => slot,
        Err(msg) => {
            emit_gui_error(&msg);
            // The frontend made a new world for this run.
            if is_new_world && java_format(&world_format) {
                remove_new_java_world(&PathBuf::from(&selected_world));
            }
            return Err(msg);
        }
    };

    progress::reset_progress_floor();
    crate::scale::PAUSE.store(false, std::sync::atomic::Ordering::Release);
    crate::scale::STOP.store(false, std::sync::atomic::Ordering::Release);

    let extra = match window_flag_args(&flags, one_world, &world_format, is_new_world) {
        Ok(extra) => extra,
        Err(msg) => {
            emit_gui_error(&msg);
            // The frontend made a new world for this run.
            if is_new_world && java_format(&world_format) {
                remove_new_java_world(&PathBuf::from(&selected_world));
            }
            return Err(msg);
        }
    };
    // Process-wide: Offline Mode and prewarm end with the run, and a run without an Overpass
    // of its own gets Arnis's back.
    let run_net = crate::net::begin_run(extra.offline, extra.prewarm);
    crate::retrieve_data::set_overpass_urls(extra.overpass_url.clone());
    // The global pool was built at startup; a thread count asked for here gets its own.
    let pool = extra
        .thread_count()
        .and_then(|n| rayon::ThreadPoolBuilder::new().num_threads(n).build().ok())
        .map(std::sync::Arc::new);
    crate::data_processing::set_ram_budget_mb(extra.ram_budget_mb.unwrap_or(0));
    crate::net::set_max_requests(
        extra
            .max_downloads
            .map_or(crate::net::MAX_CONCURRENT_REQUESTS, |n| n as usize),
    );
    // Dropped with the slot, so the Discord status leaves "generating" on every way out.
    let presence = crate::discord::Generation::begin();

    // Resolved before validation: off Earth the slider value is ignored, so
    // validating it could reject a run over a scale that never gets used.
    // Substituted here, not just in Args, because the spawn transform and world
    // bounds below must see the same scale.
    let celestial_body = crate::celestial::CelestialBody::from_str_lossy(&celestial_body_name);
    let world_scale = if celestial_body.is_earth() {
        world_scale
    } else {
        celestial_body.world_scale()
    };
    // The GUI builds Args directly and never runs validate_args, so guard the scale here
    // rather than letting it panic deep in the coordinate transform after the fetch.
    if celestial_body.is_earth() {
        if let Err(e) = crate::args::validate_scale(world_scale) {
            emit_gui_error(&e);
            return Err(e);
        }
    }
    if let Err(e) = crate::args::validate_height_multiplier(height_multiplier) {
        emit_gui_error(&e);
        return Err(e);
    }
    // A One World's areas would each flood on their own and meet at different levels.
    let flood_level = if one_world {
        0.0
    } else {
        flood_level.unwrap_or(0.0)
    };
    if let Err(e) = crate::args::validate_flood_level(flood_level) {
        emit_gui_error(&e);
        return Err(e);
    }

    // Store telemetry consent for crash reporting
    telemetry::set_telemetry_consent(telemetry_consent);

    // Send generation click telemetry
    telemetry::send_generation_click();

    // For new Java worlds, set the spawn point in level.dat
    // Only update player position for Java worlds - Bedrock worlds don't have a pre-existing
    // level.dat to modify (the spawn point will be set when the .mcworld is created)
    if is_new_world && java_format(&world_format) {
        let prep_result: Result<(), String> = (|| -> Result<(), String> {
            let llbbox = LLBBox::from_str(&bbox_text)
                .map_err(|e| format!("Failed to parse bounding box: {e}"))?;

            let (transformer, xzbbox) = CoordTransformer::llbbox_to_xzbbox(&llbbox, world_scale)
                .map_err(|e| format!("Failed to create coordinate transformer: {e}"))?;
            let xzbbox = match &shapes {
                Some(s) => xzbbox.with_outline(transformer.transform_shapes(s))?,
                None => xzbbox,
            };

            let (spawn_x, spawn_z) = match spawn_marker(spawn_point, &llbbox, shapes.as_ref()) {
                Some(llpoint) => {
                    let xzpoint = transformer.transform_point(llpoint);
                    (xzpoint.x, xzpoint.z)
                }
                None => xzbbox.default_spawn(),
            };

            let (spawn_x, spawn_z) = map_transformation::rotate::rotate_xz_point(
                spawn_x,
                spawn_z,
                rotation_angle.clamp(-90.0, 90.0),
                &xzbbox,
            );

            set_player_spawn_in_level_dat(&selected_world, spawn_x, spawn_z)
                .map_err(|e| format!("Failed to set spawn point: {e}"))?;

            Ok(())
        })();

        if let Err(error_msg) = prep_result {
            eprintln!("{error_msg}");
            emit_gui_error(&error_msg);
            remove_new_java_world(&PathBuf::from(&selected_world));
            return Err(error_msg);
        }
    }

    tauri::async_runtime::spawn(async move {
        // Held until the worker finishes, on every path, so the globals stay this run's.
        let _generation_slot = generation_slot;
        // Declared after the slot, so it is reset before the next run can set its own.
        let _run_net = run_net;
        let _presence = presence;
        let run_pool = pool.clone();
        let work = move || -> Result<(), String> {
            // Declared first, so it is removed last: after the lock and the cleanup guard.
            let scratch = match extra.prewarm.then(prewarm_scratch).transpose() {
                Ok(scratch) => scratch,
                Err(e) => {
                    emit_gui_error(&e);
                    return Err(e);
                }
            };
            let world_path = run_world_path(
                &selected_world,
                one_world.then_some(one_world_name.as_str()),
                scratch.as_ref().map(|g| g.path.as_path()),
            );
            // No saves folder, no world to read: the name alone would be a path in the
            // working directory.
            if one_world && scratch.is_some() && !selected_world.trim().is_empty() {
                let world = one_world_dir(&selected_world, &one_world_name);
                if let Err(e) = seed_prewarm_world(&world, &world_path) {
                    emit_gui_error(&e);
                    return Err(e);
                }
            }

            // Determine world format from UI selection first (needed for session lock decision)

            let luanti_game = if world_format.starts_with("luanti") {
                Some(crate::luanti_block_map::LuantiGame::Mineclonia)
            } else {
                None
            };

            let world_format = if world_format == "bedrock" {
                WorldFormat::BedrockMcWorld
            } else if world_format.starts_with("luanti") {
                WorldFormat::LuantiWorld
            } else if world_format == "hytale" {
                WorldFormat::HytaleWorld
            } else {
                WorldFormat::JavaAnvil
            };

            // Arm cleanup for freshly created Java worlds. Declared before the
            // SessionLock so the lock's file handle is released first on drop
            // (Windows needs that to remove the parent folder).
            let mut cleanup_guard: Option<NewWorldCleanup> =
                if is_new_world && world_format == WorldFormat::JavaAnvil {
                    Some(NewWorldCleanup::new(world_path.clone()))
                } else {
                    None
                };

            // Resolved up front because the disk space check below needs it
            let bedrock_output_dir = match world_format {
                WorldFormat::BedrockMcWorld => resolve_bedrock_output_dir(&bedrock_save_path),
                _ => PathBuf::new(),
            };
            // Luanti's or Hytale's worlds folder.
            let sandbox_output_dir = match world_format {
                WorldFormat::LuantiWorld => resolve_sandbox_output_dir(
                    &luanti_save_path,
                    "Luanti",
                    crate::world_utils::get_luanti_worlds_directory,
                ),
                WorldFormat::HytaleWorld => resolve_sandbox_output_dir(
                    &hytale_save_path,
                    "Hytale",
                    crate::world_utils::get_hytale_saves_directory,
                ),
                _ => PathBuf::new(),
            };

            // Where the world goes, for the disk space check once the run's options are final.
            let disk_dir = match world_format {
                WorldFormat::JavaAnvil => world_path.clone(),
                WorldFormat::BedrockMcWorld => bedrock_output_dir.clone(),
                WorldFormat::LuantiWorld | WorldFormat::HytaleWorld => sandbox_output_dir.clone(),
            };

            // Acquire session lock for Java worlds only
            // Session lock prevents Minecraft from having the world open during generation
            // Bedrock worlds are generated as .mcworld files and don't need this lock.
            // A One World is locked by `prepare` below; a prewarm writes no world.
            let mut _session_lock: Option<SessionLock> =
                if world_format == WorldFormat::JavaAnvil && !one_world && !extra.prewarm {
                    match SessionLock::acquire(&world_path) {
                        Ok(lock) => Some(lock),
                        Err(e) => {
                            let error_msg = format!("Failed to acquire session lock: {e}");
                            eprintln!("{error_msg}");
                            emit_gui_error(&error_msg);
                            return Err(error_msg);
                        }
                    }
                } else {
                    None
                };

            // Parse the bounding box from the text with proper error handling
            let mut bbox = match LLBBox::from_str(&bbox_text) {
                Ok(bbox) => bbox,
                Err(e) => {
                    let error_msg = format!("Failed to parse bounding box: {e}");
                    eprintln!("{error_msg}");
                    emit_gui_error(&error_msg);
                    return Err(error_msg);
                }
            };

            // The toggle lets the terrain fit extend the build height where the area needs it,
            // in a world this run creates. A world that already exists keeps the height it
            // has, and a One World is sent the height it keeps.
            let existing_java =
                world_format == WorldFormat::JavaAnvil && !is_new_world && !one_world;
            let existing_tall = existing_java && crate::world_utils::has_tall_datapack(&world_path);

            // Create an Args instance with the chosen bounding box
            // Note: path is used for Java-specific features like spawn point update
            let tall_forced = extra.disable_height_limit;
            let mut args: Args = Args {
                bbox: Some(bbox),
                polygon: Vec::new(),
                polygon_file: None,
                export_selection: None,
                shapes,
                file: None,
                save_json_file: None,
                // The localized name only goes into level.dat; the folder stays.
                path: Some(world_path.clone()),
                bedrock: world_format == WorldFormat::BedrockMcWorld,
                luanti: world_format == WorldFormat::LuantiWorld,
                hytale: world_format == WorldFormat::HytaleWorld,
                downloader: "requests".to_string(),
                scale: world_scale,
                height_multiplier,
                flood_level,
                projection: crate::projection::ProjectionKind::Local,
                world_name: None,
                one_world_run: None,
                tall_range: existing_tall
                    .then(|| crate::world_utils::tall_datapack_range(&world_path))
                    .flatten(),
                ground_level,
                mode: crate::args::GenerationMode::from_name(&generation_mode),
                post_apocalyptic: post_apocalyptic_enabled,
                winter: winter_enabled,
                christmas: ChristmasMode::from_str_lossy(christmas.as_deref().unwrap_or_default()),
                legacy_terrain: false,
                interior: interior_enabled,
                fillground: fillground_enabled,
                caves: caves_enabled,
                // The asset pack, biome mix and zone preview are CLI aids; the GUI toggle
                // carves with the defaults and a `cave-pack` folder next to the executable.
                cave_asset_pack: None,
                cave_biomes: None,
                cave_zone_map: None,
                cave_zone_map_step: None,
                legacy_trees: legacy_trees_enabled,
                max_tree_size: crate::trees::tree_library::TreeSize::from_str_lossy(&max_tree_size),
                fields: crate::element_processing::field_texture::FieldPreset::from_str_lossy(
                    &field_preset,
                ),
                canopy_height: canopy_height_enabled,
                lidar: lidar_enabled,
                garden_detail: garden_detail_enabled,
                measured_trees: measured_trees_enabled,
                measured_heights: measured_heights_enabled,
                measured_roofs: measured_roofs_enabled,
                lidar_max_mb,
                overture: overture_enabled,
                // Auto picks whichever transport is cheaper for the area. The
                // two are not bit-identical - tiles quantise coordinates to a
                // 0.4 m lattice and keep the largest ring of a multipolygon the
                // Parquet reader drops entirely - but both differences are far
                // below a block, so the choice is not worth a GUI setting.
                overture_source: crate::args::OvertureSource::Auto,
                no_tile_archive: false,
                use_3d: use_3d_enabled,
                debug: false,
                timeout: Some(std::time::Duration::from_secs(40)),
                spawn_lat: None,
                spawn_lng: None,
                rotation: rotation_angle.clamp(-90.0, 90.0),
                align_to_streets,
                lowered_streets: lowered_streets && !one_world,
                vanilla_height: !existing_tall && (!disable_height_limit || existing_java),
                disable_height_limit: existing_tall || (one_world && disable_height_limit),
                aws_only_elevation,
                benchmark: false,
                bake_lighting: bake_lighting_enabled,
                voxy_lod: voxy_lod_enabled,
                dh_lod: dh_lod_enabled,
                gamemode: crate::args::GameMode::from_str_lossy(&gamemode),
                world_time: world_time.clamp(0, 23999),
                world_type: crate::args::WorldType::from_str_lossy(&world_type),
                // A One World keeps the version it was made for.
                mc_version: if world_format == WorldFormat::JavaAnvil && !one_world {
                    crate::java_version::JavaVersion::from_str_lossy(&mc_version)
                } else {
                    crate::java_version::JavaVersion::default()
                },
                // The frontend sends off wherever the row is greyed, and `apply_body_defaults`
                // and `apply_feature_needs` turn it off again off Earth and beside the
                // Zombie Outbreak and Disasters. Luanti never reads it.
                mob_spawning: crate::args::MobSpawning::from_str_lossy(&mob_spawning),
                map_item,
                // Frontend refuses previews for rotated worlds, skip the work there.
                map_preview: !world_format.is_sandbox(),
                signage: crate::args::SignageLevel::from_str_lossy(&signage),
                // The settings toggle and the token together: the toggle is what
                // the user turns off to keep a saved token without paying for the
                // download, and without a token there is nothing to fetch.
                mapillary_facades: Some(facades_enabled && !extra.offline && !extra.prewarm),
                mapillary_token: (facades_enabled && !extra.offline && !extra.prewarm)
                    .then(|| mapillary_token.trim().to_owned())
                    .filter(|t| !t.is_empty()),
                mapillary_probe: false,
                mapillary_debug_dir: None,
                // A CLI aid only: `--mapillary-facades-dir` builds from a
                // prepared export instead of fetching one, which is how the
                // Python lab's output is reviewed. The GUI fetches into the
                // cache and the Precompute button fills it, so it has no field.
                mapillary_facades_dir: None,
                // Dumping a wall's intermediate products is a CLI debug aid.
                mapillary_facade_debug_dir: None,
                mapillary_facade_debug_walls: String::new(),
                // Passed through even on Bedrock and Luanti, where the photo
                // panels cannot work: `facades::install` builds the blocks and
                // drops the panels, and `generate_world_with_options` says so
                // out loud. Coercing it here would only hide a stale setting.
                mapillary_facade_mode: crate::args::FacadeMode::from_str_lossy(&facade_mode),
                // The frontend already sends false on a world format that
                // cannot show item displays, and `data_processing` checks the
                // format again, so a stale setting cannot leak through.
                building_facades: building_facades_enabled,
                facade_detail: crate::args::FacadeDetail::from_str_lossy(&facade_detail),
                // No GUI field: the detail level above already says how much
                // atlas the panels may take, and the budget lowers this when
                // it has to.
                facade_px: 16,
                // The set is compiled in; pointing at a replacement is a CLI
                // aid.
                building_facades_dir: None,
                body: celestial_body,
                body_gravity,
                traffic_lights,
                discoveries,
                pause_menu,
                zombie_outbreak,
                disasters,
                moving_vehicles,
                police_chase: police_chase && moving_vehicles,
                pedestrians,
                rides,
                live: Default::default(),
                progress: None,
                no_update_check: false,
                no_cache_sweep: false,
                capabilities: false,
                map_item_only: false,
                dh_lod_only: false,
                voxy_lod_only: false,
                bake_lighting_only: false,
                climate_map: None,
                export_tree_packs: None,
                loot_table: None,
                dump_loot_table: None,
                prewarm_first: false,
                ..extra
            };
            if tall_forced {
                args.disable_height_limit = true;
                args.vanilla_height = false;
            }
            // Same helper the CLI uses. Anything read before this point (the world prep
            // above) has to apply the body rules on its own.
            // The frontend sends none of the extras 1.20.1 cannot run; this keeps a stale
            // setting out, before anything follows from it.
            // Nor a chase without the police cars' item models.
            if !args.mc_version.item_models() {
                args.police_chase = false;
                args.rides = false;
            }
            if !args.mc_version.macros() {
                args.moving_vehicles = false;
                args.pedestrians = false;
                args.body_gravity = false;
                args.zombie_outbreak = false;
                args.disasters = false;
            }
            apply_window_defaults(&mut args);
            // Nor preset facades before 1.21.4.
            if !args.mc_version.item_models() {
                args.building_facades = false;
            }
            crate::y_bounds::apply(&mut args);
            if let Err(e) = validate_run_settings(&args) {
                eprintln!("{e}");
                emit_gui_error(&e);
                return Err(e);
            }
            crate::scale::budget::single_below_break_even(&mut args, one_world);

            let mut one_world_extending = false;
            if one_world {
                // Asked for before `prepare` settles the world's values, as the user's own
                // command line would ask.
                // The window's own season: a resumed job keeps the one it started in.
                let chosen =
                    ChristmasMode::from_str_lossy(christmas.as_deref().unwrap_or_default());
                let pieces_argv = args
                    .units
                    .coordinates()
                    .then(|| with_season_choice(piece_argv(&args, &world_path, &flags), chosen));
                let session = match crate::one_world::prepare(&world_path, &bbox, &mut args) {
                    Ok(session) => session,
                    Err(e) => {
                        eprintln!("{e}");
                        emit_gui_error(&e);
                        // The whole reason, for the One World line under Start.
                        emit_gui_progress_update(progress::MESSAGE_ONLY, &format!("Error! {e}"));
                        return Err(e);
                    }
                };
                bbox = session.llbbox;
                one_world_extending = args.one_world_run.as_ref().is_some_and(|r| r.extending);
                if session.created {
                    cleanup_guard = Some(NewWorldCleanup::new(world_path.clone()));
                }
                _session_lock = Some(session.lock);
                if args.disable_height_limit && session.created {
                    let (min_y, max_y) = crate::world_utils::TALL_DATAPACK_FULL_RANGE;
                    if let Err(e) = crate::world_utils::install_tall_datapack(
                        &world_path,
                        min_y,
                        max_y,
                        crate::java_version::JavaVersion::default(),
                    ) {
                        let error_msg = format!("Failed to install tall-world datapack: {e}");
                        eprintln!("{error_msg}");
                        emit_gui_error(&error_msg);
                        return Err(error_msg);
                    }
                }
                progress::emit_world_name_update(
                    world_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(crate::one_world::DEFAULT_WORLD_NAME),
                );
                if let Some(mut argv) = pieces_argv {
                    // The coordinator places the spawn, as --spawn-lat/--spawn-lng, and
                    // hands them on to the piece that holds it, as from the command line.
                    (args.spawn_lat, args.spawn_lng) = spawn_point.unzip();
                    if let Some((lat, lng)) = spawn_point {
                        argv.push(format!("--spawn-lat={lat}").into());
                        argv.push(format!("--spawn-lng={lng}").into());
                    }
                    if let Some(mask) = args.units.plan_mask.as_deref().filter(|_| !args.prewarm) {
                        if let Err(e) = keep_job_mask(&world_path, mask) {
                            eprintln!("Warning: the job's outline was not kept, so Projects cannot run it again: {e}");
                        }
                    }
                    emit_gui_progress_update(progress::MESSAGE_ONLY, "Building cells...");
                    // Unreadable counts as built, so a doubt keeps the world.
                    let areas = || {
                        crate::one_world::Manifest::load(&world_path)
                            .ok()
                            .flatten()
                            .map_or(1, |m| m.areas.len())
                    };
                    let areas_before = areas();
                    if let Err(e) =
                        crate::scale::run_with(&args, &world_path, argv, &job_settings(&flags))
                    {
                        eprintln!("{e}");
                        // Finished pieces are kept: generating the same area again resumes.
                        // A world this job made and nothing was built in goes with the guard.
                        if !remove_failed_new_world(session.created, areas_before, areas()) {
                            if let Some(g) = cleanup_guard.as_mut() {
                                g.disarm();
                            }
                        }
                        if e == crate::scale::STOPPED {
                            emit_gui_progress_update(
                                progress::MESSAGE_ONLY,
                                "Stopped. Finished cells are kept; starting again resumes them.",
                            );
                        } else if e == crate::scale::PARTIAL {
                            emit_gui_progress_update(
                                progress::MESSAGE_ONLY,
                                "The retried cells are built; starting again builds the rest.",
                            );
                        } else {
                            emit_gui_error(&e);
                        }
                        return Err(e);
                    }
                    if !pieces_job_keeps_world(args.prewarm) {
                        return prewarmed(&args, bbox);
                    }
                    if let Some(g) = cleanup_guard.as_mut() {
                        g.disarm();
                    }
                    drop(_session_lock);
                    emit_gui_progress_update(100.0, "Done! World generation completed.");
                    println!("{}", "Done! World generation completed.".green().bold());
                    // The pieces ran in processes of their own, which show nothing.
                    if open_folder {
                        reveal_finished_world(&world_path, false);
                    }
                    return Ok(());
                }
            }
            // Same as run_cli: after a One World has applied the seed it keeps, before
            // anything rolls a die. Process-wide, so set every run.
            crate::deterministic_rng::set_world_seed(args.seed.unwrap_or(0));
            // Same as run_cli: a plain selection is turned on the map with the world.
            let selection = bbox;
            let typed_rotation = args.rotation;
            map_transformation::align::settle_selection(&mut args, &selection);
            let turned_area = TurnedArea::for_run_noted(&args, &selection);
            if let Some(turned) = &turned_area {
                bbox = turned.data_bbox;
                args.bbox = Some(turned.data_bbox);
            }
            let args = args;

            // Same as run_cli: checked with the run's final scale and options, and a One
            // World's own frame. A world this run made goes again with the cleanup guard.
            if let Err(e) =
                crate::world_utils::check_run_size(&args, &selection, world_format, &disk_dir)
            {
                eprintln!("{}", e.detail);
                if e.area {
                    send_log(
                        LogLevel::Warning,
                        &format!(
                            "area_too_large: {:.0} km² at scale {:.2}",
                            selection.area_km2(),
                            args.scale
                        ),
                    );
                }
                emit_gui_error(e.short());
                return Err(e.detail);
            }

            // Determine output path and level name based on format
            let (generation_path, level_name) = match world_format {
                _ if !names_output(args.prewarm) => (world_path.clone(), None),
                WorldFormat::JavaAnvil => {
                    // Java: use the selected world path, add localized name if new
                    let updated_path = if is_new_world {
                        add_localized_world_name(world_path.clone(), &bbox, celestial_body)
                    } else {
                        world_path.clone()
                    };
                    (updated_path, None)
                }
                WorldFormat::BedrockMcWorld => {
                    // Bedrock: generate .mcworld in the configured directory
                    let (output_path, lvl_name) = crate::world_utils::build_bedrock_output(
                        &bbox,
                        bedrock_output_dir,
                        celestial_body,
                    );
                    progress::emit_world_name_update(&lvl_name);
                    (output_path, Some(lvl_name))
                }
                WorldFormat::LuantiWorld | WorldFormat::HytaleWorld => {
                    let game = world_format.game();
                    let (path, world_name) =
                        crate::world_utils::new_sandbox_world(&sandbox_output_dir, game);
                    println!(
                        "Creating {game} world at: {}",
                        path.display().to_string().bright_white().bold()
                    );
                    (path, Some(world_name))
                }
            };

            // Create generation options. Spawn point and facade job are set below.
            let mut generation_options = GenerationOptions {
                path: generation_path.clone(),
                format: world_format,
                level_name,
                spawn_point: None,
                luanti_game,
                ground_level: args.ground_level,
                facades: crate::mapillary::FacadeJob::default(),
                preview_turn: None,
            };

            // Calculate MC spawn coordinates from lat/lng if spawn point was provided
            // Otherwise, default to X=1, Z=1 (relative to xzbbox min coordinates).
            // An extended One World keeps its spawn unless a marker was placed.
            let spec = crate::projection::ProjectionSpec::from_args(&args);
            let mc_spawn_point: Option<(i32, i32)> = if let Some((transformer, pre_rot_bbox)) =
                spec.transformer(&bbox).ok().and_then(|(t, rect)| {
                    let shaped = spec.shaped(&bbox, rect, args.shapes.as_ref()).ok()?;
                    Some((t, shaped))
                }) {
                // A turned world reaches past the selection's sides, so a marker there counts.
                let marked = turned_area
                    .as_ref()
                    .map_or(selection, |turned| turned.data_bbox);
                let marker = spawn_marker(spawn_point, &marked, args.shapes.as_ref());
                let world = turned_area
                    .as_ref()
                    .and_then(|turned| turned.world_rect(&pre_rot_bbox).ok());
                match (marker, one_world_extending) {
                    (None, true) => None,
                    (None, false) if world.is_some() => {
                        world.map(|w| map_transformation::turned_area::spawn_in(&w, None))
                    }
                    (marker, _) => {
                        let (sx, sz) = match marker {
                            Some(llpoint) => {
                                let xzpoint = transformer.transform_point(llpoint);
                                (xzpoint.x, xzpoint.z)
                            }
                            None => pre_rot_bbox.default_spawn(),
                        };
                        let turned = map_transformation::rotate::rotate_xz_point(
                            sx,
                            sz,
                            args.rotation,
                            &pre_rot_bbox,
                        );
                        // A marker in a corner the turned selection leaves out is brought in.
                        Some(world.map_or(turned, |w| {
                            map_transformation::turned_area::spawn_in(&w, Some(turned))
                        }))
                    }
                }
            } else {
                None
            };
            generation_options.spawn_point = mc_spawn_point;
            // The new world's spawn was placed before the turn was known.
            if is_new_world
                && world_format == WorldFormat::JavaAnvil
                && !one_world
                && (turned_area.is_some() || args.rotation != typed_rotation)
            {
                if let Some((sx, sz)) = mc_spawn_point {
                    if let Err(e) =
                        set_player_spawn_in_level_dat(&world_path.display().to_string(), sx, sz)
                    {
                        eprintln!("Warning: Failed to turn the spawn point: {e}");
                    }
                }
            }
            // Y is corrected after generation.
            if one_world && !one_world_extending {
                if let Some((sx, sz)) = mc_spawn_point {
                    if let Err(e) =
                        set_player_spawn_in_level_dat(&world_path.display().to_string(), sx, sz)
                    {
                        eprintln!("Warning: Failed to set spawn point: {e}");
                    }
                }
            }

            // Same as run_cli: the facade pipeline needs only the bbox, and its
            // downloads are the longest part of a run that uses it, so it starts
            // now and is collected just before the buildings.
            // Offline, as in run_cli, there is no street-level imagery to fetch.
            if !args.prewarm {
                generation_options.facades = crate::mapillary::FacadeJob::start(&args, bbox);
            }

            // Same as run_cli: fix the dimension span before the editor is touched.
            crate::world_editor::set_world_bounds(
                ground::extended_min_y_for(&args),
                ground::world_top_y_for(&args),
            );

            // Same as run_cli, once the terrain fit has settled the build height.
            let new_java_world = (world_format == WorldFormat::JavaAnvil && is_new_world)
                .then_some(generation_path.as_path());
            let settle = |args: &mut Args, ground: &ground::Ground| {
                ground::settle_build_height(
                    args,
                    ground,
                    &selection,
                    world_format,
                    &disk_dir,
                    new_java_world,
                )
                .map_err(|e| {
                    eprintln!("{e}");
                    emit_gui_error(&e);
                    e
                })
            };

            // Ask Args, not the frontend mode: below OBJECT_SKIP_SCALE, or off Earth, no OSM
            // is loaded whatever mode was picked.
            if args.skip_osm() {
                map_transformation::align::no_map(&args);
                // Ground data (terrain) only
                let ground = ground::generate_ground_data(
                    &args,
                    bbox,
                    &crate::elevation::PeakSource::none(),
                );
                if args.prewarm {
                    return prewarmed(&args, bbox);
                }
                offline_complete()?;
                let mut ground = ground.inspect_err(|e| emit_gui_error(e))?;
                let mut args = args;
                settle(&mut args, &ground)?;
                let args = args;
                // Matches run_cli.
                ground.finish_land_cover(args.mode);

                // Empty parsed_elements and xzbbox, as no OSM is loaded
                let mut parsed_elements = Vec::new();
                let spec = crate::projection::ProjectionSpec::from_args(&args);
                let (_coord_transformer, xzbbox) = spec
                    .transformer(&bbox)
                    .map_err(|e| format!("Failed to create coordinate transformer: {e}"))
                    .inspect_err(|e| emit_gui_error(e))?;
                let mut xzbbox = spec
                    .shaped(&bbox, xzbbox, args.shapes.as_ref())
                    .inspect_err(|e| emit_gui_error(e))?;

                if let Some(turned) = &turned_area {
                    xzbbox = turned.outline(xzbbox).inspect_err(|e| emit_gui_error(e))?;
                }

                // The spawn point is rotated above, so skipping the world
                // rotation here would drop the player outside the terrain.
                map_transformation::transform_map(&mut parsed_elements, &mut xzbbox, &mut ground);

                generation_options.preview_turn = turn_world_for_window(
                    args.rotation,
                    turned_area.as_ref(),
                    &mut parsed_elements,
                    &mut xzbbox,
                    &mut ground,
                )
                .inspect_err(|e| emit_gui_error(e))?;

                let written = match data_processing::generate_world_with_options(
                    parsed_elements,
                    xzbbox,
                    bbox,
                    ground,
                    &args,
                    generation_options,
                    osm_parser::OutlineSuppression::new(),
                    osm_parser::PartGroups::new(),
                    osm_parser::RelationPartGroups::new(),
                ) {
                    Ok(written) => written,
                    Err(e) => {
                        emit_gui_error(&e);
                        return Err(e);
                    }
                };
                crate::one_world::after_run(&args);
                if let Some(g) = cleanup_guard.as_mut() {
                    g.disarm();
                }
                // Explicitly release session lock before showing Done message
                // so Minecraft can open the world immediately
                drop(_session_lock);
                emit_gui_progress_update(100.0, "Done! World generation completed.");
                println!("{}", "Done! World generation completed.".green().bold());
                if open_folder {
                    reveal_finished_world(&written, shown_by_run(&written, world_format));
                }

                return Ok(());
            }

            // OSM, Overture and elevation/land-cover fetches only need the bbox, run them in parallel
            let (peak_tx, peaks) = crate::elevation::PeakSource::channel();
            // Terrain works in the run's pool; the downloads wait on each other, so they stay out.
            let fetch_all = || {
                std::thread::scope(|s| {
                    let overture_handle = s.spawn(|| {
                        if args.overture && !args.skip_objects() {
                            overture::fetch_overture_buildings(
                                &bbox,
                                &crate::projection::ProjectionSpec::from_args(&args),
                                args.overture_source,
                                args.debug,
                            )
                        } else {
                            overture::OvertureData::default()
                        }
                    });
                    let ground_handle = s.spawn(|| {
                        in_pool(run_pool.as_deref(), || {
                            ground::generate_ground_data(&args, bbox, &peaks)
                        })
                    });
                    let mut fetch_result = retrieve_data::fetch_osm_data(
                        bbox,
                        args.scale,
                        args.debug,
                        "requests",
                        None,
                        &args.osm_tiles_url,
                        !args.no_tile_archive,
                        crate::osm_pbf::Source::from_args(&args).as_ref(),
                    );
                    if let (Some(turned), Ok(raw)) = (&turned_area, fetch_result.as_mut()) {
                        turned.keep_near(raw);
                    }
                    // The terrain thread waits on this before fitting its height range. Overture's
                    // building heights follow once it is in, for the thread to wait on only if
                    // needed. Without OSM there is nothing to follow, so the sender goes now.
                    let replaced = Default::default();
                    let peak_tx = match fetch_result.as_ref() {
                        Ok(raw) => {
                            let _ = peak_tx.send(crate::elevation::TerrainHints::from_osm(
                                raw, &args, &peaks, &replaced,
                            ));
                            Some(peak_tx)
                        }
                        Err(_) => {
                            drop(peak_tx);
                            None
                        }
                    };
                    // A panicked worker already reported itself through the panic hook.
                    // Overture is supplementary, so drop it and keep going; terrain is
                    // not, so hand the failure back instead of taking the app down.
                    let overture_data = overture_handle.join().unwrap_or_else(|_| {
                        eprintln!("Overture fetch failed, continuing without Overture buildings.");
                        overture::OvertureData::default()
                    });
                    if let (Some(tx), Ok(raw)) = (&peak_tx, fetch_result.as_ref()) {
                        if crate::elevation::TerrainHints::wants_overture(&args) {
                            let _ = tx.send(crate::elevation::TerrainHints::from_overture(
                                raw,
                                &args,
                                &overture_data,
                                &replaced,
                            ));
                        }
                    }
                    drop(peak_tx);
                    // The error as its text, which is all that is read of it, so it can cross threads.
                    let fetch_result = fetch_result.map_err(|e| e.to_string());
                    (fetch_result, overture_data, ground_handle.join().ok())
                })
            };
            if crate::models_3d::entries::active(&args) {
                crate::models_3d::entries::read_list_meanwhile(bbox);
            }
            let (fetch_result, overture_data, ground) = off_worker(fetch_all);

            offline_complete()?;
            let Some(ground) = ground else {
                let error_msg = "Terrain fetch failed unexpectedly".to_string();
                eprintln!("{error_msg}");
                emit_gui_error(&error_msg);
                return Err(error_msg);
            };
            if args.prewarm {
                if let Ok(raw) = fetch_result {
                    crate::models_3d::Models3dPipeline::prewarm(raw, bbox, &args);
                    return prewarmed(&args, bbox);
                }
            }
            let fetch_result = fetch_result.and_then(|raw| Ok((raw, ground?)));
            // Nothing to settle when the fetch failed: the run ends below.
            let mut args = args;
            if let Ok((_, ground)) = &fetch_result {
                settle(&mut args, ground)?;
            }
            let args = args;

            // Run world generation
            match fetch_result {
                Ok((raw_data, ground)) => {
                    // Same as run_cli: the building entries' values, before the map is parsed.
                    let mut raw_data = raw_data;
                    let building_values =
                        crate::building_values::for_run(&args, &mut raw_data, &bbox);
                    let (
                        mut parsed_elements,
                        mut xzbbox,
                        outline_suppression,
                        part_groups,
                        relation_parts,
                    ) = osm_parser::parse_osm_data(
                        raw_data,
                        bbox,
                        args.debug,
                        &crate::projection::ProjectionSpec::from_args(&args),
                    );

                    // Same as run_cli: the turned selection is the outline.
                    let mut overture_data = overture_data;
                    let turned_outline = match &turned_area {
                        Some(turned) => {
                            let outline = turned
                                .outline(xzbbox.clone())
                                .inspect_err(|e| emit_gui_error(e))?;
                            TurnedArea::keep_inside(&mut parsed_elements, &outline);
                            TurnedArea::keep_inside(&mut overture_data.elements, &outline);
                            Some(outline)
                        }
                        None => None,
                    };
                    // Same as run_cli: before the merge judges buildings against the water.
                    let mut ground = ground;
                    ground.drop_unmapped_water(
                        &parsed_elements,
                        &xzbbox,
                        args.scale,
                        args.water.water_detail.channel_width_cap(args.scale),
                    );
                    ground.level_walled_basins(&parsed_elements, &xzbbox, &args);
                    // The same merge as run_cli: measured heights, Overture, garden buildings.
                    crate::building_sources::merge(
                        &mut parsed_elements,
                        overture_data,
                        &ground,
                        &xzbbox,
                        args.overture && !args.skip_objects(),
                        args.scale,
                        building_values.as_ref(),
                    );

                    osm_parser::sort_by_priority(&mut parsed_elements);

                    // Where line waterways are piped under roads; the masks skip it too.
                    ground.pipe_channels_under_roads(&parsed_elements, &xzbbox, &args);
                    // OSM water override first, then bridge repair.
                    ground.apply_osm_water_override(
                        &parsed_elements,
                        &xzbbox,
                        args.scale,
                        args.water.water_detail.channel_width_cap(args.scale),
                    );
                    overture::drop_footprints_in_water(
                        &mut parsed_elements,
                        &ground,
                        &xzbbox,
                        args.scale,
                    );
                    ground.apply_osm_land_override(
                        &parsed_elements,
                        &xzbbox,
                        args.scale,
                        args.water.water_detail.channel_width_cap(args.scale),
                    );
                    ground.apply_bridge_land_cover_repair(&parsed_elements, &xzbbox, args.scale);
                    ground.finish_land_cover(args.mode);

                    // Matches run_cli: the overrides read roads as land, then the mode drops them.
                    crate::mode_filter::retain_for_mode(
                        &mut parsed_elements,
                        args.mode,
                        args.buildings,
                    );
                    let outline_suppression = crate::mode_filter::outline_suppression_for_mode(
                        outline_suppression,
                        args.mode,
                    );

                    // Cut to the drawn shapes while the frame is still the projection's own.
                    xzbbox = crate::projection::ProjectionSpec::from_args(&args)
                        .shaped(&bbox, xzbbox, args.shapes.as_ref())
                        .inspect_err(|e| emit_gui_error(e))?;
                    if let Some(outline) = turned_outline {
                        xzbbox = outline;
                    }

                    // Transform map (parsed_elements). Operations are defined in a json file
                    map_transformation::transform_map(
                        &mut parsed_elements,
                        &mut xzbbox,
                        &mut ground,
                    );

                    // Same as run_cli: drawn shapes are measured on the parsed map.
                    let mut args = args;
                    let measured_before = args.rotation;
                    map_transformation::align::settle(&mut args, &parsed_elements, &xzbbox);
                    let turned = args.rotation != measured_before;
                    let args = args;
                    if turned {
                        turn_spawn_with_world(
                            &args,
                            &xzbbox,
                            &mut generation_options,
                            new_java_world,
                        );
                    }

                    generation_options.preview_turn = turn_world_for_window(
                        args.rotation,
                        turned_area.as_ref(),
                        &mut parsed_elements,
                        &mut xzbbox,
                        &mut ground,
                    )
                    .inspect_err(|e| emit_gui_error(e))?;

                    let written = match data_processing::generate_world_with_options(
                        parsed_elements,
                        xzbbox,
                        bbox,
                        ground,
                        &args,
                        generation_options,
                        outline_suppression,
                        part_groups,
                        relation_parts,
                    ) {
                        Ok(written) => written,
                        Err(e) => {
                            eprintln!("World generation failed: {e}");
                            send_log(LogLevel::Error, &format!("World generation failed: {e}"));
                            emit_gui_error(&e);
                            return Err(e);
                        }
                    };
                    crate::one_world::after_run(&args);
                    if let Some(g) = cleanup_guard.as_mut() {
                        g.disarm();
                    }
                    // Explicitly release session lock before showing Done message
                    // so Minecraft can open the world immediately
                    drop(_session_lock);
                    emit_gui_progress_update(100.0, "Done! World generation completed.");
                    println!("{}", "Done! World generation completed.".green().bold());
                    if open_folder {
                        reveal_finished_world(&written, shown_by_run(&written, world_format));
                    }

                    Ok(())
                }
                Err(e) => {
                    emit_gui_error(&e.to_string());
                    // cleanup_guard removes the new world, and SessionLock releases
                    // its file handle first via reverse drop order.
                    Err(e.to_string())
                }
            }
        };
        let blocking = move || match pool {
            Some(pool) => pool.install(work),
            None => work(),
        };
        if let Err(e) = tokio::task::spawn_blocking(blocking).await {
            let error_msg = format!("Error in blocking task: {e}");
            eprintln!("{error_msg}");
            emit_gui_error(&error_msg);
            // Session lock will be automatically released when the task fails
        }
    });

    Ok(())
}

#[cfg(test)]
mod fit_area_name_tests {
    use super::fit_area_name;

    #[test]
    fn short_base_keeps_or_truncates_area() {
        assert_eq!(
            fit_area_name("Arnis World 1", "Berlin".into()).as_deref(),
            Some("Berlin")
        );
        // 30 - 13 - 2 = 15 characters of room
        assert_eq!(
            fit_area_name("Arnis World 1", "Charlottenburg-Wilmersdorf".into()).as_deref(),
            Some("Charlottenburg-")
        );
    }

    #[test]
    fn long_base_leaves_name_alone_instead_of_underflowing() {
        assert_eq!(
            fit_area_name("Arnis World 1 of my home town", "X".into()),
            None
        );
        assert_eq!(
            fit_area_name("Arnis World Downtown Berlin 2026", "X".into()),
            None
        );
    }

    #[test]
    fn counts_characters_not_bytes() {
        // 16 characters but 48 bytes; there is still room for 12 characters.
        let out = fit_area_name(
            "Arnis World 東京東京",
            "大阪大阪大阪大阪大阪大阪大阪".into(),
        );
        assert_eq!(out.map(|s| s.chars().count()), Some(12));
    }
}

#[cfg(test)]
mod generation_slot_tests {
    use super::{BusySlot, BUSY_CLEAR, BUSY_GENERATION, BUSY_PRECOMPUTE};

    /// The slot is one process global, so two tests taking it at once would
    /// each see the other's claim and fail for no reason of their own.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The wipe holds the slot for its whole length, so a generation cannot
    /// start reading the caches while the files are still going.
    #[test]
    fn a_cache_wipe_and_a_generation_exclude_each_other() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());

        let clearing = BusySlot::acquire(BUSY_CLEAR).expect("the wipe gets the slot");
        let refused = BusySlot::acquire(BUSY_GENERATION).expect_err("the generation waits");
        assert!(refused.contains("cleared"), "{refused}");
        drop(clearing);

        let generating = BusySlot::acquire(BUSY_GENERATION).expect("the generation gets it");
        let refused = BusySlot::acquire(BUSY_CLEAR).expect_err("the wipe waits");
        assert!(refused.contains("generation"), "{refused}");
        drop(generating);
    }

    #[test]
    fn second_generation_is_refused_until_the_first_finishes() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // The world floor, terrain floor and filler base are process globals, so a second
        // concurrent run would retune them under the first one's feet.
        let first = BusySlot::acquire(BUSY_GENERATION).expect("the first generation gets the slot");
        assert!(
            BusySlot::acquire(BUSY_GENERATION).is_err(),
            "a second generation must be refused while the first holds the slot"
        );
        drop(first);
        assert!(
            BusySlot::acquire(BUSY_GENERATION).is_ok(),
            "the slot must be free again once the first generation finishes"
        );
    }

    /// The two jobs exclude each other, and each is told which one is in the
    /// way: a precompute refused with "a generation is running" would send the
    /// user looking for a generation they had already finished.
    #[test]
    fn a_precompute_and_a_generation_exclude_each_other_and_say_which() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let generating = BusySlot::acquire(BUSY_GENERATION).expect("the generation gets the slot");
        let refused = BusySlot::acquire(BUSY_PRECOMPUTE).expect_err("the precompute is refused");
        assert!(refused.contains("generation"), "{refused}");
        drop(generating);

        let precomputing = BusySlot::acquire(BUSY_PRECOMPUTE).expect("the precompute gets it");
        let refused = BusySlot::acquire(BUSY_GENERATION).expect_err("the generation is refused");
        assert!(refused.contains("precompute"), "{refused}");
        assert!(
            BusySlot::acquire(BUSY_PRECOMPUTE).is_err(),
            "and so is a second precompute, which is the double click"
        );
        drop(precomputing);
        assert!(BusySlot::acquire(BUSY_GENERATION).is_ok());
    }
}

#[cfg(test)]
mod locale_tests {
    use std::collections::BTreeSet;

    // en-US is the source of truth, every other locale must match its key set
    const LOCALES: &[(&str, &str)] = &[
        ("en-US", include_str!("gui/locales/en-US.json")),
        ("en", include_str!("gui/locales/en.json")),
        ("ar", include_str!("gui/locales/ar.json")),
        ("de", include_str!("gui/locales/de.json")),
        ("es", include_str!("gui/locales/es.json")),
        ("fi", include_str!("gui/locales/fi.json")),
        ("fr-FR", include_str!("gui/locales/fr-FR.json")),
        ("hu", include_str!("gui/locales/hu.json")),
        ("ja", include_str!("gui/locales/ja.json")),
        ("ka-GE", include_str!("gui/locales/ka-GE.json")),
        ("ko", include_str!("gui/locales/ko.json")),
        ("lt", include_str!("gui/locales/lt.json")),
        ("lv", include_str!("gui/locales/lv.json")),
        ("pl", include_str!("gui/locales/pl.json")),
        ("pt-BR", include_str!("gui/locales/pt-BR.json")),
        ("ro", include_str!("gui/locales/ro.json")),
        ("ru", include_str!("gui/locales/ru.json")),
        ("sl", include_str!("gui/locales/sl.json")),
        ("sv", include_str!("gui/locales/sv.json")),
        ("ua", include_str!("gui/locales/ua.json")),
        ("vi", include_str!("gui/locales/vi.json")),
        ("tr", include_str!("gui/locales/tr.json")),
        ("zh-CN", include_str!("gui/locales/zh-CN.json")),
    ];

    fn locale_keys(name: &str, raw: &str) -> BTreeSet<String> {
        let value: serde_json::Value = serde_json::from_str(raw)
            .unwrap_or_else(|e| panic!("{name}.json is invalid JSON: {e}"));
        value
            .as_object()
            .unwrap_or_else(|| panic!("{name}.json is not a JSON object"))
            .keys()
            .cloned()
            .collect()
    }

    #[test]
    fn locales_match_en_us_keys() {
        let reference = locale_keys(LOCALES[0].0, LOCALES[0].1);
        let mut errors = Vec::new();
        for (name, raw) in &LOCALES[1..] {
            let keys = locale_keys(name, raw);
            let missing: Vec<_> = reference.difference(&keys).cloned().collect();
            let extra: Vec<_> = keys.difference(&reference).cloned().collect();
            if !missing.is_empty() {
                errors.push(format!(
                    "{name}.json is missing keys: {}",
                    missing.join(", ")
                ));
            }
            if !extra.is_empty() {
                errors.push(format!(
                    "{name}.json has keys not in en-US.json: {}",
                    extra.join(", ")
                ));
            }
        }
        assert!(
            errors.is_empty(),
            "Locale key mismatches:\n{}",
            errors.join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Startup removes only plan outlines, and only old ones.
    #[test]
    fn old_plan_masks_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let day = std::time::Duration::from_secs(24 * 3600);
        let file = |name: &str, age: u32| {
            let p = dir.path().join(name);
            let f = fs::File::create(&p).unwrap();
            f.set_modified(std::time::SystemTime::now() - day * age)
                .unwrap();
            p
        };
        let old = file("arnis-plan-mask-0000000000000001.geojson", 2);
        let new = file("arnis-plan-mask-0000000000000002.geojson", 0);
        let other = file("other.geojson", 2);
        remove_old_plan_masks(dir.path(), day);
        assert!(!old.exists() && new.exists() && other.exists());
    }

    /// Temp names are not the content or the process id, and the outline stays its file.
    #[test]
    fn temp_files_are_new_and_unguessable() {
        let a = prewarm_scratch().unwrap();
        let b = prewarm_scratch().unwrap();
        assert!(a.path.is_dir() && b.path.is_dir() && a.path != b.path);
        let name = a.path.file_name().unwrap().to_string_lossy().into_owned();
        let random = name.strip_prefix("arnis-prewarm-").unwrap();
        assert!(
            random.len() == 16 && u64::from_str_radix(random, 16).is_ok(),
            "{name}"
        );
        let (pa, pb) = (a.path.clone(), b.path.clone());
        drop((a, b));
        assert!(!pa.exists() && !pb.exists());
        let square = |d: f64| {
            serde_json::json!({"type": "Polygon", "coordinates": [[
                [13.0, 52.0], [13.0 + d, 52.0], [13.0 + d, 52.0 + d], [13.0, 52.0]
            ]]})
            .to_string()
        };
        let first = gui_write_plan_mask(square(0.1)).unwrap();
        assert_eq!(gui_write_plan_mask(square(0.1)).unwrap(), first);
        let second = gui_write_plan_mask(square(0.2)).unwrap();
        assert!(second != first && !Path::new(&first).exists());
        let _ = fs::remove_file(second);
    }

    /// A prewarm leaves an existing selected world alone, even sent as a new world, and runs
    /// with no world selected at all.
    #[test]
    fn prewarm_never_owns_the_selected_world() {
        let prewarm = vec!["--prewarm".to_string()];
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("Built World");
        fs::create_dir(&world).unwrap();
        fs::write(world.join("level.dat"), b"kept").unwrap();
        for is_new_world in [true, false] {
            let owns = owns_selected_world(is_new_world, false, &prewarm);
            assert!(!owns);
            // What gui_start_generation arms for a world it owns.
            drop(owns.then(|| NewWorldCleanup::new(world.clone())));
        }
        assert_eq!(fs::read(world.join("level.dat")).unwrap(), b"kept");
        assert!(owns_selected_world(true, false, &[]));
        assert!(!owns_selected_world(true, true, &[]));
        // A fresh session's prewarm: no world, and Lowest Y still accepted.
        let flags = vec!["--prewarm".to_string(), "--min-y=-128".to_string()];
        assert!(
            window_flag_args(&flags, false, "java", false)
                .unwrap()
                .prewarm
        );
    }

    /// A One World prewarm, sent with no selected world, opens its world in the scratch folder:
    /// never a path made from the empty selection, so a One World of that name in the current
    /// directory is left as it is.
    #[test]
    fn prewarm_one_world_stays_in_its_scratch_folder() {
        use clap::Parser;
        let name = format!("arnis-prewarm-test-{}", std::process::id());
        let in_cwd = one_world_dir("", &name);
        assert!(in_cwd.is_relative());
        fs::create_dir(&in_cwd).unwrap();
        // Removes the stand-in even if an assert fails.
        let _remove = NewWorldCleanup::new(in_cwd.clone());
        fs::write(in_cwd.join("level.dat"), b"kept").unwrap();

        let scratch = tempfile::tempdir().unwrap();
        let world = run_world_path("", Some(&name), Some(scratch.path()));
        assert!(world.starts_with(scratch.path()) && world != in_cwd);
        assert_eq!(
            run_world_path("", None, Some(scratch.path())),
            scratch.path()
        );
        let bbox = "48.130,11.560,48.145,11.590";
        let mut args = Args::parse_from(["arnis", "--output-dir", ".", "--bbox", bbox]);
        let session =
            crate::one_world::prepare(&world, &LLBBox::from_str(bbox).unwrap(), &mut args).unwrap();
        assert!(session.created);
        drop(session);

        let names: Vec<_> = fs::read_dir(&in_cwd)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["level.dat"]);
        assert_eq!(fs::read(in_cwd.join("level.dat")).unwrap(), b"kept");
        // Without a prewarm a run still goes to the selected world.
        assert_eq!(
            run_world_path("saves", Some(&name), None),
            one_world_dir("saves", &name)
        );
        assert_eq!(run_world_path("w", None, None), PathBuf::from("w"));
    }

    /// "Download now" for a One World that exists warms in that world's frame, and leaves
    /// the world itself as it is.
    #[test]
    fn a_one_world_prewarm_takes_the_existing_worlds_frame() {
        use clap::Parser;
        let saves = tempfile::tempdir().unwrap();
        let world = one_world_dir(&saves.path().display().to_string(), "Frame");
        let first = "48.130,11.560,48.145,11.590";
        let mut args = Args::parse_from(["arnis", "--output-dir", ".", "--bbox", first]);
        args.aws_only_elevation = true;
        let frame = |args: &Args| {
            let run = args.one_world_run.as_ref().unwrap();
            (run.origin_lat, run.origin_lon)
        };
        let made = crate::one_world::prepare(&world, &LLBBox::from_str(first).unwrap(), &mut args);
        drop(made.unwrap());
        let origin = frame(&args);
        let manifest = fs::read(world.join(crate::one_world::MANIFEST_FILE)).unwrap();

        let scratch = tempfile::tempdir().unwrap();
        let warm = run_world_path("", Some("Frame"), Some(scratch.path()));
        seed_prewarm_world(&world, &warm).unwrap();
        let second = "48.200,11.700,48.215,11.730";
        let mut args = Args::parse_from(["arnis", "--output-dir", ".", "--bbox", second]);
        let session =
            crate::one_world::prepare(&warm, &LLBBox::from_str(second).unwrap(), &mut args)
                .unwrap();
        assert!(!session.created);
        assert!(args.aws_only_elevation);
        assert_eq!(frame(&args), origin);
        drop(session);
        assert_eq!(
            fs::read(world.join(crate::one_world::MANIFEST_FILE)).unwrap(),
            manifest
        );

        // A world that does not exist yet seeds nothing: the prewarm starts its own.
        let fresh = scratch.path().join("fresh");
        seed_prewarm_world(&saves.path().join("None"), &fresh).unwrap();
        assert!(!fresh.exists());
    }

    /// A relative Local Archive folder is the same place for Arnis and for arnis-tiles.
    #[test]
    fn an_archive_folder_is_absolute() {
        let typed = archive_folder(" archive ").unwrap();
        assert_eq!(typed, env::current_dir().unwrap().join("archive"));
        assert!(archive_folder("").unwrap().is_absolute());
        assert!(archive_folder("https://example.com/tiles").is_err());
    }

    /// A prewarm that left something out of the cache says what, not "Done!".
    #[test]
    fn a_prewarm_names_what_it_could_not_cache() {
        assert_eq!(uncached_error(&[]), None);
        let said = uncached_error(&["canopy height".into(), "land cover".into()]).unwrap();
        assert!(said.contains("canopy height, land cover"), "{said}");
    }

    /// A Bedrock or Luanti prewarm names no output: no place-name request, no worlds folder.
    #[test]
    fn prewarm_names_no_output() {
        assert!(!names_output(true));
        assert!(names_output(false));
    }

    /// The switch off sends no flags, and no flags leave every setting at the stock run's.
    #[test]
    fn switch_off_passes_no_new_flags() {
        use clap::Parser;
        let extra = window_flag_args(&[], false, "java", true).unwrap();
        let mut stock = Args::try_parse_from(["arnis"]).unwrap();
        // The window never takes these from the environment (ARNIS_OFFLINE, ARNIS_OVERPASS_URL).
        stock.offline = false;
        stock.overpass_url.clear();
        assert_eq!(format!("{extra:?}"), format!("{stock:?}"));
        let sent = window_flag_args(
            &["--offline".into(), "--overpass-url=http://x".into()],
            false,
            "java",
            true,
        )
        .unwrap();
        assert!(sent.offline && sent.overpass_url == ["http://x"]);
    }

    #[test]
    fn a_run_checks_the_tree_folder_only_when_it_uses_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("custom");
        let flags = [format!("--tree-pack-dir={}", path.display())];
        let mut args = window_flag_args(&flags, false, "java", true).unwrap();
        let error = validate_run_settings(&args).unwrap_err();
        assert!(error.contains("Custom Tree Folder"));
        args.legacy_trees = true;
        validate_run_settings(&args).unwrap();
        args.legacy_trees = false;
        args.prewarm = true;
        validate_run_settings(&args).unwrap();
        args.prewarm = false;
        fs::create_dir(path).unwrap();
        validate_run_settings(&args).unwrap();
    }

    /// Every flag the window can send is one the CLI parser takes.
    #[test]
    fn every_flag_the_window_sends_parses() {
        let flags: Vec<String> = [
            "--seed=7",
            "--min-y=-64",
            "--max-y=319",
            "--road-detail=compact",
            "--no-buildings",
            "--props=none",
            "--rocks=false",
            "--bushes=false",
            "--tree-realm=vanilla-plus",
            "--tree-pack-dir=trees",
            "--tree-pack-mode=replace",
            "--cave-style=more-mix",
            "--cave-ores=more",
            "--river-bed=v1",
            "--water-detail=scaled",
            "--climate-mode=per-position",
            "--world-border",
            "--region-format=blinear",
            "--ram-budget-mb=4096",
            "--threads=4",
            "--rock-density=0.1",
            "--bush-density=0.2",
            "--blinear-level=9",
            "--osm-pbf=geofabrik",
            "--osm-pbf-url=https://example.org/x.osm.pbf",
            "--osm-tiles-url=archive",
            "--overpass-url=https://a.example,https://b.example",
            "--offline",
        ]
        .map(String::from)
        .to_vec();
        let extra = window_flag_args(&flags, false, "java", true).unwrap();
        assert!(!extra.buildings && extra.world_border && extra.disable_height_limit);
        assert!(extra.offline && extra.overpass_url.len() == 2 && extra.osm_pbf.is_some());
        let one = ["--origin=44.4,26.1".to_string()];
        assert!(window_flag_args(&one, true, "java", false)
            .unwrap()
            .origin
            .is_some());
        // Y limits are refused for a world that cannot take them.
        let y = ["--min-y=-64".to_string()];
        assert!(window_flag_args(&y, true, "java", false).is_err());
        assert!(window_flag_args(&y, false, "bedrock", true).is_err());
    }

    #[test]
    fn preview_sources_follow_the_offline_run_and_planetary_scales() {
        let bbox = LLBBox::from_str("44.4450,26.0950,44.4480,26.1030").unwrap();
        let mut sources: PreviewSources = serde_json::from_value(serde_json::json!({
            "worldScale": 1.25, "generationMode": "geo-terrain", "celestialBodyName": "earth",
            "canopyHeightEnabled": false, "lidarEnabled": true, "gardenDetailEnabled": false,
            "measuredTreesEnabled": true, "measuredHeightsEnabled": true, "measuredRoofsEnabled": false,
            "lidarMaxMb": 500, "overtureEnabled": true, "awsOnlyElevation": true, "offline": true
        }))
        .unwrap();
        let flags = ["--osm-tiles-url=/local/tiles".into()];
        let a = sources.args(bbox, -42.37, false, &flags).unwrap();
        assert_eq!((a.scale, a.rotation), (1.25, -42.37));
        assert_eq!(a.osm_tiles_url, "/local/tiles");
        assert!(a.offline && a.aws_only_elevation && a.overture && !a.canopy_height);
        assert_eq!(a.lidar_max_mb, 500);
        let lidar = a.lidar_features().unwrap();
        assert!(lidar.trees && lidar.heights && !lidar.garden && !lidar.roofs);
        let no_walls = sources
            .args(bbox, 30.0, true, &["--no-buildings".into()])
            .unwrap();
        assert!(no_walls.align_to_streets && no_walls.rotation == 0.0);
        assert!(!no_walls.overture && !no_walls.lidar_features().unwrap().heights);
        assert!(sources
            .args(bbox, 0.0, true, &["--threads=0".into()])
            .is_err());
        sources.world_scale = 0.0;
        assert!(sources.args(bbox, 20.0, false, &[]).is_err());
        for body in ["moon", "mars"] {
            sources.celestial_body_name = body.into();
            let a = sources.args(bbox, 20.0, false, &[]).unwrap();
            assert_eq!(a.scale, a.body.world_scale());
            assert!(!a.aws_only_elevation && !a.overture && a.lidar_features().is_none());
            assert_eq!(a.mode, crate::args::GenerationMode::TerrainOnly);
        }
    }

    /// The window draws the plan the job would run, from the same flags, and writes nothing.
    #[test]
    fn the_window_plans_the_job_it_would_run() {
        let dir = std::env::temp_dir().join(format!("arnis-plan-{}", std::process::id()));
        let save = dir.display().to_string();
        let bbox = "44.4450,26.0950,44.4480,26.1030";
        let plan = |flags: &[&str]| {
            let flags = flags.iter().map(|f| f.to_string()).collect();
            gui_plan_job(save.clone(), "W".into(), bbox.into(), 1.0, flags)
        };
        assert!(plan(&[]).is_err(), "no pieces, no plan");
        let bad = gui_plan_job(
            save.clone(),
            "W".into(),
            bbox.into(),
            f64::NAN,
            vec!["--one-world-workers=2".into()],
        );
        assert!(bad.is_err(), "a scale that is not a number has no plan");
        let p = plan(&[
            "--one-world-workers=2",
            "--unit-regions=1",
            "--snap-regions=cover",
        ])
        .unwrap();
        let units = p["units"].as_array().unwrap();
        assert_eq!(units.len(), 4);
        assert!(units.iter().all(|u| u["size"] == 1 && u["done"] == false));
        assert_eq!(p["estimate"]["workers"], 2);
        assert!(units.iter().all(|u| u["ring"] == false));
        // A margin of one region: 4 pieces inside, a ring of 12 around them.
        let p = plan(&[
            "--one-world-workers=2",
            "--unit-regions=1",
            "--snap-regions=cover",
            "--margin-regions=1",
        ])
        .unwrap();
        let units = p["units"].as_array().unwrap();
        assert_eq!(units.len(), 16);
        assert_eq!(units.iter().filter(|u| u["ring"] == true).count(), 12);
        assert!(!dir.exists());
    }

    /// The names the window may send exist, and nothing else gets through.
    #[test]
    fn only_the_windows_own_flags_are_accepted() {
        let known: Vec<String> = serde_json::from_str(&crate::args::capabilities_json()).unwrap();
        for name in WINDOW_FLAGS {
            assert!(known.iter().any(|k| k == name), "--{name} is not a flag");
        }
        for bad in [
            "--output-dir=x",
            "--path",
            "--spawn-lat=1",
            "seed=1",
            "--world-name=a",
        ] {
            assert!(check_window_flags(&[bad.to_string()]).is_err(), "{bad}");
        }
        assert!(check_window_flags(&["--seed=1".into(), "--offline".into()]).is_ok());
    }

    /// A world folder named like a flag stays a value on the pieces' command line.
    #[test]
    fn a_world_named_like_a_flag_stays_a_value() {
        use clap::Parser;
        let args = Args::try_parse_from(["arnis"]).unwrap();
        let argv = piece_argv(&args, Path::new("saves/--seed=9"), &[]);
        let back =
            Args::try_parse_from(std::iter::once(std::ffi::OsString::from("arnis")).chain(argv))
                .unwrap();
        assert_eq!(back.world_name.as_deref(), Some("--seed=9"));
        assert_eq!(back.seed, None);
    }

    #[test]
    fn the_flags_reach_the_run_and_its_pieces() {
        use clap::Parser;
        let flags: Vec<String> = [
            "--one-world-workers=2",
            "--seed=7",
            "--road-detail=clean",
            "--no-buildings",
            "--only-pieces=2,3",
        ]
        .map(String::from)
        .to_vec();
        let extra = window_flag_args(&flags, true, "java", false).unwrap();
        assert!(extra.one_world && extra.units.coordinates());
        assert!(!extra.buildings && extra.seed == Some(7));
        // Pieces are a One World feature: elsewhere the job flags are dropped.
        let solo = window_flag_args(&flags, false, "java", true).unwrap();
        assert!(!solo.one_world && !solo.units.coordinates() && solo.units.only_pieces.is_none());
        // A piece asked with the window's settings parses back to them.
        let mut args = Args {
            scale: 2.0,
            winter: true,
            christmas: ChristmasMode::On,
            ..extra
        };
        let argv = piece_argv(&args, Path::new("saves/World"), &flags);
        let back =
            Args::try_parse_from(std::iter::once(std::ffi::OsString::from("arnis")).chain(argv))
                .unwrap();
        assert_eq!((back.scale, back.winter, back.seed), (2.0, true, Some(7)));
        assert_eq!(back.christmas, ChristmasMode::On);
        let auto = with_season_choice(
            piece_argv(&args, Path::new("saves/World"), &flags),
            ChristmasMode::Auto,
        );
        assert!(auto.contains(&std::ffi::OsString::from("--christmas=auto")));
        assert_eq!(back.world_name.as_deref(), Some("World"));
        // The token goes to the pieces in their environment, never on a command line.
        args.mapillary_token = Some("MLY|secret".into());
        let argv = piece_argv(&args, Path::new("saves/World"), &flags);
        assert!(!argv
            .iter()
            .any(|a| a.to_string_lossy().contains("MLY|secret")));
        // Mapillary chosen with no token saved: what a piece is given passes its own check.
        args.mapillary_token = None;
        args.mapillary_facades = Some(true);
        let argv = piece_argv(&args, Path::new("saves/World"), &flags);
        assert!(argv.iter().any(|a| a == "--mapillary-facades=false"));
        let piece = crate::scale::child_args(
            argv.into_iter(),
            "44.44,26.09,44.45,26.1",
            Path::new("lease.json"),
            false,
        );
        let piece =
            Args::try_parse_from(std::iter::once(std::ffi::OsString::from("arnis")).chain(piece))
                .unwrap();
        crate::args::validate_args(&piece).unwrap();
    }

    #[test]
    fn new_one_world_removed_only_when_nothing_built() {
        assert!(remove_failed_new_world(true, 0, 0));
        assert!(!remove_failed_new_world(false, 0, 0));
        assert!(pieces_job_keeps_world(false) && !pieces_job_keeps_world(true));
        assert!(!remove_failed_new_world(true, 1, 0));
        assert!(!remove_failed_new_world(true, 0, 1));
    }

    #[test]
    fn lists_only_one_worlds_newest_first() {
        let tmp = tempfile::tempdir().unwrap();
        let save = tmp.path();
        let manifest = |name: &str| {
            use clap::Parser;
            let mut args = Args::parse_from(["arnis", "--output-dir", "."]);
            crate::one_world::create_empty(&save.join(name), &mut args, 40.0, -74.0).unwrap();
        };
        manifest("old");
        std::thread::sleep(std::time::Duration::from_millis(50));
        manifest("new");
        fs::create_dir_all(save.join("plain")).unwrap();
        fs::write(save.join("file.txt"), "x").unwrap();
        let names: Vec<_> = gui_list_one_worlds(save.display().to_string())
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["new", "old"]);
        let missing = save.join("nope").display().to_string();
        assert!(gui_list_one_worlds(missing).unwrap().is_empty());
    }

    /// No image, no thumbnail; with one, a data URL at most 320 px wide, kept beside the world.
    #[test]
    fn a_thumbnail_is_made_once_from_a_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let world = tmp.path().join("w");
        {
            use clap::Parser;
            let mut args = Args::parse_from(["arnis", "--output-dir", "."]);
            crate::one_world::create_empty(&world, &mut args, 40.0, -74.0).unwrap();
        }
        let path = world.display().to_string();
        assert_eq!(gui_world_thumbnail(path.clone()).unwrap(), None);
        assert!(!gui_list_one_worlds(tmp.path().display().to_string()).unwrap()[0].preview);
        let previews = world.join(crate::one_world::PREVIEW_DIR);
        fs::create_dir_all(&previews).unwrap();
        image::RgbImage::new(640, 100)
            .save(previews.join("area-1.png"))
            .unwrap();
        assert!(gui_list_one_worlds(tmp.path().display().to_string()).unwrap()[0].preview);
        let url = gui_world_thumbnail(path.clone()).unwrap().unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        let thumb = world.join(THUMB_FILE);
        assert_eq!(image::open(&thumb).unwrap().width(), 320);
        let made = fs::metadata(&thumb).unwrap().modified().unwrap();
        assert_eq!(gui_world_thumbnail(path).unwrap().unwrap(), url);
        assert_eq!(
            fs::metadata(&thumb).unwrap().modified().unwrap(),
            made,
            "kept"
        );
    }

    /// A place name is stored, cleared by an empty one, and refused while the world is in use.
    #[test]
    fn a_place_name_is_set_and_cleared() {
        let tmp = tempfile::tempdir().unwrap();
        let world = tmp.path().join("w");
        {
            use clap::Parser;
            let mut args = Args::parse_from(["arnis", "--output-dir", "."]);
            crate::one_world::create_empty(&world, &mut args, 40.0, -74.0).unwrap();
        }
        let path = world.display().to_string();
        let place = || {
            gui_list_one_worlds(tmp.path().display().to_string()).unwrap()[0]
                .place_name
                .clone()
        };
        gui_set_place_name(path.clone(), " Bucharest ".into()).unwrap();
        assert_eq!(place().as_deref(), Some("Bucharest"));
        let held = SessionLock::acquire(&world).unwrap();
        assert_eq!(
            gui_set_place_name(path.clone(), "Paris".into()),
            Err(WORLD_IN_USE.to_string())
        );
        drop(held);
        gui_set_place_name(path, String::new()).unwrap();
        assert_eq!(place(), None);
    }

    /// A renamed One World lists under its new name.
    #[test]
    fn a_renamed_world_lists_under_its_new_name() {
        let tmp = tempfile::tempdir().unwrap();
        {
            use clap::Parser;
            let mut args = Args::parse_from(["arnis", "--output-dir", "."]);
            crate::one_world::create_empty(&tmp.path().join("w"), &mut args, 40.0, -74.0).unwrap();
        }
        let save = tmp.path().display().to_string();
        let new = gui_rename_world(save.clone(), "w".into(), "Paris".into()).unwrap();
        let list = gui_list_one_worlds(save).unwrap();
        assert_eq!((new.as_str(), list[0].name.as_str()), ("Paris", "Paris"));
        assert!(list[0].info.exists);
    }

    /// An old world lists with no place and no jobs; a recorded job lists with its settings.
    #[test]
    fn listed_worlds_carry_their_jobs() {
        let tmp = tempfile::tempdir().unwrap();
        let world = tmp.path().join("w");
        {
            use clap::Parser;
            let mut args = Args::parse_from(["arnis", "--output-dir", "."]);
            crate::one_world::create_empty(&world, &mut args, 40.0, -74.0).unwrap();
        }
        let list = || gui_list_one_worlds(tmp.path().display().to_string()).unwrap();
        let old = &list()[0];
        assert!(old.place_name.is_none() && old.jobs.is_empty() && old.bbox.is_none());
        let flags = job_settings(&[
            "--unit-regions=8".into(),
            "--plan-mask=C:/tmp/m.geojson".into(),
            "--tree-pack-dir=/packs".into(),
            "--osm-pbf=x.pbf".into(),
            "--osm-tiles-url=/Users/me/archive".into(),
            "--overpass-url=https://me:pw@x.org/api?key=1".into(),
        ]);
        assert_eq!(
            flags,
            ["--unit-regions=8", "--overpass-url=https://x.org/api"]
        );
        crate::one_world::record_job(
            &world,
            "j",
            Some(&flags),
            Some([1.0, 2.0, 3.0, 4.0]),
            2,
            5,
            false,
        )
        .unwrap();
        let job = &list()[0].jobs[0];
        assert_eq!(job.bbox, Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!((job.name.as_str(), job.settings.clone()), ("j", flags));
        assert_eq!((job.done, job.total, job.finished), (2, 5, false));
    }

    /// A job cut to an outline keeps a copy of it under the hash its name ends in.
    #[test]
    fn a_job_cut_to_an_outline_keeps_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mask = tmp.path().join("m.geojson");
        fs::write(
            &mask,
            r#"{"type":"Polygon","coordinates":[[[13.3,52.5],[13.4,52.5],[13.4,52.6],[13.3,52.5]]]}"#,
        )
        .unwrap();
        let world = tmp.path().join("w");
        let (_, hash) = crate::work_units::Mask::read(&mask).unwrap();
        let name = format!("0_0_511_511_n4_merge_m{hash:016x}");
        assert_eq!(job_mask(&world, &name), (true, None));
        keep_job_mask(&world, &mask).unwrap();
        let kept = job_mask(&world, &name).1.unwrap();
        assert_eq!(fs::read(&kept).unwrap(), fs::read(&mask).unwrap());
        assert_eq!(job_mask(&world, "0_0_511_511_n4_merge"), (false, None));
    }

    #[test]
    fn a_one_world_off_java_or_off_earth_is_refused() {
        assert!(one_world_request(true, "java", "earth").is_ok());
        assert!(one_world_request(false, "bedrock", "moon").is_ok());
        assert!(one_world_request(true, "bedrock", "earth").is_err());
        assert!(one_world_request(true, "luanti_mineclonia", "earth").is_err());
        assert!(one_world_request(true, "hytale", "earth").is_err());
        assert!(one_world_request(true, "java", "moon").is_err());
    }

    #[test]
    fn turning_terrain_without_osm_keeps_the_unturned_preview_frame() {
        let mut area = XZBBox::rect_from_min_max(0, 0, 60, 30).unwrap();
        let mut ground = Ground::new_flat(-62);
        let mut elements = Vec::new();
        assert!(
            turn_world_for_window(0.0, None, &mut elements, &mut area, &mut ground)
                .unwrap()
                .is_none()
        );
        let (angle, before) =
            turn_world_for_window(-42.37, None, &mut elements, &mut area, &mut ground)
                .unwrap()
                .unwrap();
        assert_eq!(angle, -42.37);
        assert_eq!((before.min_x(), before.min_z()), (0, 0));
        assert_eq!((before.max_x(), before.max_z()), (60, 30));
        assert!(area.max_z() > before.max_z());
    }

    #[test]
    fn a_spawn_marker_outside_the_area_is_ignored() {
        let bbox = LLBBox::from_str("52.50,13.37,52.53,13.42").unwrap();
        assert!(spawn_marker(Some((52.51, 13.40)), &bbox, None).is_some());
        assert!(spawn_marker(Some((48.14, 11.58)), &bbox, None).is_none());
        assert!(spawn_marker(None, &bbox, None).is_none());
    }

    #[test]
    fn a_spawn_marker_outside_the_drawn_shapes_is_ignored() {
        let shapes = LLShapes::new(vec![vec![vec![
            (52.50, 13.37),
            (52.53, 13.37),
            (52.50, 13.42),
        ]]])
        .unwrap();
        let bbox = shapes.bbox();
        assert!(spawn_marker(Some((52.505, 13.38)), &bbox, Some(&shapes)).is_some());
        // Inside the rectangle, across the diagonal from the triangle.
        assert!(spawn_marker(Some((52.528, 13.415)), &bbox, Some(&shapes)).is_none());
    }

    #[test]
    fn a_spawn_marker_on_another_copy_of_the_map_counts_where_it_really_is() {
        let bbox = LLBBox::new(52.5, 13.3, 52.6, 13.5).unwrap();
        for lng in [13.40 + 360.0, 13.40 - 360.0, 13.40 + 720.0] {
            let marker = spawn_marker(Some((52.51, lng)), &bbox, None).expect("inside the area");
            assert!((marker.lng() - 13.40).abs() < 1e-9, "{lng}");
        }
        assert!(spawn_marker(Some((48.14, 11.58 + 360.0)), &bbox, None).is_none());
    }

    fn read_level_dat(world: &Path) -> Value {
        let raw = fs::read(world.join("level.dat")).unwrap();
        let mut buf = Vec::new();
        GzDecoder::new(raw.as_slice())
            .read_to_end(&mut buf)
            .unwrap();
        fastnbt::from_bytes(&buf).unwrap()
    }

    fn write_level_dat(world: &Path, root: &Value) {
        let bytes = fastnbt::to_bytes(root).unwrap();
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&bytes).unwrap();
        fs::write(world.join("level.dat"), encoder.finish().unwrap()).unwrap();
    }

    #[test]
    fn one_world_map_setting_follows_what_stitch_can_repaint() {
        let tmp = tempfile::tempdir().unwrap();
        let world = tmp.path().join("Map");
        let map_setting = || one_world_info_at(&world).unwrap().map_item;
        let bbox = LLBBox::from_str("48.13,11.56,48.131,11.561").unwrap();
        let rect = XZBBox::rect_from_min_max(0, 0, 111, 111).unwrap();
        let mut args = window_flag_args(&[], true, "java", false).unwrap();
        let session = crate::one_world::prepare(&world, &bbox, &mut args).unwrap();
        assert_eq!(map_setting(), None, "the first area can still choose");
        crate::one_world::record_area(
            args.one_world_run.as_ref().unwrap(),
            &session.llbbox,
            &rect,
            None,
            None,
        )
        .unwrap();
        drop(session);
        assert_eq!(map_setting(), Some(false));
        assert!(!one_world_info_at(&world).unwrap().world_border);
        crate::one_world::apply_world_border(&world, &rect);
        assert!(one_world_info_at(&world).unwrap().world_border);
        let id = crate::map_item::FIRST_MAP_ID;
        crate::map_item::write_map_item(
            &world,
            &crate::map_renderer::PreviewAccumulator::new(&rect),
            &rect,
            id,
        )
        .unwrap();
        assert_eq!(map_setting(), Some(true), "legacy hotbar map");
        crate::one_world::record_map_item(&world, id).unwrap();
        assert_eq!(map_setting(), Some(true));
        fs::remove_file(world.join(format!("data/map_{id}.dat"))).unwrap();
        assert_eq!(map_setting(), Some(false), "missing map");
    }

    #[test]
    fn a_planetary_world_keeps_the_clock_the_user_chose() {
        let tmp = tempfile::tempdir().unwrap();
        for body in ["moon", "mars"] {
            let world = PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());
            for time in [crate::args::MIDNIGHT_TICKS, crate::args::DEFAULT_WORLD_TIME] {
                let mut args = window_flag_args(&[], false, "java", true).unwrap();
                args.body = crate::celestial::CelestialBody::from_str_lossy(body);
                args.world_time = time;
                apply_window_defaults(&mut args);
                assert!(args.skip_osm());
                crate::world_utils::apply_java_world_settings(
                    &world,
                    args.gamemode,
                    args.world_time,
                    args.world_type,
                    args.mob_spawning,
                )
                .unwrap();
                let Value::Compound(root) = read_level_dat(&world) else {
                    panic!("level.dat root");
                };
                let Some(Value::Compound(data)) = root.get("Data") else {
                    panic!("level.dat Data");
                };
                assert_eq!(data.get("DayTime"), Some(&Value::Long(time)), "{body}");
            }
        }
    }

    #[test]
    fn the_player_starts_on_the_world_spawn_column() {
        let tmp = tempfile::tempdir().unwrap();
        let world = PathBuf::from(crate::world_utils::create_new_world(tmp.path()).unwrap());

        let mut root = read_level_dat(&world);
        let Value::Compound(ref mut map) = root else {
            panic!("root not a compound")
        };
        let Some(Value::Compound(data)) = map.get_mut("Data") else {
            panic!("missing Data")
        };
        data.insert("SpawnX".to_string(), Value::Int(120));
        data.insert("SpawnZ".to_string(), Value::Int(-340));
        write_level_dat(&world, &root);

        let xzbbox = XZBBox::rect_from_min_max(0, 0, 511, 511).unwrap();
        for base in [
            crate::args::DEFAULT_GROUND_LEVEL,
            crate::args::DISASTER_GROUND_LEVEL,
            64,
        ] {
            update_player_spawn_y_after_generation(&world, &xzbbox, &Ground::new_flat(base))
                .unwrap();

            let root = read_level_dat(&world);
            let Value::Compound(map) = root else {
                panic!("root not a compound")
            };
            let Some(Value::Compound(data)) = map.get("Data") else {
                panic!("missing Data")
            };
            let y = base + 1;
            assert_eq!(data.get("SpawnY"), Some(&Value::Int(y)));
            let Some(Value::Compound(player)) = data.get("Player") else {
                panic!("missing Player")
            };
            let Some(Value::List(pos)) = player.get("Pos") else {
                panic!("missing Pos")
            };
            assert_eq!(
                pos.as_slice(),
                [
                    Value::Double(120.0),
                    Value::Double(f64::from(y)),
                    Value::Double(-340.0)
                ]
            );
        }
    }
}
