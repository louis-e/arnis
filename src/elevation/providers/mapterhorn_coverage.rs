//! Where Mapterhorn's heights come from GLO-30, from the coverage polygon of each of its
//! sources, a vector tile layer it publishes.
//!
//! GLO-30 is its only surface model: radar that sees roofs and treetops as ground. Every
//! other source is a national terrain model of the bare earth. The tiles cannot tell
//! which is which by themselves. Mapterhorn builds the levels past z12 for every z12
//! macrotile a terrain model touches and paints GLO-30 in at that zoom where the model
//! stops, so a z16 tile along a border or a coast may hold no bare earth at all. Its
//! coarse levels are built from the terrain models too, so neither can the zoom.

use crate::coordinate_system::geographic::LLBBox;
use rayon::prelude::*;
use std::path::{Path, PathBuf};

const COVERAGE_URL: &str = "https://single-archive-tiles.mapterhorn.com/coverage/{z}/{x}/{y}.mvt";
/// The one surface model among the sources.
const SURFACE_SOURCE: &str = "glo30";
/// Deepest zoom of the coverage layer.
const COVERAGE_MAX_ZOOM: u8 = 14;
/// Most coverage tiles an area reads; a larger area reads them at a coarser zoom.
const MAX_COVERAGE_TILES: usize = 16;
/// Cached coverage is fetched again after this age, as sources are added.
const MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;
/// Tries per tile and how long one may take: the tiles are a few hundred bytes, so a host
/// that takes longer is down, and the run goes on without the coverage instead of waiting.
const MAX_RETRIES: u32 = 2;
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Threads the tiles download on, their own so a stalled host holds up no other work.
const DOWNLOAD_THREADS: usize = 4;

/// A coverage tile's polygons, each with whether it is GLO-30's.
type TilePolygons = Vec<(bool, Vec<mvt::Ring>)>;

/// Mapterhorn's source polygons over an area, in normalized web mercator (x east, y south,
/// both 0..1 across the world), each as its rings.
pub(crate) struct Coverage {
    /// GLO-30's.
    surface: Vec<Vec<mvt::Ring>>,
    /// Every other source's.
    terrain: Vec<Vec<mvt::Ring>>,
}

impl Coverage {
    /// Whether any source's polygon came in at all. None does over the open sea, or when the
    /// layer misbehaves, and then nothing is known.
    pub(crate) fn is_empty(&self) -> bool {
        self.surface.is_empty() && self.terrain.is_empty()
    }

    /// For each of `ys` (normalized mercator, one per row), which of `xs` (ascending) GLO-30
    /// covers and no terrain model does. Where no polygon at all lies, as over the open sea,
    /// nothing is known and the answer is no.
    pub(crate) fn surface_only(&self, xs: &[f64], ys: &[f64]) -> Vec<Vec<bool>> {
        ys.par_iter()
            .map(|&y| {
                let mut row = vec![false; xs.len()];
                let mut crossings: Vec<f64> = Vec::new();
                fill_row(&self.surface, xs, y, &mut crossings, &mut row, true);
                fill_row(&self.terrain, xs, y, &mut crossings, &mut row, false);
                row
            })
            .collect()
    }
}

/// Sets `row[i]` to `value` for each of `xs` inside one of `polygons` along mercator row `y`.
/// A polygon fills by the even-odd rule, so its holes stay out.
fn fill_row(
    polygons: &[Vec<mvt::Ring>],
    xs: &[f64],
    y: f64,
    crossings: &mut Vec<f64>,
    row: &mut [bool],
    value: bool,
) {
    for polygon in polygons {
        crossings.clear();
        for ring in polygon {
            for (i, &(x0, y0)) in ring.iter().enumerate() {
                let (x1, y1) = ring[(i + 1) % ring.len()];
                // Half-open in y, so a vertex on the row counts once.
                if (y0 <= y) != (y1 <= y) {
                    crossings.push(x0 + (y - y0) / (y1 - y0) * (x1 - x0));
                }
            }
        }
        crossings.sort_by(f64::total_cmp);
        for span in crossings.as_chunks::<2>().0 {
            let from = xs.partition_point(|&x| x < span[0]);
            let to = xs.partition_point(|&x| x < span[1]);
            row[from..to].fill(value);
        }
    }
}

