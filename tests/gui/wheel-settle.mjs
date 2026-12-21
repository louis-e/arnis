// Run: node tests/gui/wheel-settle.mjs
// Where the map's zoom comes to rest after the wheel (settleZoom in src/gui/js/bbox.js): on a quarter
// level, always on in the direction it was turned.
import assert from 'node:assert';
import { readFileSync } from 'node:fs';

const js = readFileSync(new URL('../../src/gui/js/bbox.js', import.meta.url), 'utf8');
const source = js.match(/^function settleZoom\([\s\S]*?^}/m)[0];
const settleZoom = new Function(`${source}; return settleZoom;`)();
const notch = (px) => px / 180;

// One slow notch of a mouse on a Mac (4 px) is a step, not a spring back.
assert.strictEqual(settleZoom(14, 14 + notch(4)), 14.25);
assert.strictEqual(settleZoom(14, 14 - notch(4)), 13.75);
// One notch on Windows (100 px) stays half a level.
assert.strictEqual(settleZoom(14, 14 + notch(100)), 14.5);
assert.strictEqual(settleZoom(14, 14 - notch(100)), 13.5);
// From between two quarter levels, to the next one.
assert.strictEqual(settleZoom(13.1, 13.11), 13.25);
assert.strictEqual(settleZoom(13.1, 13.09), 13);
// Turned in and all the way back: where it was.
assert.strictEqual(settleZoom(14, 14), 14);

for (let from = 5; from < 9; from += 0.05) {
  for (let by = -3; by <= 3; by += 0.013) {
    const to = from + by, rest = settleZoom(from, to), way = Math.sign(by);
    assert.strictEqual(rest * 4, Math.round(rest * 4), 'on a quarter level');
    assert.ok((rest - from) * way > 0, `${from} to ${to} rests at ${rest}: on from where it began`);
    assert.ok((rest - to) * way >= -0.0601, `${from} to ${to} rests at ${rest}: no visible way back`);
    assert.ok(Math.abs(rest - to) <= 0.2501, `${from} to ${to} rests at ${rest}: close by`);
  }
}
console.log('wheel settle: ok');
