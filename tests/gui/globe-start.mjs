// Run: node tests/gui/globe-start.mjs
// The script in index.html that runs before the map loads: a map saved by an earlier version becomes the
// globe once, with everything else kept; a map picked after that stays.
import assert from 'node:assert';
import fs from 'node:fs';

const html = fs.readFileSync(new URL('../../src/gui/index.html', import.meta.url), 'utf8');
const script = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((m) => m[1]).find((s) => s.includes('arnis-globe-start'));
assert.ok(script, 'the script is in index.html');
assert.ok(html.indexOf('arnis-globe-start') < html.indexOf('maps.html'), 'and runs before the map is loaded');

// One start on `store`; the theme the map then opens in, as bbox.js and main.js read it.
const start = (store) => {
  const classes = new Set();
  const localStorage = {
    getItem: (k) => (k in store ? store[k] : null),
    setItem: (k, v) => { store[k] = String(v); },
    removeItem: (k) => { delete store[k]; },
  };
  new Function('localStorage', 'document', script)(localStorage, { documentElement: { classList: { add: (c) => classes.add(c) } } });
  const theme = store.selectedTileTheme || 'globe';
  assert.equal(classes.has('globe-boot'), theme === 'globe', 'space shows before the globe only');
  return theme;
};

for (const saved of ['osm', 'esri-imagery', 'custom', 'globe']) {
  const store = { selectedTileTheme: saved, customTileUrl: 'https://tiles.example/{z}/{x}/{y}.png', 'arnis-settings': '{"version":1}' };
  assert.equal(start(store), 'globe', saved + ' from an earlier version opens as the globe');
  assert.equal(store.customTileUrl, 'https://tiles.example/{z}/{x}/{y}.png', 'the custom source is kept');
  assert.equal(store['arnis-settings'], '{"version":1}', 'and the settings');
  store.selectedTileTheme = 'osm';
  assert.equal(start(store), 'osm', 'a map picked after that stays');
  assert.equal(start(store), 'osm', 'on every later start');
}

const fresh = {};
assert.equal(start(fresh), 'globe', 'a new computer opens on the globe');
fresh.selectedTileTheme = 'osm';
assert.equal(start(fresh), 'osm', 'its first pick stays');
console.log('globe-start ok');