/// Zoom and tile range (x0, x1, y0, y1) of the coverage tiles over `bbox`.
fn coverage_tiles(bbox: &LLBBox) -> (u8, u32, u32, u32, u32) {
    let mut z = COVERAGE_MAX_ZOOM;
    loop {
        let n = 2f64.powi(i32::from(z));
        let max = (1u64 << z) as f64 - 1.0;
        let tx = |lng: f64| ((lng + 180.0) / 360.0 * n).floor().clamp(0.0, max) as u32;
        let ty = |lat: f64| (merc_y(lat) * n).floor().clamp(0.0, max) as u32;
        let (x0, x1) = (tx(bbox.min().lng()), tx(bbox.max().lng()));
        let (y0, y1) = (ty(bbox.max().lat()), ty(bbox.min().lat()));
        let count = (x1 - x0 + 1) as usize * (y1 - y0 + 1) as usize;
        if count <= MAX_COVERAGE_TILES || z == 0 {
            return (z, x0, x1, y0, y1);
        }
        z -= 1;
    }
}

/// Normalized web mercator y of a latitude, 0 at the north edge of the map.
pub(crate) fn merc_y(lat: f64) -> f64 {
    (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0
}

fn tile_path(dir: &Path, z: u8, x: u32, y: u32) -> PathBuf {
    dir.join(format!("coverage_z{z}_x{x}_y{y}.mvt"))
}

fn tiles(bbox: &LLBBox) -> (u8, Vec<(u32, u32)>) {
    let (z, x0, x1, y0, y1) = coverage_tiles(bbox);
    (
        z,
        (x0..=x1)
            .flat_map(|x| (y0..=y1).map(move |y| (x, y)))
            .collect(),
    )
}

/// Mapterhorn's source coverage over `bbox`, from the cache in `dir` or the network. An
/// error leaves the caller to treat none of the area as known GLO-30.
pub(crate) fn fetch(bbox: &LLBBox, dir: &Path) -> Result<Coverage, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!(
            "Arnis/",
            env!("CARGO_PKG_VERSION"),
            " (+https://github.com/louis-e/arnis)"
        ))
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let (z, tiles) = tiles(bbox);
    let n = 2f64.powi(i32::from(z));
    // One failed tile fails the coverage, so the rest are not waited for.
    let failed = std::sync::atomic::AtomicBool::new(false);
    let read_tile = |&(x, y): &(u32, u32)| -> Result<TilePolygons, String> {
        if failed.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("another coverage tile failed".to_string());
        }
        let read = (|| {
            let url = COVERAGE_URL
                .replace("{z}", &z.to_string())
                .replace("{x}", &x.to_string())
                .replace("{y}", &y.to_string());
            let bytes = cached_or_download(&client, &tile_path(dir, z, x, y), &url, |b| {
                mvt::polygons(b).map(|_| ())
            })?;
            let to_world = |extent: f64| {
                move |(px, py): (f64, f64)| {
                    (
                        (f64::from(x) + px / extent) / n,
                        (f64::from(y) + py / extent) / n,
                    )
                }
            };
            Ok(mvt::polygons(&bytes)?
                .into_iter()
                .flat_map(|(source, extent, rings)| {
                    let to_world = to_world(extent);
                    let surface = source == SURFACE_SOURCE;
                    rings
                        .into_iter()
                        .map(move |polygon| {
                            (
                                surface,
                                polygon
                                    .into_iter()
                                    .map(|ring| ring.into_iter().map(to_world).collect())
                                    .collect(),
                            )
                        })
                        .collect::<Vec<_>>()
                })
                .collect())
        })();
        if read.is_err() {
            failed.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        read
    };
    let chunk = tiles.len().div_ceil(DOWNLOAD_THREADS).max(1);
    let results: Vec<Result<TilePolygons, String>> = std::thread::scope(|scope| {
        let workers: Vec<_> = tiles
            .chunks(chunk)
            .map(|part| scope.spawn(|| part.iter().map(read_tile).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|w| {
                w.join()
                    .unwrap_or_else(|_| vec![Err("a coverage download panicked".to_string())])
            })
            .collect()
    });
    // The tile that failed first says why, not one skipped after it.
    if failed.into_inner() {
        let errors = results.iter().filter_map(|r| r.as_ref().err());
        let skipped = "another coverage tile failed";
        let why = errors
            .clone()
            .find(|e| e.as_str() != skipped)
            .or(errors.clone().next());
        return Err(why.cloned().unwrap_or_default());
    }
    let read: Vec<TilePolygons> = results.into_iter().collect::<Result<_, _>>()?;
    let mut coverage = Coverage {
        surface: Vec::new(),
        terrain: Vec::new(),
    };
    for (surface, polygon) in read.into_iter().flatten() {
        if surface {
            coverage.surface.push(polygon);
        } else {
            coverage.terrain.push(polygon);
        }
    }
    Ok(coverage)
}

