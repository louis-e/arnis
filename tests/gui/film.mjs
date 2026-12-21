// Run: node tests/gui/film.mjs
// GitHub's film (src/gui/js/film.js): offered once, from the fifth world on, while it builds if there is
// time to watch it, else after it; and its camera on the map (film-camera.js): the drawing, and that it
// shows only far zoomed in.
import assert from 'node:assert';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { worldsDone, countWorld, markFilmSeen, filmDueWhileBuilding, filmDueAfterWorld } from '../../src/gui/js/film.js';

const fakeStorage = (entries = {}) => {
  const map = new Map(Object.entries(entries));
  return { getItem: (k) => (map.has(k) ? map.get(k) : null), setItem: (k, v) => map.set(k, String(v)) };
};
const LONG = 600, SETTLED = 20000;

const store = fakeStorage();
assert.strictEqual(worldsDone(store), 0);
for (let done = 0; done < 4; done++) {
  assert.strictEqual(filmDueWhileBuilding(LONG, SETTLED, store), false, `not while world ${done + 1} builds`);
  countWorld(store);
  assert.strictEqual(filmDueAfterWorld(store), false, `not after world ${done + 1}`);
}
assert.strictEqual(worldsDone(store), 4, 'counted across sessions');
assert.strictEqual(filmDueWhileBuilding(LONG, SETTLED, store), true, 'while the fifth builds');
assert.strictEqual(filmDueWhileBuilding(119, SETTLED, store), false, 'not without time to watch all of it');
assert.strictEqual(filmDueWhileBuilding(LONG, 3000, store), false, 'not on the first, jumpy estimates');
countWorld(store);
assert.strictEqual(filmDueAfterWorld(store), true, 'after the fifth, if it built too fast');
markFilmSeen(store);
assert.strictEqual(filmDueWhileBuilding(LONG, SETTLED, store), false, 'once ever');
assert.strictEqual(filmDueAfterWorld(store), false, 'once ever');

assert.strictEqual(worldsDone(fakeStorage({ 'arnis-worlds-done': 'x' })), 0, 'a broken count starts over');
const broken = { getItem() { throw new Error('denied'); }, setItem() { throw new Error('denied'); } };
countWorld(broken);
markFilmSeen(broken);
assert.strictEqual(filmDueAfterWorld(broken), false, 'storage that throws: never offered, never an error');

// The camera's rows are as wide as they are drawn, in colours it has.
let clicked = null;
const el = { style: {}, addEventListener: (_, f) => (clicked = f), getBoundingClientRect: () => ({ left: 10, top: 20, width: 36, height: 36 }) };
const marker = { addTo: (m) => (m.shown = true), remove: () => (map.shown = false) };
const map = {
  zoom: 4, shown: false, dragged: false,
  getZoom: () => map.zoom, hasLayer: () => map.shown, on: (_, f) => (map.zoomed = f), dragging: { moved: () => map.dragged },
};
const ctx = {
  window: {},
  document: { createElement: (tag) => (tag === 'canvas' ? { getContext: () => ({ fillRect() {} }), toDataURL: () => 'data:,' } : el) },
  L: { marker: () => marker, divIcon: () => ({}) },
};
vm.runInNewContext(readFileSync(new URL('../../src/gui/js/film-camera.js', import.meta.url), 'utf8'), ctx);
const camera = ctx.window.arnisFilmCamera;
const { COLOURS, REELS, BODY, W } = camera.art;
assert.strictEqual(REELS[0].length, REELS[1].length, 'both turns of the reels are as tall');
for (const row of [...REELS[0], ...REELS[1], ...BODY]) {
  assert.strictEqual(row.length, W, `"${row}" is ${W} wide`);
  for (const ch of row) assert.ok(ch === '.' || COLOURS[ch], `"${ch}" is a colour`);
}

let tool = false, found = [];
camera.attach(map, { busy: () => tool, onFound: (spot) => found.push(spot) });
const at = (zoom) => { map.zoom = zoom; map.zoomed(); return map.shown; };
assert.deepStrictEqual([4, 10, 13, 15, 15.75, 16, 19, 15].map(at), [false, false, false, false, false, true, true, false], 'only once the park fills the map');
const click = { stopPropagation() {} };
tool = true;
clicked(click);
tool = false;
map.dragged = true;
clicked(click);
assert.strictEqual(found.length, 0, 'not while a tool is in use, nor at the end of a drag');
map.dragged = false;
clicked(click);
assert.strictEqual(JSON.stringify(found), '[{"x":28,"y":38}]', 'found, at its middle');
console.log('film: ok');
