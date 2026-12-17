// The first-start tour (src/gui/js/tour.js): who gets it, who counts as new (first-start.js), and Pip's frames.
import assert from 'node:assert';

const fakeStorage = (entries) => {
  const map = new Map(Object.entries(entries));
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    key: (i) => [...map.keys()][i] ?? null,
    get length() { return map.size; },
  };
};

let n = 0;
const load = async (entries) => {
  globalThis.localStorage = fakeStorage(entries);
  return import(`../../src/gui/js/tour.js?case=${++n}`);
};
const { neverRanBefore } = await import('../../src/gui/js/first-start.js');

assert.strictEqual(neverRanBefore(fakeStorage({})), true, 'a computer that never ran Arnis');
assert.strictEqual(neverRanBefore(fakeStorage({ 'telemetry-consent': 'false' })), false, 'a telemetry answer means Arnis ran before');
assert.strictEqual(neverRanBefore(fakeStorage({ 'arnis-new-mc-version': '{"starts":2}' })), false, 'a NEW badge record means Arnis ran before');
assert.strictEqual(neverRanBefore(fakeStorage({ selectedTileTheme: 'globe' })), true, 'the map frame writing its theme first does not count');

const tourMod = await load({});
assert.strictEqual(tourMod.wantsTour(fakeStorage({})), true, 'offered on a new computer');
assert.strictEqual(tourMod.wantsTour(fakeStorage({ 'telemetry-consent': 'true', 'arnis-settings': '{}' })), true, 'and once to everyone who used Arnis before');
assert.strictEqual(tourMod.wantsTour(fakeStorage({ 'arnis-tour': 'declined' })), false, 'but only once');

const { pipSprite } = await load({});
const sizes = new Set();
for (const [name, rows] of Object.entries(pipSprite.frames)) {
  sizes.add(`${rows[0].length}x${rows.length}`);
  for (const row of rows) {
    assert.strictEqual(row.length, rows[0].length, `${name}: every row is as wide`);
    for (const ch of row) assert.ok(ch === '.' || pipSprite.palette[ch], `${name}: "${ch}" is a palette colour`);
  }
}
assert.strictEqual(sizes.size, 1, 'all frames are the same size, so the animation does not jump');
console.log('tour: ok');
