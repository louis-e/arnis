// Keep in step with Args::skip_osm, Args::skip_objects and apply_mode_defaults.
// Terrain only still uses OSM for water and nature. Blueprint still uses
// building footprints (including Overture) and roads.
export const DISASTER_GROUND_LEVEL = -40;
export const OBJECT_SKIP_SCALE = 0.3;
// Below this point tree.rs builds micro-trees without consulting a model.
export const MICRO_TREE_MAX_SCALE = 0.35;

export function generationLimits({ earth, mode, scale, buildings, legacyTrees, ruins }) {
  const earthOnly = earth ? null : 'reason_earth';
  const osm = earthOnly || (scale < OBJECT_SKIP_SCALE ? 'reason_scale_objects' : null);
  const objects = osm || (mode === 'terrain-only' ? 'reason_terrain_only' : null);
  const details = objects || (mode === 'blueprint' ? 'reason_blueprint' : null);
  const footprints = objects || (buildings ? null : 'reason_buildings');
  // Cropland also comes from land cover, even where we skip OSM. In a
  // blueprint only the mapped fields survive the natural cover pass.
  const fields = mode === 'blueprint' || mode === 'terrain-only' ? objects : earthOnly;
  return {
    osm, objects, details, footprints, fields,
    walls: details || footprints,
    elevation: earth && mode === 'geo-only' ? 'reason_flat' : null,
    treePack: earthOnly || (legacyTrees ? 'reason_legacy'
      : scale < MICRO_TREE_MAX_SCALE ? 'reason_scale_trees' : null),
    christmas: details || (ruins ? 'reason_ruins' : null),
  };
}
