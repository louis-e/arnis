// Run: node tests/gui/moon-spot.mjs
// Where the Moon goes beside the globe (beside in src/gui/js/globe.js): always in view and clear of
// the page's boxes at rest, and on one smooth path as the globe turns, not to and fro.
import assert from 'node:assert';
import { readFileSync } from 'node:fs';

const js = readFileSync(new URL('../../src/gui/js/globe.js', import.meta.url), 'utf8');
const source = js.match(/^  function beside\([\s\S]*?^  }/m)[0];
const beside = new Function('RAD', `${source}; return beside;`)(Math.PI / 180);

// The map's box, the globe at rest in it and what lies over it, as the window has them.
const box = (left, top, right, bottom) => ({ left, top, right, bottom });
const views = {
  'Explorer 1000x650': { w: 1000, h: 650, cy: 337, r: 255, card: box(648, 12, 988, 206), tools: box(12, 12, 52, 330), avoid: [box(12, 604, 320, 638)], top: 70, bottom: 46 },
  'Explorer 1920x1080': { w: 1920, h: 1080, cy: 552, r: 470, card: box(1568, 12, 1908, 206), tools: box(12, 12, 52, 330), avoid: [box(12, 1034, 320, 1068)], top: 70, bottom: 46 },
  // On an upright screen the globe at rest is wider than the window.
  'Explorer 1000x1400': { w: 1000, h: 1400, cy: 712, r: 640, card: box(648, 12, 988, 206), tools: box(12, 12, 52, 330), avoid: [box(12, 1354, 320, 1388)], top: 70, bottom: 46 },
  'Classic 1000x650': { w: 630, h: 496, cy: 266, r: 209, tools: box(10, 10, 50, 282), avoid: [box(372, 10, 620, 44)] },
  'Classic 1600x900': { w: 1008, h: 742, cy: 371, r: 347, tools: box(10, 10, 50, 282), avoid: [box(750, 10, 998, 44)] },
};
const size = (r) => Math.min(44, Math.max(7, r * 0.16));

for (const [name, v] of Object.entries(views)) {
  const cx = v.w / 2;
  const br = size(v.r);
  const boxes = [v.card, v.tools, ...v.avoid].filter(Boolean);
  for (const out of [1.35, 1.8, 2.7]) {
    for (const way of [1, -1]) {
      const memo = {};
      let last = null, jumps = 0, turns = 0, heading = 0;
      // A turn and a quarter, a quarter of a degree a frame.
      for (let i = 0; i <= 1800; i++) {
        const a = (way * i * Math.PI) / 720;
        const p = beside(v.w, v.h, cx, v.cy, v.r, a, Math.max(v.r * out, v.r + br * 2.5), br, v, memo);
        const tag = `${name}, ${out}, at ${way * i / 4} degrees`;
        assert.ok(p.x - br >= 9 && p.x + br <= v.w - 9 && p.y - br >= 9 && p.y + br <= v.h - 9, tag + ': out of view');
        assert.ok(Math.hypot(p.x - cx, p.y - v.cy) > v.r + br, tag + ': on the globe');
        for (const b of boxes) assert.ok(p.x + br <= b.left || p.x - br >= b.right || p.y + br <= b.top || p.y - br >= b.bottom, tag + ': under a box');
        if (last) {
          if (Math.hypot(p.x - last.x, p.y - last.y) > 15) jumps++;
          // The way it goes round the globe.
          const step = Math.atan2(p.y - v.cy, p.x - cx) - Math.atan2(last.y - v.cy, last.x - cx);
          const round = Math.abs(step) > 0.002 && Math.abs(step) < Math.PI ? Math.sign(step) : 0;
          if (round && heading && round !== heading) turns++;
          heading = round || heading;
        }
        last = p;
      }
      // It changes sides where a box or the window's edge is in its way, a few times a turn.
      assert.ok(jumps <= 8, `${name}, ${out}: ${jumps} jumps in a turn`);
      assert.ok(turns <= 8, `${name}, ${out}: back and forth ${turns} times`);
    }
  }
  // Zoomed in, it does not try one corner after the other: two hops at most until it is gone.
  let hops = 0;
  for (let deg = 0; deg < 360; deg += 5) {
    const memo = {};
    let last = null;
    for (let r = v.r; r < v.w; r *= 1.004) {
      const b = size(r);
      const p = beside(v.w, v.h, cx, v.cy, r, (deg * Math.PI) / 180, Math.max(r * 1.8, r + b * 2.5), b, v, memo);
      const seen = (q) => q.x > -b && q.x < v.w + b && q.y > -b && q.y < v.h + b;
      if (last && (seen(p) || seen(last)) && Math.hypot(p.x - last.x, p.y - last.y) > 25) hops++;
      last = p;
    }
  }
  assert.ok(hops <= 144, `${name}: ${hops} hops over 72 zooms`);
}
console.log('moon-spot ok');
