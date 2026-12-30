// Run: node tests/gui/explorer-start.mjs
// The script in index.html that sets the layout before the first paint: a Classic picked by 3.5.0 becomes
// Explorer once, with every other setting kept; Classic picked after that stays.
import assert from 'node:assert';
import fs from 'node:fs';

const html = fs.readFileSync(new URL('../../src/gui/index.html', import.meta.url), 'utf8');
const script = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((m) => m[1]).find((s) => s.includes('arnis-explorer-start'));
assert.ok(script, 'the script is in index.html');

// One start on `store`; true when the page opens in Explorer.
const start = (store) => {
  const classes = new Set();
  const localStorage = { getItem: (k) => (k in store ? store[k] : null), setItem: (k, v) => { store[k] = String(v); } };
  new Function('localStorage', 'document', script)(localStorage, { body: { classList: { add: (c) => classes.add(c) } } });
  return classes.has('map-first');
};
const settings = (values) => JSON.stringify({ version: 1, values });

const classic = { 'arnis-settings': settings({ 'interior-toggle': true, 'layout-select': 'classic' }) };
assert.equal(start(classic), true, 'Classic from 3.5.0 opens in Explorer');
assert.deepEqual(JSON.parse(classic['arnis-settings']), { version: 1, values: { 'interior-toggle': true } }, 'the rest is kept');
classic['arnis-settings'] = settings({ 'layout-select': 'classic' });
assert.equal(start(classic), false, 'Classic picked again stays');
assert.equal(start(classic), false, 'on every later start');

const fresh = {};
assert.equal(start(fresh), true, 'a new computer opens in Explorer');
assert.ok(!('arnis-settings' in fresh), 'and no settings are written for it');
fresh['arnis-settings'] = settings({ 'layout-select': 'classic' });
assert.equal(start(fresh), false, 'its first pick of Classic stays');

const broken = { 'arnis-settings': 'not json' };
const newer = JSON.stringify({ version: 2, values: { 'layout-select': 'classic' } });
const future = { 'arnis-settings': newer };
assert.equal(start(future), true, 'unknown schema starts with defaults');
assert.equal(future['arnis-settings'], newer, 'no layout migration of newer settings');
start(broken);
assert.equal(broken['arnis-settings'], 'not json', 'unreadable settings are left to settings-store.js');
console.log('explorer-start ok');
