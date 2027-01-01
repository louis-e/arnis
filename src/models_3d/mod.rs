//! Hand-built 3D models of real buildings: the building entries, and what placing a model shares.

mod decisions;
mod download;
pub(crate) mod entries;
pub(crate) mod footprint;
mod published;

use crate::elevation::cache::{clear_cache_dir, CacheClearStats};
use crate::osm_parser::ProcessedNode;
use crate::world_editor::WorldEditor;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Tag the parser leaves in a One World on a building the area's edge cuts: its bounds as
/// mapped, "min_x min_z max_x max_z". With the outline beside it every piece builds it alike.
const FOOTPRINT_TAG: &str = "arnis:model_footprint";

/// Whether an element with these tags is a building or a part of one, which a model may cut into.
pub(crate) fn may_be_hidden(tags: &HashMap<String, String>) -> bool {
    tags.contains_key("building") || tags.contains_key("building:part")
}

/// `FOOTPRINT_TAG` for a building made of `nodes` as mapped.
pub(crate) fn footprint_tag<'a>(
    nodes: impl Iterator<Item = &'a ProcessedNode>,
) -> Option<(String, String)> {
    let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for p in nodes {
        (x0, z0, x1, z1) = (x0.min(p.x), z0.min(p.z), x1.max(p.x), z1.max(p.z));
    }
    (x0 <= x1).then(|| (FOOTPRINT_TAG.to_string(), format!("{x0} {z0} {x1} {z1}")))
}

/// The bounds `[min_x, min_z, max_x, max_z]` the parser left in `FOOTPRINT_TAG`.
pub(crate) fn whole_footprint(tags: &HashMap<String, String>) -> Option<[i32; 4]> {
    let bounds = tags.get(FOOTPRINT_TAG)?.split(' ').map(|s| s.parse().ok());
    bounds.collect::<Option<Vec<i32>>>()?.try_into().ok()
}

/// Why a model download gave nothing.
#[derive(Debug)]
pub(crate) enum FetchError {
    /// The server has none (404): no cache miss, nothing to retry.
    Absent(String),
    Failed(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent(e) | Self::Failed(e) => f.write_str(e),
        }
    }
}

impl From<String> for FetchError {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

/// `fetch` for a model not in the cache, unless `marker` says the server has none. An absent
/// answer leaves the marker, so neither a later run nor `--offline` asks again.
pub(crate) fn unless_absent<T>(
    marker: &Path,
    what: &str,
    fetch: impl FnOnce() -> Result<T, FetchError>,
) -> Result<T, FetchError> {
    if crate::elevation::cache::missing_marker_holds(marker) {
        return Err(FetchError::Absent(format!(
            "{what}: unavailable when last asked"
        )));
    }
    let got = fetch();
    if let Err(FetchError::Absent(_)) = got {
        crate::elevation::cache::write_atomic(marker, b"");
    }
    got
}

/// `resp` if it succeeded; a 404 is absent.
pub(crate) fn ok_status(
    resp: reqwest::blocking::Response,
    what: &str,
) -> Result<reqwest::blocking::Response, FetchError> {
    let status = resp.status();
    let e = format!("{what}: HTTP {status}");
    match status {
        s if s.is_success() => Ok(resp),
        reqwest::StatusCode::NOT_FOUND => Err(FetchError::Absent(e)),
        _ => Err(FetchError::Failed(e)),
    }
}

/// A response body as far as it was wanted.
pub(crate) enum Body {
    Whole(Vec<u8>),
    /// More than the cap; the rest was not read.
    TooLong,
    /// Not finished by the deadline.
    TooSlow,
}

/// The body up to `cap` bytes, given up at `deadline`: the client's own timeout starts afresh
/// with every read, so a trickling server would otherwise hold a download without end.
pub(crate) fn read_body(
    mut resp: reqwest::blocking::Response,
    cap: u64,
    deadline: std::time::Instant,
) -> Result<Body, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = resp.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(Body::Whole(buf));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() as u64 > cap {
            return Ok(Body::TooLong);
        }
        if std::time::Instant::now() >= deadline {
            return Ok(Body::TooSlow);
        }
    }
}

/// Minimum ground Y across an XZ bbox: stride-sampled for ~16×16 samples plus explicit corners.
/// Shared by every model placer so they all snap to identical terrain.
pub(crate) fn lowest_ground_in_bbox(
    editor: &WorldEditor,
    min_x: i32,
    min_z: i32,
    max_x: i32,
    max_z: i32,
) -> i32 {
    let stride = ((max_x - min_x).max(max_z - min_z) / 16).clamp(1, 8);
    let mut lowest = i32::MAX;
    let mut x = min_x;
    while x <= max_x {
        let mut z = min_z;
        while z <= max_z {
            lowest = lowest.min(editor.get_ground_level(x, z));
            z += stride;
        }
        x += stride;
    }
    for (x, z) in [
        (min_x, min_z),
        (max_x, min_z),
        (min_x, max_z),
        (max_x, max_z),
    ] {
        lowest = lowest.min(editor.get_ground_level(x, z));
    }
    if lowest == i32::MAX {
        editor.get_ground_level((min_x + max_x) / 2, (min_z + max_z) / 2)
    } else {
        lowest
    }
}

