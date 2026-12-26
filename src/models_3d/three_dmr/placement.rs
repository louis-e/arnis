//! 3DMR pre-scan, suppression set, and end-to-end placement orchestration.

use crate::block_definitions::{Block, BROWN_TERRACOTTA, MUD_BRICKS};
use crate::block_palette::{closest_block, closest_of};
use crate::colors::RGBTuple;
use crate::models_3d::footprint::{hidden_under, Bbox, Footprint};
use crate::models_3d::three_dmr::client::{fetch_glb, fetch_info, ModelInfo};
use crate::models_3d::three_dmr::reviewed_model;
use crate::models_3d::voxelize::{guarded, voxelize_glb_paint, work_as_placed, WorldTransform};
use crate::models_3d::FetchError;
use crate::osm_parser::ProcessedElement;
use crate::world_editor::WorldEditor;
use colored::Colorize;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};

struct Placement {
    model_id: u64,
    anchor_x: i32,
    anchor_z: i32,
    footprint: Bbox,
    /// The model as it stands on ground at height 0.
    voxels: Vec<([i32; 3], Block)>,
    credit: String,
}

pub struct PrescanResult {
    pub suppressed_ids: HashSet<(&'static str, u64)>,
    placements: Vec<Placement>,
}

/// Corrections for a model its 3DMR metadata leaves turned, sized or coloured wrong.
struct ModelOverride {
    id: u64,
    /// Extra yaw, degrees clockwise, on top of the model's own and `direction`.
    yaw_deg: f64,
    /// Extra uniform scale.
    scale: f64,
    /// Matched against instead of the whole palette, to hold the model to one family.
    palette: &'static [(RGBTuple, Block)],
}

const MODEL_OVERRIDES: &[ModelOverride] = &[ModelOverride {
    // Eiffel Tower: legs point N/E/S/W with the base edges at 44.3 degrees, the
    // base is 125 m, and the iron is one brown rather than a texture patchwork.
    id: 4,
    yaw_deg: 44.3,
    scale: 1.035,
    palette: &[
        ((77, 51, 36), BROWN_TERRACOTTA),
        ((137, 104, 79), MUD_BRICKS),
    ],
}];

fn model_override(id: u64) -> Option<&'static ModelOverride> {
    MODEL_OVERRIDES.iter().find(|o| o.id == id)
}

/// The extra scale and yaw a model is placed with.
#[cfg(test)]
pub(crate) fn extra_fit(id: u64) -> (f64, f64) {
    model_override(id).map_or((1.0, 0.0), |o| (o.scale, o.yaw_deg))
}

/// Assumed max XZ half-extent (m) for the otherwise-uncapped 3DMR models, so their regions can
/// be deferred under stream-to-disk. Generous; a model exceeding this (+512-block ring) truncates.
const ASSUMED_HALF_EXTENT_M: f64 = 384.0;

impl PrescanResult {
    pub fn placement_count(&self) -> usize {
        self.placements.len()
    }

    /// Regions each placement may write to (stream-to-disk deferral); see ASSUMED_HALF_EXTENT_M.
    pub fn placement_regions(&self, scale: f64) -> Vec<Vec<(i32, i32)>> {
        let r = (ASSUMED_HALF_EXTENT_M * scale).ceil() as i32;
        self.placements
            .iter()
            .map(|p| crate::models_3d::region_keys_around(p.anchor_x, p.anchor_z, r))
            .collect()
    }
}

