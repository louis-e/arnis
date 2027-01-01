use crate::coordinate_system::geographic::LLBBox;
use crate::elevation::cache::get_cache_dir;
use crate::elevation::provider::{ElevationProvider, RawElevationGrid};
use crate::elevation::providers::tile_math::{
    decode_terrarium, grid_cell_m, in_tile, pixel_m, sample_pixels, MAX_TILES_PER_FETCH,
    SMOOTH_PIXEL_CELLS,
};
#[cfg(feature = "gui")]
use crate::telemetry::{send_log, LogLevel};
use rayon::prelude::*;
use std::path::Path;

/// AWS S3 Terrarium tiles endpoint (no API key required)
const AWS_TERRARIUM_URL: &str =
    "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png";
/// Minimum zoom level for terrain tiles
const MIN_ZOOM: u8 = 10;
/// Maximum zoom level for terrain tiles
const MAX_ZOOM: u8 = 15;
/// Maximum concurrent tile downloads to be respectful to AWS
const MAX_CONCURRENT_DOWNLOADS: usize = 8;

/// Maximum number of retry attempts for tile downloads
const TILE_DOWNLOAD_MAX_RETRIES: u32 = 3;
/// Base delay in milliseconds for exponential backoff between retries
const TILE_DOWNLOAD_RETRY_BASE_DELAY_MS: u64 = 500;

/// RGB image buffer type for elevation tiles
type TileImage = image::ImageBuffer<image::Rgb<u8>, Vec<u8>>;
/// Result type for tile download operations
type TileDownloadResult = Result<((u32, u32), TileImage), String>;

/// AWS Terrain Tiles provider (~30m global, up to ~10m in some areas).
/// Global fallback provider.
pub struct AwsTerrain;

