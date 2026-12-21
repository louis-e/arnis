// Run: node tests/gui/moon-spot.mjs
// Where the Moon goes beside the globe (beside in src/gui/js/globe.js): always in view and clear of
// the page's boxes at rest, and on one smooth path as the globe turns, not to and fro.
import assert from 'node:assert';
import { readFileSync } from 'node:fs';

const js = readFileSync(new URL('../../src/gui/js/globe.js', import.meta.url), 'utf8');
const source = ['wrapLng', 'beside'].map((name) => js.match(new RegExp(`^  function ${name}\\([\\s\\S]*?^  }`, 'm'))[0]).join('\n');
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
  for (const out of [1.35, 2.7]) {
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
  // Zoomed in a little, the room beside the globe is narrow: it keeps to a corner it found, and with
  // no room at all it stays in its real direction, for the most part out of view.
  for (const zoom of [0.75, 1.1, 1.3, 1.6, 1.9]) {
    const r = v.r * zoom, b = size(r), memo = {};
    const seen = (q) => q.x > -b && q.x < v.w + b && q.y > -b && q.y < v.h + b;
    let last = null, went = null, jumps = 0, under = 0, trembles = 0;
    for (let i = 0; i <= 720; i++) {
      // How far out it would be changes as the globe turns, too.
      const a = (i * Math.PI) / 360, reach = r * (1.3 + 1.2 * Math.abs(Math.sin(a * 1.7)));
      const p = beside(v.w, v.h, cx, v.cy, r, a, Math.max(reach, r + b * 2.5), b, v, memo);
      if (last && (seen(p) || seen(last))) {
        const go = [p.x - last.x, p.y - last.y], far = Math.hypot(...go);
        if (far > 25) jumps++;
        if (went && far > 1 && Math.hypot(...went) > 1 && go[0] * went[0] + go[1] * went[1] < -0.5 * far * Math.hypot(...went)) trembles++;
        went = go;
      }
      if (seen(p) && boxes.some((x) => p.x + b > x.left && p.x - b < x.right && p.y + b > x.top && p.y - b < x.bottom)) under++;
      last = p;
    }
    assert.ok(jumps <= 12, `${name}, zoomed ${zoom}: ${jumps} jumps in a turn`);
    assert.ok(trembles <= 2, `${name}, zoomed ${zoom}: trembles ${trembles} times in a turn`);
    assert.ok(under <= 60, `${name}, zoomed ${zoom}: under a box in ${under} of 721 frames`);
  }
  // Zooming in, it does not try one corner after the other: about three hops until it is gone.
  let hops = 0;
  for (let deg = 0; deg < 360; deg += 15) {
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
  assert.ok(hops <= 72, `${name}: ${hops} hops over 24 zooms`);
}

// The Earth beside the Moon, the way back: too large to fit in a small map, it stays partly in view.
{
  const v = views['Classic 1000x650'];
  const er = v.r * 0.36;
  const p = beside(v.w, v.h, v.w / 2, v.cy, v.r, Math.atan2(-0.45, -1.55), v.r * 1.62, er, v, {});
  assert.ok(p.x + er > v.tools.right + 10, 'the Earth shows beside the tools');
}
console.log('moon-spot ok');