/// Finds the reviewed models, fetches and converts them, and suppresses the tagged element and
/// the buildings standing on it only where that worked.
pub fn prescan(
    elements: &[ProcessedElement],
    already_suppressed: &HashSet<(&'static str, u64)>,
    world_rotation: f64,
    scale: f64,
) -> PrescanResult {
    prescan_with(elements, already_suppressed, world_rotation, scale, |id| {
        let info = fetch_info(id)?;
        Ok((fetch_glb(id)?, info))
    })
}

fn prescan_with(
    elements: &[ProcessedElement],
    already_suppressed: &HashSet<(&'static str, u64)>,
    world_rotation: f64,
    scale: f64,
    fetch: impl Fn(u64) -> Result<(Vec<u8>, ModelInfo), FetchError> + Sync,
) -> PrescanResult {
    let candidates: Vec<(&ProcessedElement, u64)> = elements
        .iter()
        .filter(|e| !already_suppressed.contains(&(e.kind(), e.id())))
        .filter_map(|e| Some((e, reviewed_model(e.tags())?)))
        .collect();

    let unique_ids: HashSet<u64> = candidates.iter().map(|&(_, id)| id).collect();
    if !unique_ids.is_empty() {
        println!(
            "{} Fetching {} 3DMR model{}...",
            "  [+]".bold(),
            unique_ids.len(),
            if unique_ids.len() == 1 { "" } else { "s" }
        );
    }
    let fetched: HashMap<u64, (Vec<u8>, ModelInfo)> = unique_ids
        .into_par_iter()
        .filter_map(|id| match fetch(id) {
            Ok(model) => Some((id, model)),
            Err(e) => {
                if matches!(e, FetchError::Failed(_)) {
                    crate::net::note_uncached("3D models (3DMR)");
                }
                eprintln!(
                    "{} 3DMR model {id} fetch failed: {e}",
                    "Warning:".yellow().bold()
                );
                None
            }
        })
        .collect();

    let mut placements = Vec::new();
    let mut suppressed = HashSet::new();
    let mut footprints: Vec<Footprint> = Vec::new();

    for (element, model_id) in candidates {
        let Some((glb_bytes, info)) = fetched.get(&model_id) else {
            continue;
        };
        let Some((anchor_x, anchor_z)) = crate::models_3d::element_anchor(element) else {
            continue;
        };

        let osm_yaw = element
            .tags()
            .get("direction")
            .and_then(|s| parse_direction(s))
            .unwrap_or(0.0);
        let yaw = osm_yaw + world_rotation;
        let voxels = match convert(model_id, glb_bytes, info, (anchor_x, anchor_z), yaw, scale) {
            Ok(v) => v,
            Err(e) => {
                eprintln!(
                    "{} 3DMR model {model_id} (OSM {}) voxelization failed: {e}",
                    "Warning:".yellow().bold(),
                    element.id()
                );
                continue;
            }
        };

        // Synthesize a small bbox for node anchors so the lowest-Y sweep has something to scan.
        let raw_footprint = Bbox::of(element);
        let footprint = raw_footprint.unwrap_or_else(|| Bbox {
            min_x: anchor_x - 8,
            max_x: anchor_x + 8,
            min_z: anchor_z - 8,
            max_z: anchor_z + 8,
        });

        suppressed.insert((element.kind(), element.id()));
        if let Some(bbox) = raw_footprint {
            footprints.push(Footprint::of(element, bbox));
        }
        placements.push(Placement {
            model_id,
            anchor_x,
            anchor_z,
            footprint,
            voxels,
            credit: format!(
                "\"{}\" by {} (license {})",
                info.title.as_deref().unwrap_or("(untitled)"),
                info.author.as_deref().unwrap_or("unknown"),
                info.license.as_deref().unwrap_or("unspecified")
            ),
        });
    }

    let hidden = hidden_under(elements, &footprints, |key| suppressed.contains(key));
    suppressed.extend(hidden);

    PrescanResult {
        suppressed_ids: suppressed,
        placements,
    }
}

/// The model's blocks with its lowest at height 0.
fn convert(
    model_id: u64,
    glb_bytes: &[u8],
    info: &ModelInfo,
    (anchor_x, anchor_z): (i32, i32),
    world_yaw_degrees: f64,
    scale: f64,
) -> Result<Vec<([i32; 3], Block)>, String> {
    let fix = model_override(model_id);
    let transform = WorldTransform::new(
        info.rotation,
        info.scale * fix.map_or(1.0, |o| o.scale),
        info.translation,
        scale,
        world_yaw_degrees + fix.map_or(0.0, |o| o.yaw_deg),
        anchor_x as f32,
        0.0,
        anchor_z as f32,
    );
    let painted = guarded(|| {
        let work = work_as_placed(glb_bytes, &transform, scale as f32)?;
        voxelize_glb_paint(glb_bytes, transform, &work)
    })?;
    let lowest = painted.iter().map(|(p, _)| p[1]).min();
    let lowest = lowest.ok_or("it has no blocks")?;
    Ok(painted
        .into_iter()
        .map(|([x, y, z], paint)| {
            let block = match fix {
                Some(o) if !o.palette.is_empty() => paint.block_with(|c| closest_of(o.palette, c)),
                _ => paint.block_with(closest_block),
            };
            ([x, y - lowest, z], block)
        })
        .collect())
}

/// Places `indices` (into the prescan's placements, ascending).
pub fn place_three_dmr_models(
    editor: &mut WorldEditor,
    prescan: &PrescanResult,
    indices: &[usize],
) {
    if indices.is_empty() {
        return;
    }

    let mut total_voxels = 0usize;
    for placement in indices.iter().map(|&i| &prescan.placements[i]) {
        // The model's lowest voxel goes onto the lowest ground in the footprint.
        let fp = &placement.footprint;
        let ground_y =
            crate::models_3d::lowest_ground_in_bbox(editor, fp.min_x, fp.min_z, fp.max_x, fp.max_z);
        let voxels: Vec<_> = placement
            .voxels
            .iter()
            .map(|&([x, y, z], block)| ([x, y + ground_y, z], block))
            .collect();
        crate::models_3d::stamp_voxels(editor, &voxels);
        total_voxels += voxels.len();
        println!("    3DMR {} — {}", placement.model_id, placement.credit);
    }

    println!(
        "  Placed {} 3DMR model{} ({} blocks)",
        indices.len().to_string().bright_white().bold(),
        if indices.len() == 1 { "" } else { "s" },
        total_voxels
    );
}

/// Parses OSM `direction=*` (numeric degrees or cardinal abbrev) → degrees CW from north.
fn parse_direction(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if let Ok(deg) = s.parse::<f64>() {
        if deg.is_finite() {
            return Some(deg.rem_euclid(360.0));
        }
    }
    let deg = match s.to_ascii_uppercase().as_str() {
        "N" | "NORTH" => 0.0,
        "NNE" => 22.5,
        "NE" => 45.0,
        "ENE" => 67.5,
        "E" | "EAST" => 90.0,
        "ESE" => 112.5,
        "SE" => 135.0,
        "SSE" => 157.5,
        "S" | "SOUTH" => 180.0,
        "SSW" => 202.5,
        "SW" => 225.0,
        "WSW" => 247.5,
        "W" | "WEST" => 270.0,
        "WNW" => 292.5,
        "NW" => 315.0,
        "NNW" => 337.5,
        _ => return None,
    };
    Some(deg)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const TRIANGLE: &str = r#"{"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}], "meshes": [{"primitives": [{"attributes": {"POSITION": 0}}]}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3",
            "min": [0, 0, 0], "max": [4, 4, 0]}],
        "bufferViews": [{"buffer": 0, "byteLength": 36}], "buffers": [{"byteLength": 36,
            "uri": "data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAQAAAAAAAAAAAAAAAAAAAgEAAAAAA"}]}"#;

    /// `prescan` with one triangle for every model.
    pub(crate) fn prescan_stubbed(
        elements: &[ProcessedElement],
        already_suppressed: &HashSet<(&'static str, u64)>,
    ) -> PrescanResult {
        prescan_serving(elements, already_suppressed, |_| Ok(TRIANGLE.into()))
    }

    fn prescan_serving(
        elements: &[ProcessedElement],
        already_suppressed: &HashSet<(&'static str, u64)>,
        glb: impl Fn(u64) -> Result<Vec<u8>, FetchError> + Sync,
    ) -> PrescanResult {
        prescan_with(elements, already_suppressed, 0.0, 1.0, |id| {
            let info = serde_json::from_str(&format!("{{\"id\": {id}}}")).unwrap();
            Ok((glb(id)?, info))
        })
    }

    #[test]
    fn an_unreviewed_model_leaves_the_map_as_it_is() {
        use crate::models_3d::footprint::tests::{around_turned, ring, TURNED};
        let placed = |id: &str| {
            let mut elements = around_turned();
            elements.push(ring(1, &TURNED, &[("3dmr", id), ("building", "yes")]));
            let asked = std::sync::atomic::AtomicUsize::new(0);
            let result = prescan_serving(&elements, &HashSet::new(), |_| {
                asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(TRIANGLE.into())
            });
            let hidden = result.suppressed_ids.len();
            (asked.into_inner(), result.placement_count(), hidden)
        };
        assert_eq!(placed("109"), (0, 0, 0));
        assert_eq!(placed("120"), (1, 1, 4));
    }

    #[test]
    fn a_model_that_cannot_be_had_leaves_its_building_standing() {
        use crate::models_3d::footprint::tests::{around_turned, ring, TURNED};
        let mut elements = around_turned();
        elements.push(ring(1, &TURNED, &[("3dmr", "120"), ("building", "yes")]));
        let too_long = || [TRIANGLE.as_bytes(), &[b' '; 1 << 20]].concat();
        let empty = TRIANGLE.replace("\"nodes\": [0]", "\"nodes\": []");
        let served: [&(dyn Fn() -> Result<Vec<u8>, FetchError> + Sync); 4] = [
            &|| Err(FetchError::Failed("reset".into())),
            &|| Err(FetchError::Absent("404".into())),
            &|| Ok(too_long()),
            &|| Ok(empty.clone().into()),
        ];
        for (i, serve) in served.iter().enumerate() {
            let result = prescan_serving(&elements, &HashSet::new(), |_| serve());
            assert_eq!(result.placement_count(), 0, "{i}");
            assert!(result.suppressed_ids.is_empty(), "{i}");
        }
    }

    #[test]
    fn parses_numeric_direction() {
        assert_eq!(parse_direction("0"), Some(0.0));
        assert_eq!(parse_direction("180"), Some(180.0));
        assert_eq!(parse_direction(" 270 "), Some(270.0));
        assert_eq!(parse_direction("450"), Some(90.0));
    }

    #[test]
    fn parses_cardinal_direction() {
        assert_eq!(parse_direction("N"), Some(0.0));
        assert_eq!(parse_direction("east"), Some(90.0));
        assert_eq!(parse_direction("SW"), Some(225.0));
        assert_eq!(parse_direction("nnw"), Some(337.5));
        assert_eq!(parse_direction("bogus"), None);
    }

    #[test]
    fn bbox_contains_inside_outside() {
        let b = Bbox {
            min_x: 0,
            min_z: 0,
            max_x: 10,
            max_z: 10,
        };
        assert!(b.contains(5, 5));
        assert!(b.contains(0, 0));
        assert!(b.contains(10, 10));
        assert!(!b.contains(-1, 5));
        assert!(!b.contains(5, 11));
    }

    #[test]
    fn prescan_suppresses_building_inside_3dmr_footprint() {
        use crate::osm_parser::{ProcessedNode, ProcessedWay};
        use std::collections::HashMap as StdMap;

        let mk_node = |id: u64, x: i32, z: i32| ProcessedNode {
            id,
            tags: Default::default(),
            x,
            z,
        };
        let mk_way = |id: u64, nodes: Vec<ProcessedNode>, tags: StdMap<String, String>| {
            ProcessedWay { id, nodes, tags }
        };

        // 3DMR-tagged way: square (0..100, 0..100)
        let mut tagged_tags = StdMap::new();
        tagged_tags.insert("3dmr".to_string(), "120".to_string());
        tagged_tags.insert("building".to_string(), "yes".to_string());
        let tagged = ProcessedElement::Way(mk_way(
            1,
            vec![
                mk_node(10, 0, 0),
                mk_node(11, 100, 0),
                mk_node(12, 100, 100),
                mk_node(13, 0, 100),
            ],
            tagged_tags,
        ));

        // Building inside the footprint — should be suppressed by spatial pass.
        let mut inside_tags = StdMap::new();
        inside_tags.insert("building".to_string(), "yes".to_string());
        let inside = ProcessedElement::Way(mk_way(
            2,
            vec![
                mk_node(20, 40, 40),
                mk_node(21, 60, 40),
                mk_node(22, 60, 60),
                mk_node(23, 40, 60),
            ],
            inside_tags,
        ));

        // Building well outside — must not be suppressed.
        let mut outside_tags = StdMap::new();
        outside_tags.insert("building".to_string(), "yes".to_string());
        let outside = ProcessedElement::Way(mk_way(
            3,
            vec![
                mk_node(30, 500, 500),
                mk_node(31, 510, 500),
                mk_node(32, 510, 510),
                mk_node(33, 500, 510),
            ],
            outside_tags,
        ));

        // A road inside the footprint — must not be suppressed (only buildings).
        let mut road_tags = StdMap::new();
        road_tags.insert("highway".to_string(), "service".to_string());
        let road = ProcessedElement::Way(mk_way(
            4,
            vec![mk_node(40, 20, 20), mk_node(41, 80, 80)],
            road_tags,
        ));

        let result = prescan_stubbed(&[tagged, inside, outside, road], &HashSet::new());
        assert!(
            result.suppressed_ids.contains(&("way", 1)),
            "tagged element suppressed"
        );
        assert!(
            result.suppressed_ids.contains(&("way", 2)),
            "building inside footprint suppressed"
        );
        assert!(
            !result.suppressed_ids.contains(&("way", 3)),
            "building outside footprint NOT suppressed"
        );
        assert!(
            !result.suppressed_ids.contains(&("way", 4)),
            "road NOT suppressed"
        );
        assert_eq!(result.placement_count(), 1);
    }

    #[test]
    fn a_turned_landmark_keeps_its_neighbours() {
        use crate::models_3d::footprint::tests::{around_turned, ring, TURNED};
        let mut elements = around_turned();
        elements.push(ring(1, &TURNED, &[("3dmr", "120"), ("building", "yes")]));
        let result = prescan_stubbed(&elements, &HashSet::new());
        assert_eq!(result.placement_count(), 1);
        let hidden = [("way", 1), ("way", 2), ("way", 3), ("way", 4)];
        assert_eq!(result.suppressed_ids, hidden.into());
    }
}
