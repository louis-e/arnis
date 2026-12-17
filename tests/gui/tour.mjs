// The first-start tour (src/gui/js/tour.js): who is new to Arnis, and Pip's frames.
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

assert.strictEqual((await load({})).wantsTour(false), true, 'a computer that never ran Arnis gets the tour');
assert.strictEqual((await load({ 'telemetry-consent': 'false' })).wantsTour(false), false, 'a telemetry answer means Arnis ran before');
assert.strictEqual((await load({ 'arnis-new-mc-version': '{"starts":2}' })).wantsTour(false), false, 'a NEW badge record means Arnis ran before');
assert.strictEqual((await load({ 'arnis-tour': 'declined' })).wantsTour(false), false, 'the tour is offered once');
assert.strictEqual((await load({ 'arnis-tour': 'declined' })).wantsTour(true), true, 'ARNIS_FRESH_START shows it again');
assert.strictEqual((await load({ selectedTileTheme: 'globe' })).wantsTour(false), true, 'the map frame writing its theme first does not count');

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