/// The bytes cached at `path`, unless older than `MAX_AGE_SECS` while online; else
/// downloaded from `url`, checked with `valid` and cached. A 404 caches as empty. A stale copy
/// still serves when the download fails. Offline, a tile not cached is an error but no miss:
/// the coverage only refines the terrain, and the run goes on without it.
fn cached_or_download(
    client: &reqwest::blocking::Client,
    path: &Path,
    url: &str,
    valid: impl Fn(&[u8]) -> Result<(), String>,
) -> Result<Vec<u8>, String> {
    let cached = std::fs::read(path).ok().filter(|b| valid(b).is_ok());
    let fresh = || {
        std::fs::metadata(path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|m| std::time::SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age.as_secs() < MAX_AGE_SECS)
    };
    if let Some(bytes) = cached.as_ref().filter(|_| crate::net::offline() || fresh()) {
        return Ok(bytes.clone());
    }
    if crate::net::offline() {
        return Err("offline, and not in the cache".to_string());
    }
    let mut last_error = String::new();
    for attempt in 0..MAX_RETRIES {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(250 << (attempt - 1)));
        }
        let _permit = crate::net::request_permit();
        let response = match client.get(url).send() {
            Ok(r) => r,
            Err(e) => {
                last_error = e.to_string();
                continue;
            }
        };
        let status = response.status();
        // A tile with nothing in it comes as 204. A 404 is a fault of the host's, not cached,
        // so a glitch cannot turn the coverage off for a month.
        let bytes = if status.is_success() {
            match response.bytes() {
                Ok(b) => b.to_vec(),
                Err(e) => {
                    last_error = e.to_string();
                    continue;
                }
            }
        } else {
            last_error = format!("HTTP {status} from {url}");
            continue;
        };
        if let Err(e) = valid(&bytes) {
            last_error = e;
            continue;
        }
        crate::elevation::cache::write_atomic(path, &bytes);
        return Ok(bytes);
    }
    cached.ok_or_else(|| format!("{url}: {last_error}"))
}

/// Just enough of the Mapbox Vector Tile format to read polygons and a string property.
mod mvt {
    /// A closed ring of points.
    pub(super) type Ring = Vec<(f64, f64)>;
    /// The features of a tile's `coverage` layer: each source's name, the tile's extent,
    /// and its polygons, each as rings in tile pixels, y down.
    pub(super) type TileFeature = (String, f64, Vec<Vec<Ring>>);

    /// The polygon features of the `coverage` layer.
    pub(super) fn polygons(tile: &[u8]) -> Result<Vec<TileFeature>, String> {
        let mut out = Vec::new();
        let mut pb = Reader::new(tile);
        while let Some((field, wire)) = pb.key()? {
            if field != 3 || wire != 2 {
                pb.skip(wire)?;
                continue;
            }
            let layer = pb.bytes()?;
            read_layer(layer, &mut out)?;
        }
        Ok(out)
    }