impl ElevationProvider for AwsTerrain {
    fn name(&self) -> &'static str {
        "aws"
    }

    fn native_resolution_m(&self) -> f64 {
        30.0
    }

    fn fetch_raw(
        &self,
        bbox: &LLBBox,
        grid_width: usize,
        grid_height: usize,
    ) -> Result<RawElevationGrid, Box<dyn std::error::Error>> {
        let zoom: u8 = calculate_zoom_level(bbox);
        let tiles: Vec<(u32, u32)> = get_tile_coordinates(bbox, zoom);

        let tile_cache_dir = get_cache_dir(self.name());
        if !tile_cache_dir.exists() {
            std::fs::create_dir_all(&tile_cache_dir)?;
        }

        let client = reqwest::blocking::Client::builder()
            .user_agent(concat!(
                "Arnis/",
                env!("CARGO_PKG_VERSION"),
                " (+https://github.com/louis-e/arnis)"
            ))
            .build()?;

        let num_tiles = tiles.len();
        println!(
            "Downloading {num_tiles} elevation tiles from AWS (up to {MAX_CONCURRENT_DOWNLOADS} concurrent)..."
        );

        let thread_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(MAX_CONCURRENT_DOWNLOADS)
            .build()
            .map_err(|e| format!("Failed to create thread pool: {e}"))?;

        let downloaded_tiles: Vec<TileDownloadResult> = thread_pool.install(|| {
            tiles
                .par_iter()
                .map(|(tile_x, tile_y)| {
                    let tile_path = tile_cache_dir.join(format!("z{zoom}_x{tile_x}_y{tile_y}.png"));
                    let rgb_img = fetch_or_load_tile(&client, *tile_x, *tile_y, zoom, &tile_path)?;
                    Ok(((*tile_x, *tile_y), rgb_img))
                })
                .collect()
        });

        // Collect tiles into a HashMap for random access during grid sampling
        let mut tile_map: std::collections::HashMap<(u32, u32), TileImage> =
            std::collections::HashMap::new();
        for result in downloaded_tiles {
            match result {
                Ok((key, img)) => {
                    tile_map.insert(key, img);
                }
                Err(e) => {
                    crate::net::note_uncached("elevation tiles (AWS Terrain)");
                    eprintln!("Warning: Failed to download tile: {e}");
                }
            }
        }
        if tile_map.is_empty() {
            return Err(format!("All {num_tiles} AWS terrain tile downloads failed").into());
        }

        println!(
            "Sampling {} tiles into {}x{} grid...",
            tile_map.len(),
            grid_width,
            grid_height
        );

        let n = 2.0_f64.powi(zoom as i32);
        let pixel = pixel_m(bbox, zoom, 256);
        let smooth = pixel > SMOOTH_PIXEL_CELLS * grid_cell_m(bbox, grid_width, grid_height);

        // Rows are independent; sample them in parallel
        let height_grid: Vec<Vec<f64>> = (0..grid_height)
            .into_par_iter()
            .map(|gy| {
                let mut row = vec![f64::NAN; grid_width];
                for (gx, cell) in row.iter_mut().enumerate() {
                    // Map grid cell to geographic coordinates
                    let lat = bbox.max().lat()
                        - (gy as f64 / (grid_height - 1).max(1) as f64)
                            * (bbox.max().lat() - bbox.min().lat());
                    let lng = bbox.min().lng()
                        + (gx as f64 / (grid_width - 1).max(1) as f64)
                            * (bbox.max().lng() - bbox.min().lng());

                    // Convert lat/lng to fractional tile pixel coordinates
                    let lat_rad = lat.to_radians();
                    let fx_global = (lng + 180.0) / 360.0 * n * 256.0;
                    let fy_global =
                        (1.0 - lat_rad.tan().asinh() / std::f64::consts::PI) / 2.0 * n * 256.0;

                    // Determine tile and fractional pixel within tile.
                    // Clamp via i64 so ±180° lng (which LLPoint permits at
                    // the upper bound) and ±90° lat (where f64 `tan` is
                    // huge-but-finite, driving fy_global extremely negative)
                    // can't wrap a bare `as u32` cast to a wrong tile index;
                    // missing tiles at the bbox edge fall back to NaN-fill.
                    let n_tiles = n as i64;
                    let tile_x = ((fx_global / 256.0).floor() as i64).clamp(0, n_tiles - 1) as u32;
                    let tile_y = ((fy_global / 256.0).floor() as i64).clamp(0, n_tiles - 1) as u32;
                    let px = in_tile(fx_global, tile_x as f64 * 256.0, 256);
                    let py = in_tile(fy_global, tile_y as f64 * 256.0, 256);
                    let Some(tile) = tile_map.get(&(tile_x, tile_y)) else {
                        continue;
                    };

                    // Taps inside this tile read it directly; only edge taps look up a neighbour.
                    let (w, h) = (tile.width() as i32, tile.height() as i32);
                    *cell = sample_pixels(px, py, smooth, |x, y| {
                        if (0..w).contains(&x) && (0..h).contains(&y) {
                            decode_terrarium(tile.get_pixel(x as u32, y as u32))
                        } else {
                            sample_tile_pixel(&tile_map, tile_x, tile_y, x, y).unwrap_or(f64::NAN)
                        }
                    });
                }
                row
            })
            .collect();

        Ok(RawElevationGrid {
            heights_meters: height_grid,
            // Terrarium mixes 3 m LiDAR and 30 m SRTM into one zoom, so the source behind a
            // pixel is unknown.
            source_pixels: None,
            // Terrarium fills the sea with ETOPO and GEBCO depths. The smooth sampling reads
            // two pixels around, the bilinear one.
            sea_floor: Some(pixel * if smooth { 2.0 } else { 1.0 }),
        })
    }
}

/// Sample a single pixel from the tile map, handling tile boundary crossover.
/// Returns the decoded Terrarium height in meters, or None if the tile is missing.
fn sample_tile_pixel(
    tile_map: &std::collections::HashMap<(u32, u32), TileImage>,
    base_tile_x: u32,
    base_tile_y: u32,
    px: i32,
    py: i32,
) -> Option<f64> {
    // Handle tile boundary crossover
    let (tx, x) = if px < 0 {
        (base_tile_x.wrapping_sub(1), (px + 256) as u32)
    } else if px >= 256 {
        (base_tile_x + 1, (px - 256) as u32)
    } else {
        (base_tile_x, px as u32)
    };
    let (ty, y) = if py < 0 {
        (base_tile_y.wrapping_sub(1), (py + 256) as u32)
    } else if py >= 256 {
        (base_tile_y + 1, (py - 256) as u32)
    } else {
        (base_tile_y, py as u32)
    };

    let tile = tile_map.get(&(tx, ty))?;
    if x >= tile.width() || y >= tile.height() {
        return None;
    }
    Some(decode_terrarium(tile.get_pixel(x, y)))
}

fn calculate_zoom_level(bbox: &LLBBox) -> u8 {
    let lat_diff: f64 = (bbox.max().lat() - bbox.min().lat()).abs();
    let lng_diff: f64 = (bbox.max().lng() - bbox.min().lng()).abs();
    let max_diff: f64 = lat_diff.max(lng_diff);
    let zoom: u8 = (-max_diff.log2() + 20.0) as u8;
    let mut zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    while zoom > MIN_ZOOM && count_tiles(bbox, zoom) > MAX_TILES_PER_FETCH {
        zoom -= 1;
    }
    zoom
}