/// Tallest tree the footprint sweep looks for above the ground.
const TREE_SWEEP_HEIGHT: i32 = 64;

/// How far past the footprint the sweep follows a tree; a crown reaches no further.
pub(crate) const TREE_SWEEP_REACH: i32 = 10;

/// Takes out every tree growing in `mask` (row-major from `min_x`, `min_z`) below `top`,
/// and what it encloses, whole.
pub(crate) fn clear_trees_in_mask(
    editor: &mut WorldEditor,
    min_x: i32,
    min_z: i32,
    span_x: usize,
    span_z: usize,
    mask: &[bool],
    top: i32,
) {
    let (max_x, max_z) = (min_x + span_x as i32 - 1, min_z + span_z as i32 - 1);
    // Under a ring of legs or a platform edge counts as inside.
    let mask = crate::landmarks::fill_enclosed(mask, span_x, span_z);
    // Crowns touch across a wood, so an unbounded flood would clear the trees around it too.
    let (reach_x, reach_z) = (
        min_x - TREE_SWEEP_REACH..=max_x + TREE_SWEEP_REACH,
        min_z - TREE_SWEEP_REACH..=max_z + TREE_SWEEP_REACH,
    );
    let near = |x: i32, z: i32| reach_x.contains(&x) && reach_z.contains(&z);
    for (i, _) in mask.iter().enumerate().filter(|(_, &m)| m) {
        let (x, z) = (min_x + (i % span_x) as i32, min_z + (i / span_x) as i32);
        let ground = editor.get_ground_level(x, z);
        for y in ground..=(ground + TREE_SWEEP_HEIGHT).min(top) {
            if editor
                .get_block_absolute(x, y, z)
                .is_some_and(crate::water_depth::is_tree_part)
            {
                crate::water_depth::clear_tree_within(editor, x, y, z, near);
            }
        }
    }
}

/// Region keys (x>>9, z>>9) overlapping [cx-r, cx+r]×[cz-r, cz+r] plus a 1-region
/// safety ring; used to defer the regions a 3D placement may write to (stream-to-disk).
pub(crate) fn region_keys_around(cx: i32, cz: i32, r: i32) -> Vec<(i32, i32)> {
    let (rx0, rx1) = (((cx - r) >> 9) - 1, ((cx + r) >> 9) + 1);
    let (rz0, rz1) = (((cz - r) >> 9) - 1, ((cz + r) >> 9) + 1);
    let mut out = Vec::new();
    for rx in rx0..=rx1 {
        for rz in rz0..=rz1 {
            out.push((rx, rz));
        }
    }
    out
}

/// Cache folders of retired model sources, with where each lay without a user cache folder: the
/// settings panel still counts and clears them.
const RETIRED_CACHES: [(&str, &str); 4] = [
    ("arnis/custom_models", "./.arnis_custom_cache"),
    ("arnis/3dmr", "./.arnis_3dmr_cache"),
    ("arnis/model_catalogue", "./.arnis_model_catalogue_cache"),
    ("arnis/wikidata_models", "./.arnis_wikidata_cache"),
];

/// Every folder models are or were cached in.
pub fn model_cache_roots() -> Vec<PathBuf> {
    let retired = |(dir, local): (&str, &str)| match crate::elevation::cache::user_cache_dir() {
        Some(cache) => cache.join(dir),
        None => PathBuf::from(local),
    };
    let mut roots = vec![entries::cache_root()];
    roots.extend(RETIRED_CACHES.map(retired));
    roots
}

pub fn clear_model_caches() -> CacheClearStats {
    let roots = model_cache_roots();
    let cleared = roots.iter().map(|root| clear_cache_dir(root));
    cleared.fold(CacheClearStats::default(), CacheClearStats::combined)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_the_server_lacks_is_not_asked_for_again() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("m.missing");
        let gone = unless_absent::<()>(&marker, "m", || Err(FetchError::Absent("404".into())));
        assert!(matches!(gone, Err(FetchError::Absent(_))));
        assert!(marker.exists());
        let again = unless_absent::<()>(&marker, "m", || panic!("asked again"));
        assert!(matches!(again, Err(FetchError::Absent(_))));
        // A download that failed may pass next time, so it leaves no marker.
        let other = tmp.path().join("o.missing");
        let failed = unless_absent::<()>(&other, "o", || Err(FetchError::Failed("reset".into())));
        assert!(matches!(failed, Err(FetchError::Failed(_))));
        assert!(!other.exists());
    }

    #[test]
    fn a_footprint_is_the_bounds_of_the_nodes() {
        let node = |x, z| ProcessedNode {
            id: 1,
            tags: Default::default(),
            x,
            z,
        };
        let nodes = [node(-7, 3), node(20, 3), node(20, 40), node(-7, 3)];
        let tags: HashMap<_, _> = footprint_tag(nodes.iter()).into_iter().collect();
        assert_eq!(whole_footprint(&tags), Some([-7, 3, 20, 40]));
        assert!(footprint_tag(std::iter::empty()).is_none());
    }

    #[test]
    fn the_folders_of_retired_sources_are_still_counted() {
        let roots = model_cache_roots();
        for old in ["custom", "3dmr", "catalogue", "wikidata"] {
            let has = |p: &PathBuf| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().contains(old))
            };
            assert!(roots.iter().any(has), "{old}: {roots:?}");
        }
    }
}