    fn read_layer(layer: &[u8], out: &mut Vec<TileFeature>) -> Result<(), String> {
        let mut name = "";
        let mut features: Vec<&[u8]> = Vec::new();
        let mut keys: Vec<&str> = Vec::new();
        let mut values: Vec<Option<&str>> = Vec::new();
        let mut extent = 4096.0;
        let mut pb = Reader::new(layer);
        while let Some((field, wire)) = pb.key()? {
            match (field, wire) {
                (1, 2) => name = pb.str()?,
                (2, 2) => features.push(pb.bytes()?),
                (3, 2) => keys.push(pb.str()?),
                (4, 2) => values.push(string_value(pb.bytes()?)?),
                (5, 0) => extent = pb.varint()? as f64,
                _ => pb.skip(wire)?,
            }
        }
        if name != "coverage" || extent <= 0.0 {
            return Ok(());
        }
        for feature in features {
            let mut tags: Vec<u64> = Vec::new();
            let mut kind = 0;
            let mut geometry: Vec<u64> = Vec::new();
            let mut pb = Reader::new(feature);
            while let Some((field, wire)) = pb.key()? {
                match (field, wire) {
                    (2, 2) => tags.extend(pb.packed()?),
                    (2, 0) => tags.push(pb.varint()?),
                    (3, 0) => kind = pb.varint()?,
                    (4, 2) => geometry.extend(pb.packed()?),
                    (4, 0) => geometry.push(pb.varint()?),
                    _ => pb.skip(wire)?,
                }
            }
            let source = tags.as_chunks::<2>().0.iter().find_map(|kv| {
                (keys.get(kv[0] as usize) == Some(&"source"))
                    .then(|| values.get(kv[1] as usize).copied().flatten())
                    .flatten()
            });
            // Type 3 is a polygon.
            let Some(source) = source.filter(|_| kind == 3) else {
                continue;
            };
            let polygons = polygons_of(rings(&geometry)?);
            if !polygons.is_empty() {
                out.push((source.to_string(), extent, polygons));
            }
        }
        Ok(())
    }

    fn string_value(value: &[u8]) -> Result<Option<&str>, String> {
        let mut pb = Reader::new(value);
        let mut s = None;
        while let Some((field, wire)) = pb.key()? {
            if (field, wire) == (1, 2) {
                s = Some(pb.str()?);
            } else {
                pb.skip(wire)?;
            }
        }
        Ok(s)
    }

    /// The polygons a feature's rings make: each exterior ring starts one, and the
    /// interior rings after it are its holes. Exterior rings wind clockwise on screen,
    /// with y down: a positive signed area.
    fn polygons_of(rings: Vec<Ring>) -> Vec<Vec<Ring>> {
        let area = |ring: &Ring| {
            ring.iter()
                .zip(ring.iter().cycle().skip(1))
                .map(|(&(x0, y0), &(x1, y1))| x0 * y1 - x1 * y0)
                .sum::<f64>()
        };
        let mut polygons: Vec<Vec<Ring>> = Vec::new();
        for ring in rings {
            let a = area(&ring);
            if a > 0.0 || polygons.is_empty() {
                polygons.push(vec![ring]);
            } else if a < 0.0 {
                polygons.last_mut().expect("an exterior ring").push(ring);
            }
        }
        polygons
    }

    /// The rings a polygon's command stream draws.
    fn rings(geometry: &[u64]) -> Result<Vec<Ring>, String> {
        let zigzag = |v: u64| ((v >> 1) as i64) ^ -((v & 1) as i64);
        let (mut x, mut y) = (0i64, 0i64);
        let mut rings: Vec<Ring> = Vec::new();
        let mut ring: Ring = Vec::new();
        let mut i = 0;
        while i < geometry.len() {
            let command = geometry[i];
            i += 1;
            let (id, count) = (command & 7, (command >> 3) as usize);
            match id {
                1 | 2 => {
                    if id == 1 && ring.len() >= 3 {
                        rings.push(std::mem::take(&mut ring));
                    } else if id == 1 {
                        ring.clear();
                    }
                    for _ in 0..count {
                        let (dx, dy) = match (geometry.get(i), geometry.get(i + 1)) {
                            (Some(&dx), Some(&dy)) => (dx, dy),
                            _ => return Err("vector tile geometry cut short".to_string()),
                        };
                        i += 2;
                        x += zigzag(dx);
                        y += zigzag(dy);
                        ring.push((x as f64, y as f64));
                    }
                }
                7 => {
                    if ring.len() >= 3 {
                        rings.push(std::mem::take(&mut ring));
                    }
                    ring.clear();
                }
                _ => return Err(format!("vector tile command {id}")),
            }
        }
        if ring.len() >= 3 {
            rings.push(ring);
        }
        Ok(rings)
    }

