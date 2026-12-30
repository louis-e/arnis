// Run: node tests/gui/generation-options.mjs
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {
  DISASTER_GROUND_LEVEL, MICRO_TREE_MAX_SCALE, OBJECT_SKIP_SCALE, generationLimits,
} from '../../src/gui/js/generation-options.js';

// Keep the UI thresholds aligned with the actual generator.
const read = (file) => fs.readFileSync(new URL('../../src/' + file, import.meta.url), 'utf8');
for (const [file, constants] of [
  ['args.rs', { OBJECT_SKIP_SCALE, DISASTER_GROUND_LEVEL }],
  ['element_processing/tree.rs', { MICRO_TREE_MAX_SCALE }],
]) {
  const rust = read(file);
  for (const [name, value] of Object.entries(constants)) {
    const literal = rust.match(new RegExp('const ' + name + ': \\w+ = ([0-9.-]+);'));
    assert.equal(Number(literal?.[1]), value, name);
  }
}

const limits = (options = {}) => generationLimits({
  earth: true, mode: 'geo-terrain', scale: 1, buildings: true,
  legacyTrees: false, ruins: false, ...options,
});
assert.ok(Object.values(limits()).every((v) => v === null));
assert.equal(limits({ mode: 'geo-only' }).elevation, 'reason_flat');

const tiny = limits({ scale: 0.29 });
assert.equal(tiny.osm, 'reason_scale_objects');
assert.equal(tiny.walls, tiny.osm);
assert.equal(tiny.fields, null, 'land cover still includes farmland');
assert.equal(limits({ scale: 0.3 }).objects, null);
assert.equal(limits({ scale: 0.3 }).treePack, 'reason_scale_trees');
assert.equal(limits({ scale: 0.35 }).treePack, null);
assert.equal(limits({ legacyTrees: true }).treePack, 'reason_legacy');
assert.equal(limits({ ruins: true }).christmas, 'reason_ruins');

const terrain = limits({ mode: 'terrain-only' });
assert.equal(terrain.osm, null, 'water and nature are read from the map');
for (const key of ['objects', 'footprints', 'fields', 'walls', 'details', 'christmas']) {
  assert.equal(terrain[key], 'reason_terrain_only', key);
}
const blueprint = limits({ mode: 'blueprint' });
assert.equal(blueprint.footprints, null);
assert.equal(blueprint.fields, null);
assert.equal(blueprint.objects, null, 'roads are drawn on a blueprint');
assert.equal(blueprint.walls, 'reason_blueprint');
assert.equal(blueprint.details, 'reason_blueprint');
assert.equal(limits({ mode: 'blueprint', scale: 0.25 }).fields, 'reason_scale_objects');

const noBuildings = limits({ buildings: false });
assert.equal(noBuildings.footprints, 'reason_buildings');
assert.equal(noBuildings.walls, 'reason_buildings');
assert.equal(noBuildings.details, null, 'other props can still be placed');
const planet = limits({ earth: false, mode: 'terrain-only', scale: 0.002 });
assert.equal(planet.elevation, null);
for (const key of ['osm', 'fields', 'objects', 'treePack', 'walls']) {
  assert.equal(planet[key], 'reason_earth', key);
}
console.log('generation-options: ok');