// Tile count from the range only; avoids allocating the coordinate list.
fn count_tiles(bbox: &LLBBox, zoom: u8) -> usize {
    let (x1, y1) = lat_lng_to_tile(bbox.min().lat(), bbox.min().lng(), zoom);
    let (x2, y2) = lat_lng_to_tile(bbox.max().lat(), bbox.max().lng(), zoom);
    let cols = (x1.max(x2) - x1.min(x2) + 1) as usize;
    let rows = (y1.max(y2) - y1.min(y2) + 1) as usize;
    cols * rows
}

fn lat_lng_to_tile(lat: f64, lng: f64, zoom: u8) -> (u32, u32) {
    let lat_rad: f64 = lat.to_radians();
    let n: f64 = 2.0_f64.powi(zoom as i32);
    // Clamp via i64 so ±90° lat and +180° lng (all legal LLPoint values)
    // can't produce wrapped u32 tile indices. `lat = +90°` is the critical
    // case: `fy_global` comes out large and NEGATIVE, which a bare
    // `as u32` cast wraps to ~4.3 billion and would explode the fetch
    // range in `get_tile_coordinates` into billions of 404s.
    let n_tiles = n as i64;
    let x = (((lng + 180.0) / 360.0 * n).floor() as i64).clamp(0, n_tiles - 1) as u32;
    let y = (((1.0 - lat_rad.tan().asinh() / std::f64::consts::PI) / 2.0 * n).floor() as i64)
        .clamp(0, n_tiles - 1) as u32;
    (x, y)
}

/// The files a fetch of `bbox` reads from `dir`.
pub(crate) fn cache_files(dir: &Path, bbox: &LLBBox) -> Vec<std::path::PathBuf> {
    let zoom = calculate_zoom_level(bbox);
    get_tile_coordinates(bbox, zoom)
        .into_iter()
        .map(|(x, y)| dir.join(format!("z{zoom}_x{x}_y{y}.png")))
        .collect()
}

fn get_tile_coordinates(bbox: &LLBBox, zoom: u8) -> Vec<(u32, u32)> {
    let (x1, y1) = lat_lng_to_tile(bbox.min().lat(), bbox.min().lng(), zoom);
    let (x2, y2) = lat_lng_to_tile(bbox.max().lat(), bbox.max().lng(), zoom);

    let mut tiles: Vec<(u32, u32)> = Vec::new();
    for x in x1.min(x2)..=x1.max(x2) {
        for y in y1.min(y2)..=y1.max(y2) {
            tiles.push((x, y));
        }
    }
    tiles
}

fn download_tile(
    client: &reqwest::blocking::Client,
    tile_x: u32,
    tile_y: u32,
    zoom: u8,
    tile_path: &Path,
) -> Result<TileImage, String> {
    // Ahead of the retries, whose sleeps would only delay the refusal.
    crate::net::ensure_online("elevation tiles (AWS Terrain)")?;
    println!("Fetching tile x={tile_x},y={tile_y},z={zoom} from AWS Terrain Tiles");
    let url: String = AWS_TERRARIUM_URL
        .replace("{z}", &zoom.to_string())
        .replace("{x}", &tile_x.to_string())
        .replace("{y}", &tile_y.to_string());

    let mut last_error: String = String::new();

    for attempt in 0..TILE_DOWNLOAD_MAX_RETRIES {
        if attempt > 0 {
            let delay_ms = TILE_DOWNLOAD_RETRY_BASE_DELAY_MS * (1 << (attempt - 1));
            eprintln!(
                "Retry attempt {}/{} for tile x={},y={},z={} after {}ms delay",
                attempt,
                TILE_DOWNLOAD_MAX_RETRIES - 1,
                tile_x,
                tile_y,
                zoom,
                delay_ms
            );
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }

        match download_tile_once(client, &url, tile_path) {
            Ok(img) => return Ok(img),
            Err(e) => {
                last_error = e;
                if attempt < TILE_DOWNLOAD_MAX_RETRIES - 1 {
                    eprintln!(
                        "Tile download failed for x={},y={},z={}: {}",
                        tile_x, tile_y, zoom, last_error
                    );
                }
            }
        }
    }

    Err(format!(
        "Failed to download tile x={},y={},z={} after {} attempts: {}",
        tile_x, tile_y, zoom, TILE_DOWNLOAD_MAX_RETRIES, last_error
    ))
}