    struct Reader<'a> {
        buf: &'a [u8],
        pos: usize,
    }

    impl<'a> Reader<'a> {
        fn new(buf: &'a [u8]) -> Self {
            Self { buf, pos: 0 }
        }

        fn varint(&mut self) -> Result<u64, String> {
            let mut v = 0u64;
            for shift in (0..64).step_by(7) {
                let Some(&b) = self.buf.get(self.pos) else {
                    return Err("vector tile cut short".to_string());
                };
                self.pos += 1;
                v |= u64::from(b & 0x7f) << shift;
                if b & 0x80 == 0 {
                    return Ok(v);
                }
            }
            Err("vector tile varint too long".to_string())
        }

        /// The next field number and wire type, or `None` at the end.
        fn key(&mut self) -> Result<Option<(u64, u64)>, String> {
            if self.pos >= self.buf.len() {
                return Ok(None);
            }
            let k = self.varint()?;
            Ok(Some((k >> 3, k & 7)))
        }

        fn bytes(&mut self) -> Result<&'a [u8], String> {
            let len = self.varint()? as usize;
            let end = self
                .pos
                .checked_add(len)
                .filter(|&e| e <= self.buf.len())
                .ok_or("vector tile field runs past its end")?;
            let b = &self.buf[self.pos..end];
            self.pos = end;
            Ok(b)
        }

        fn str(&mut self) -> Result<&'a str, String> {
            std::str::from_utf8(self.bytes()?).map_err(|e| e.to_string())
        }

        fn packed(&mut self) -> Result<Vec<u64>, String> {
            let mut inner = Reader::new(self.bytes()?);
            let mut out = Vec::new();
            while inner.pos < inner.buf.len() {
                out.push(inner.varint()?);
            }
            Ok(out)
        }

        fn skip(&mut self, wire: u64) -> Result<(), String> {
            match wire {
                0 => self.varint().map(|_| ()),
                1 => self.advance(8),
                2 => self.bytes().map(|_| ()),
                5 => self.advance(4),
                _ => Err(format!("vector tile wire type {wire}")),
            }
        }

        fn advance(&mut self, n: usize) -> Result<(), String> {
            if self.pos + n > self.buf.len() {
                return Err("vector tile cut short".to_string());
            }
            self.pos += n;
            Ok(())
        }
    }

    #[cfg(test)]
    pub(super) mod encode {
        //! A writer for the same subset, for tests.
        fn varint(out: &mut Vec<u8>, mut v: u64) {
            loop {
                let b = (v & 0x7f) as u8;
                v >>= 7;
                if v == 0 {
                    out.push(b);
                    return;
                }
                out.push(b | 0x80);
            }
        }

        fn field(out: &mut Vec<u8>, field: u64, bytes: &[u8]) {
            varint(out, field << 3 | 2);
            varint(out, bytes.len() as u64);
            out.extend_from_slice(bytes);
        }

        fn packed(values: &[u64]) -> Vec<u8> {
            let mut out = Vec::new();
            for &v in values {
                varint(&mut out, v);
            }
            out
        }

        /// A source's polygon: its name and rings in tile pixels.
        pub(crate) type SourcePolygon<'a> = (&'a str, Vec<Vec<(i64, i64)>>);

        /// A `coverage` layer of polygons.
        pub(crate) fn coverage_tile(extent: u32, polygons: &[SourcePolygon<'_>]) -> Vec<u8> {
            let zig = |v: i64| ((v << 1) ^ (v >> 63)) as u64;
            let mut sources: Vec<&str> = Vec::new();
            let mut layer = Vec::new();
            field(&mut layer, 1, b"coverage");
            for (source, rings) in polygons {
                let idx = sources.iter().position(|s| s == source).unwrap_or_else(|| {
                    sources.push(source);
                    sources.len() - 1
                });
                let mut geometry = Vec::new();
                let (mut cx, mut cy) = (0i64, 0i64);
                for ring in rings {
                    let (x, y) = ring[0];
                    geometry.extend([1 | 1 << 3, zig(x - cx), zig(y - cy)]);
                    (cx, cy) = (x, y);
                    geometry.push(2 | ((ring.len() - 1) as u64) << 3);
                    for &(x, y) in &ring[1..] {
                        geometry.extend([zig(x - cx), zig(y - cy)]);
                        (cx, cy) = (x, y);
                    }
                    geometry.push(7 | 1 << 3);
                }
                let mut feature = Vec::new();
                field(&mut feature, 2, &packed(&[0, idx as u64]));
                varint(&mut feature, 3 << 3);
                varint(&mut feature, 3);
                field(&mut feature, 4, &packed(&geometry));
                field(&mut layer, 2, &feature);
            }
            field(&mut layer, 3, b"source");
            for source in sources {
                let mut value = Vec::new();
                field(&mut value, 1, source.as_bytes());
                field(&mut layer, 4, &value);
            }
            varint(&mut layer, 5 << 3);
            varint(&mut layer, u64::from(extent));
            let mut tile = Vec::new();
            field(&mut tile, 3, &layer);
            tile
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_world(rings: &[mvt::Ring]) -> Vec<mvt::Ring> {
        rings
            .iter()
            .map(|r| r.iter().map(|&(x, y)| (x / 4096.0, y / 4096.0)).collect())
            .collect()
    }

    #[test]
    fn glo30_counts_where_no_terrain_model_covers_it() {
        // A terrain model's square with a hole over the north-west quarter, GLO-30 over the
        // tile's west half, and nothing in the east.
        let tile = mvt::encode::coverage_tile(
            4096,
            &[
                (
                    "debayern",
                    vec![
                        vec![(0, 0), (2048, 0), (2048, 2048), (0, 2048)],
                        vec![(512, 512), (512, 1024), (1024, 1024), (1024, 512)],
                    ],
                ),
                (
                    "glo30",
                    vec![vec![(0, 0), (2048, 0), (2048, 4096), (0, 4096)]],
                ),
            ],
        );
        let features = mvt::polygons(&tile).unwrap();
        assert_eq!(features.len(), 2);
        let (source, extent, polygons) = &features[0];
        assert_eq!((source.as_str(), *extent), ("debayern", 4096.0));
        assert_eq!((polygons.len(), polygons[0].len()), (1, 2));
        let coverage = Coverage {
            terrain: polygons.iter().map(|p| to_world(p)).collect(),
            surface: features[1].2.iter().map(|p| to_world(p)).collect(),
        };
        let xs: Vec<f64> = (0..8).map(|i| (f64::from(i) + 0.5) / 8.0).collect();
        let rows = coverage.surface_only(&xs, &[0.0625, 0.1875, 0.75]);
        assert_eq!(rows[0], [false; 8]);
        // Through the hole.
        assert_eq!(
            rows[1],
            [false, true, false, false, false, false, false, false]
        );
        assert_eq!(
            rows[2],
            [true, true, true, true, false, false, false, false]
        );
    }

    #[test]
    fn a_feature_of_two_squares_is_two_polygons() {
        let tile = mvt::encode::coverage_tile(
            4096,
            &[(
                "at1",
                vec![
                    vec![(0, 0), (100, 0), (100, 100), (0, 100)],
                    vec![(200, 0), (300, 0), (300, 100), (200, 100)],
                ],
            )],
        );
        let features = mvt::polygons(&tile).unwrap();
        assert_eq!(features[0].2.len(), 2);
    }

    #[test]
    fn a_large_area_reads_few_coverage_tiles() {
        let small = LLBBox::new(49.0189, 12.0933, 49.0241, 12.1011).unwrap();
        let (z, x0, x1, y0, y1) = coverage_tiles(&small);
        assert_eq!(z, COVERAGE_MAX_ZOOM);
        assert!((x1 - x0 + 1) * (y1 - y0 + 1) <= 4);
        assert_eq!(
            tiles(&small).1.len(),
            ((x1 - x0 + 1) * (y1 - y0 + 1)) as usize
        );
        let large = LLBBox::new(47.0, 10.0, 49.0, 13.0).unwrap();
        let (z, x0, x1, y0, y1) = coverage_tiles(&large);
        assert!(z < 10);
        assert!(((x1 - x0 + 1) * (y1 - y0 + 1)) as usize <= MAX_COVERAGE_TILES);
    }
}