fn download_tile_once(
    client: &reqwest::blocking::Client,
    url: &str,
    tile_path: &Path,
) -> Result<TileImage, String> {
    let _permit = crate::net::request_permit();
    let response = client.get(url).send().map_err(|e| e.to_string())?;
    response.error_for_status_ref().map_err(|e| e.to_string())?;
    let bytes = response.bytes().map_err(|e| e.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    // Write-then-rename so a concurrent reader never sees a partial tile;
    // the pid suffix keeps separate processes from clobbering tmp files.
    static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = tile_path.with_extension(format!("tmp{}-{}", std::process::id(), unique));
    std::fs::write(&tmp_path, &bytes).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&tmp_path, tile_path) {
        let _ = std::fs::remove_file(&tmp_path);
        // Rust's rename replaces existing destinations even on Windows, but it
        // can still fail transiently there (e.g. antivirus holding the file).
        // The tile is already decoded in memory and a concurrent writer stores
        // identical bytes, so a lost cache write is not a fetch failure.
        if tile_path.exists() {
            return Ok(img.to_rgb8());
        }
        return Err(e.to_string());
    }
    Ok(img.to_rgb8())
}

fn fetch_or_load_tile(
    client: &reqwest::blocking::Client,
    tile_x: u32,
    tile_y: u32,
    zoom: u8,
    tile_path: &Path,
) -> Result<TileImage, String> {
    if tile_path.exists() {
        // A uniform tile (open water, flat ground) is a valid PNG of well under a
        // kilobyte, so only an empty file counts as broken; the decode below
        // catches the rest.
        let file_size = std::fs::metadata(tile_path).map(|m| m.len()).unwrap_or(0);
        if file_size == 0 {
            eprintln!(
                "Warning: Cached tile at {} is empty. Re-downloading...",
                tile_path.display(),
            );
            let _ = std::fs::remove_file(tile_path);
            return download_tile(client, tile_x, tile_y, zoom, tile_path);
        }

        match image::open(tile_path) {
            Ok(img) => {
                println!(
                    "Loading cached tile x={tile_x},y={tile_y},z={zoom} from {}",
                    tile_path.display()
                );
                Ok(img.to_rgb8())
            }
            Err(e) => {
                eprintln!(
                    "Cached tile at {} is corrupted or invalid: {}. Re-downloading...",
                    tile_path.display(),
                    e
                );
                #[cfg(feature = "gui")]
                send_log(
                    LogLevel::Warning,
                    "Cached tile is corrupted or invalid. Re-downloading...",
                );

                if let Err(e) = std::fs::remove_file(tile_path) {
                    eprintln!("Warning: Failed to remove corrupted tile file: {e}");
                    #[cfg(feature = "gui")]
                    send_log(
                        LogLevel::Warning,
                        "Failed to remove corrupted tile file during re-download.",
                    );
                }

                download_tile(client, tile_x, tile_y, zoom, tile_path)
            }
        }
    } else {
        download_tile(client, tile_x, tile_y, zoom, tile_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elevation::providers::tile_math::TERRARIUM_OFFSET;

    #[test]
    fn test_terrarium_height_decoding() {
        let sea_level_pixel = [128u8, 0, 0];
        let height = (sea_level_pixel[0] as f64 * 256.0
            + sea_level_pixel[1] as f64
            + sea_level_pixel[2] as f64 / 256.0)
            - TERRARIUM_OFFSET;
        assert_eq!(height, 0.0);

        let test_pixel = [131u8, 232, 0];
        let height =
            (test_pixel[0] as f64 * 256.0 + test_pixel[1] as f64 + test_pixel[2] as f64 / 256.0)
                - TERRARIUM_OFFSET;
        assert_eq!(height, 1000.0);

        let below_sea_pixel = [127u8, 156, 0];
        let height = (below_sea_pixel[0] as f64 * 256.0
            + below_sea_pixel[1] as f64
            + below_sea_pixel[2] as f64 / 256.0)
            - TERRARIUM_OFFSET;
        assert_eq!(height, -100.0);
    }

    #[test]
    fn test_aws_url_generation() {
        let url = AWS_TERRARIUM_URL
            .replace("{z}", "15")
            .replace("{x}", "17436")
            .replace("{y}", "11365");
        assert_eq!(
            url,
            "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/15/17436/11365.png"
        );
    }

    #[test]
    #[ignore]
    fn test_aws_tile_fetch() {
        use reqwest::blocking::Client;

        let client = Client::new();
        let url = "https://s3.amazonaws.com/elevation-tiles-prod/terrarium/15/17436/11365.png";

        let response = client.get(url).send();
        assert!(response.is_ok());

        let response = response.unwrap();
        assert!(response.status().is_success());
        assert!(response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("image"));
    }
}
