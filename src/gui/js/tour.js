// The first-start tour: Pip, a small pixel parrot, offers to show the way around and then points
// at the four things that make a world. Offered once, on the first start of a version that has it;
// Settings > About replays it.

const TOUR_KEY = 'arnis-tour';

// ---------- Pip ----------

const PALETTE = {
  K: '#2a1d14', Y: '#fecc44', y: '#e9a92c', L: '#fff1a6', O: '#ff9238', W: '#ffffff', E: '#161616',
  B: '#4a4542', b: '#2f2b29', G: '#46b45f', g: '#2b8a47', U: '#3d82d8', u: '#2a5ea8', F: '#9a8a80', P: '#ff7a59',
};

const PIP = [
  '......................',
  '.........KKKK.........',
  '.......KKOOOOKK.......',
  '......KOOLLOOOOK......',
  '.....KOOLOOOOOOOK.....',
  '.....KOOOOOOWWWOOK....',
  '....KOOOOOOWWEEWOK....',
  '....KYOOOOOWWEEWOKKK..',
  '...KYYOOOPPOWWWOKBBBK.',
  '...KYYYOOPPOOOOOKBBbK.',
  '..KYYYYYOOOOOOOKbBbK..',
  '..KYYYYYYYYYYYYKKbK...',
  '..KYYYYYGGYYYYYYKK....',
  '.KYYYYGGGGGYYYYYK.....',
  '.KYYYGGgGGGGYYYYK.....',
  '.KYYGGgGGgGGYYYyK.....',
  '.KYyGgGGgGGUUYyyK.....',
  '..KyGGgGUUUUuyyK......',
  '..KKyGUUUuuuKKK.......',
  '.KUUKKUUuuKK..........',
  'KUUuKK.KFK.KFK........',
  'KKKK...KFFK.KFFK......',
];

const PIP_WING = [
  '......................',
  '.........KKKK.........',
  '.......KKOOOOKK.......',
  '..KKK.KOOLLOOOOK......',
  '.KGGGKOOLOOOOOOOK.....',
  'KGGgGGKOOOOOWWWOOK....',
  'KGgGGgKOOOOWWEEWOK....',
  'KUGgGGgKOOOWWEEWOKKK..',
  'KUUGgGGKOOPPWWWOKBBBK.',
  '.KUUGGgKOPPOOOOOKBBbK.',
  '..KUUUGKOOOOOOOKbBbK..',
  '..KKUUUKYYYYYYYKKbK...',
  '..KYKKKYYYYYYYYYKK....',
  '.KYYYYYYYYYYYYYYK.....',
  '.KYYYYYYYYYYYYYYK.....',
  '.KYYYYYYYYYYYYYyK.....',
  '.KYyYYYYYYYYYYyyK.....',
  '..KyYYYYYYYYYyyK......',
  '..KKyyyyyyyyyKK.......',
  '.KUUKKKKKKKKK.........',
  'KUUuKK.KFK.KFK........',
  'KKKK...KFFK.KFFK......',
];

const patch = (rows, changes) => rows.map((row, i) => changes[i] || row);
const FRAMES = {
  base: PIP,
  wing: PIP_WING,
  blink: patch(PIP, {
    5: '.....KOOOOOOOOOOOK....',
    6: '....KOOOOOOOOOOOOK....',
    7: '....KYOOOOOKKKKKOKKK..',
    8: '...KYYOOOPPOOOOOKBBBK.',
  }),
  talk: patch(PIP, {
    10: '..KYYYYYOOOOOOOKPKKK..',
    11: '..KYYYYYYYYYYYYKbbbK..',
    12: '..KYYYYYGGYYYYYYKKK...',
  }),
};
const PIXEL = 3;
const SIZE = 22 * PIXEL;

function paint(rows, scale) {
  const c = document.createElement('canvas');
  c.width = rows[0].length * scale;
  c.height = rows.length * scale;
  const g = c.getContext('2d');
  rows.forEach((row, y) => {
    for (let x = 0; x < row.length; x++) {
      const colour = PALETTE[row[x]];
      if (!colour) continue;
      g.fillStyle = colour;
      g.fillRect(x * scale, y * scale, scale, scale);
    }
  });
  return c;
}

const ease = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);

class Pip {
  constructor(root, label) {
    this.reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    this.wrap = document.createElement('div');
    this.wrap.className = 'tour-pip';
    this.wrap.setAttribute('role', 'img');
    this.wrap.setAttribute('aria-label', label);
    this.body = document.createElement('div');
    this.body.className = 'tour-pip-body';
    this.canvas = document.createElement('canvas');
    const dpr = Math.min(3, window.devicePixelRatio || 1);
    this.canvas.width = SIZE * dpr;
    this.canvas.height = SIZE * dpr;
    this.body.appendChild(this.canvas);
    this.wrap.appendChild(this.body);
    root.appendChild(this.wrap);
    this.frames = {};
    for (const [name, rows] of Object.entries(FRAMES)) this.frames[name] = paint(rows, PIXEL * dpr);
    this.x = -SIZE;
    this.y = window.innerHeight;
    this.flight = null;
    this.talkUntil = 0;
    this.waveUntil = 0;
    this.blinkAt = performance.now() + 1500;
    this.shown = '';
    this.place(this.x, this.y);
    this.loop = this.loop.bind(this);
    this.raf = requestAnimationFrame(this.loop);
  }

  place(x, y, tilt = 0, flip = false) {
    this.x = x;
    this.y = y;
    this.wrap.style.transform = `translate(${x}px, ${y}px) rotate(${tilt}deg) scaleX(${flip ? -1 : 1})`;
  }

  show(name) {
    if (this.shown === name) return;
    this.shown = name;
    const g = this.canvas.getContext('2d');
    g.clearRect(0, 0, this.canvas.width, this.canvas.height);
    g.drawImage(this.frames[name], 0, 0);
  }

  loop(now) {
    this.raf = requestAnimationFrame(this.loop);
    const f = this.flight;
    if (f) {
      const k = Math.min(1, (now - f.start) / f.duration);
      const e = ease(k);
      const x = f.x0 + (f.x1 - f.x0) * e + f.nx * Math.sin(Math.PI * e) * f.arc;
      const y = f.y0 + (f.y1 - f.y0) * e + f.ny * Math.sin(Math.PI * e) * f.arc;
      // Leaning into the flight, level again as it lands.
      const tilt = Math.sin(Math.PI * k) * (f.x1 < f.x0 ? 10 : -10);
      this.place(x, y, tilt, f.x1 < f.x0 && k < 0.92);
      this.show(Math.floor((now - f.start) / 85) % 2 ? 'wing' : 'base');
      if (k >= 1) {
        this.flight = null;
        this.place(f.x1, f.y1);
        this.wrap.classList.add('is-perched');
        f.done();
      }
      return;
    }
    if (now < this.waveUntil) {
      this.show(Math.floor(now / 220) % 2 ? 'wing' : 'base');
      return;
    }
    if (now < this.talkUntil) {
      this.show(Math.floor(now / 110) % 2 ? 'talk' : 'base');
      return;
    }
    if (now > this.blinkAt) {
      this.show('blink');
      if (now > this.blinkAt + 130) this.blinkAt = now + 2200 + Math.random() * 3200;
      return;
    }
    this.show('base');
  }

  // Flies to (x, y), the top-left of where it stands, in an arc; resolves on landing, or when a
  // newer flight takes over.
  flyTo(x, y) {
    if (this.flight) {
      const cut = this.flight.done;
      this.flight = null;
      cut();
    }
    this.wrap.classList.remove('is-perched');
    return new Promise((done) => {
      const dist = Math.hypot(x - this.x, y - this.y);
      if (this.reduced || dist < 2) {
        this.place(x, y);
        this.wrap.classList.add('is-perched');
        done();
        return;
      }
      const x0 = this.x, y0 = this.y;
      // The arc bows across the line of flight: upwards, or towards the middle on a steep one.
      let nx = (y - y0) / dist, ny = -(x - x0) / dist;
      const vw = window.innerWidth, vh = window.innerHeight;
      if (Math.abs(ny) > 0.35 ? ny > 0 : nx * ((x0 + x) / 2 - vw / 2) > 0) { nx = -nx; ny = -ny; }
      // As high as looks right, but never out of the window (only arriving and leaving start or
      // end outside it).
      const lo = [Math.min(8, x0, x), Math.min(8, y0, y)];
      const hi = [Math.max(vw - SIZE - 8, x0, x), Math.max(vh - SIZE - 8, y0, y)];
      const inside = (a) => {
        for (let i = 1; i < 16; i++) {
          const e = i / 16, b = Math.sin(Math.PI * e) * a;
          const px = x0 + (x - x0) * e + nx * b, py = y0 + (y - y0) * e + ny * b;
          if (px < lo[0] || py < lo[1] || px > hi[0] || py > hi[1]) return false;
        }
        return true;
      };
      let arc = Math.min(140, 40 + dist * 0.22);
      while (arc > 0 && !inside(arc)) arc -= 6;
      this.flight = {
        x0, y0, x1: x, y1: y, nx, ny, done,
        start: performance.now(),
        duration: Math.min(1100, 520 + dist * 0.55),
        arc: Math.max(0, arc),
      };
    });
  }

  talk(ms = 900) {
    this.talkUntil = performance.now() + ms;
  }

  wave(ms = 1300) {
    this.waveUntil = performance.now() + ms;
  }

  remove() {
    cancelAnimationFrame(this.raf);
    this.wrap.remove();
  }
}

// ---------- the tour ----------

// Where a thing on the page or in the map's frame is, in the window.
function rectOf(spec) {
  let el = null;
  let dx = 0, dy = 0;
  if (spec.frame) {
    const frame = document.querySelector('iframe.map-container');
    const doc = frame && frame.contentDocument;
    el = doc && doc.querySelector(spec.frame);
    if (frame) {
      const f = frame.getBoundingClientRect();
      dx = f.left;
      dy = f.top;
    }
  } else {
    el = document.querySelector(spec.page);
  }
  if (!el) return null;
  const r = el.getBoundingClientRect();
  if (!r.width || !r.height) return null;
  return { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy, width: r.width, height: r.height };
}

const STEPS = [
  { target: { frame: '#search-box' }, key: 'tour_search', fallback: 'Find a place: search for your town, or drag the globe and scroll to zoom in.' },
  { target: { frame: '.leaflet-draw-draw-rectangle' }, key: 'tour_area', fallback: 'Pick this tool and drag a box over the map. Everything inside the box becomes your Minecraft world.' },
  { target: { frame: '.leaflet-draw-draw-polyline' }, key: 'tour_turn', fallback: 'The compass switches on Align to Streets: it turns your world so most buildings line up with the blocks, with straight walls instead of jagged ones.' },
  { target: { frame: '.leaflet-draw-draw-marker' }, key: 'tour_spawn', fallback: 'Pick the pin, then click where in your area you want to start playing. Without one, you start at the edge of the area.' },
  { target: { page: '.controls-box .button-block' }, key: 'tour_start', fallback: 'Choose Java or Bedrock, then press Start Generation. The finished world lands in your Minecraft saves.' },
  { target: { page: '.card-side' }, key: 'tour_settings', fallback: 'Buildings, trees and game rules are in the settings. The arrow under the gear starts Live mode: a world that grows around you as you play.' },
];

const MARGIN = 14;
const GAP = 16;

// returning: Arnis ran here before, so the offer greets the new look rather than a newcomer.
// onChange(open) follows the tour coming and going, for the map's hint under it.
export function createTour({ text, onEnd, onChange, returning = false }) {
  let root = null, block = null, spot = null, bubble = null, pip = null;
  let step = -1;
  let busy = false;
  let open = false;
  const t = (key, fallback, vars) => text(key, fallback, vars);

  function remember(value) {
    try { localStorage.setItem(TOUR_KEY, value); } catch (_) { /* asked again next time */ }
  }

  function build() {
    root = document.createElement('div');
    root.className = 'tour';
    block = document.createElement('div');
    block.className = 'tour-block';
    spot = document.createElement('div');
    spot.className = 'tour-spot';
    bubble = document.createElement('div');
    bubble.className = 'tour-bubble';
    bubble.setAttribute('role', 'dialog');
    bubble.setAttribute('aria-live', 'polite');
    root.append(block, spot, bubble);
    document.body.appendChild(root);
    pip = new Pip(root, t('tour_pip_label', 'Pip, the Arnis guide'));
    document.addEventListener('keydown', onKey, true);
    window.addEventListener('resize', onResize);
  }

  function onKey(e) {
    if (!open) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      end(step < 0 ? 'declined' : 'skipped');
    } else if (step >= 0 && (e.key === 'ArrowRight' || e.key === 'Enter') && !e.target.closest?.('input, textarea, select')) {
      // Enter on a focused button is that button's own press (Back, the cross, Let's go).
      if (e.key === 'Enter' && e.target.closest?.('button')) return;
      e.preventDefault();
      if (step >= STEPS.length) end('done');
      else go(step + 1);
    } else if (step > 0 && e.key === 'ArrowLeft') {
      e.preventDefault();
      go(step - 1);
    }
  }

  let resizeTimer = 0;
  function onResize() {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => { if (open && !busy) layout(true); }, 120);
  }

  function button(label, cls, onClick) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = cls;
    b.textContent = label;
    b.addEventListener('click', onClick);
    return b;
  }

  // The bubble's words and buttons for the current step.
  function fill() {
    bubble.textContent = '';
    const body = document.createElement('div');
    body.className = 'tour-text';
    const actions = document.createElement('div');
    actions.className = 'tour-actions';
    if (step < 0) {
      const title = document.createElement('strong');
      title.textContent = t('tour_hi_title', "Hi, I'm Pip!");
      const line = document.createElement('p');
      line.textContent = returning
        ? t('tour_hi_back', 'Arnis has a new look. Want me to show you around? Six quick steps.')
        : t('tour_hi', 'New to Arnis? I can show you around in six quick steps.');
      body.append(title, line);
      actions.append(
        button(t('tour_no', 'No thanks'), 'tour-link', () => end('declined')),
        button(t('tour_show', 'Show me'), 'tour-primary', () => go(0)),
      );
    } else if (step < STEPS.length) {
      const line = document.createElement('p');
      line.textContent = t(STEPS[step].key, STEPS[step].fallback);
      body.append(line);
      // Where in the tour: a dot per step, the current one lit.
      const dots = document.createElement('span');
      dots.className = 'tour-dots';
      dots.setAttribute('role', 'img');
      dots.setAttribute('aria-label', t('tour_step', '{n} of {m}', { n: step + 1, m: STEPS.length }));
      STEPS.forEach((_, i) => {
        const dot = document.createElement('i');
        if (i === step) dot.className = 'is-on';
        else if (i < step) dot.className = 'is-done';
        dots.appendChild(dot);
      });
      actions.append(dots);
      const close = button('', 'tour-close', () => end('skipped'));
      close.setAttribute('aria-label', t('tour_skip', 'Skip tour'));
      close.title = t('tour_skip', 'Skip tour');
      close.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M18 6 6 18M6 6l12 12"/></svg>';
      bubble.appendChild(close);
      if (step > 0) actions.append(button(t('tour_back', 'Back'), 'tour-secondary', () => go(step - 1)));
      actions.append(button(t('tour_next', 'Next'), 'tour-primary', () => go(step + 1)));
    } else {
      const line = document.createElement('p');
      line.textContent = t('tour_end', "That's it. Have fun building! You can take this tour again in the settings, under About.");
      body.append(line);
      actions.append(button(t('tour_done', "Let's go"), 'tour-primary', () => end('done')));
    }
    bubble.prepend(body);
    bubble.append(actions);
    bubble.setAttribute('aria-label', body.textContent);
  }

  // Bubble beside the target (or bottom-left for the welcome and the goodbye), Pip on its top edge.
  function layout(instant) {
    const target = step >= 0 && step < STEPS.length ? rectOf(STEPS[step].target) : null;
    const vw = window.innerWidth, vh = window.innerHeight;
    const w = bubble.offsetWidth, h = bubble.offsetHeight;
    let left, top, side = null;
    if (target) {
      const pad = 6;
      spot.style.left = `${target.left - pad}px`;
      spot.style.top = `${target.top - pad}px`;
      spot.style.width = `${target.width + pad * 2}px`;
      spot.style.height = `${target.height + pad * 2}px`;
      root.classList.add('is-spot');
      // Room for Pip above the bubble: SIZE less the feet that overlap its edge.
      const above = SIZE - 6;
      const fits = (l, tp) => l >= MARGIN && l + w <= vw - MARGIN && tp >= MARGIN + above && tp + h <= vh - MARGIN;
      const cy = Math.min(Math.max(target.top + target.height / 2 - h / 2, MARGIN + above), vh - h - MARGIN);
      const cx = Math.min(Math.max(target.left + target.width / 2 - w / 2, MARGIN), vw - w - MARGIN);
      const options = [
        ['right', target.right + GAP + pad, cy],
        ['left', target.left - GAP - pad - w, cy],
        ['above', cx, target.top - GAP - pad - h],
        ['below', cx, target.bottom + GAP + pad + above],
      ];
      const pick = options.find(([, l, tp]) => fits(l, tp)) || options[3];
      [side, left, top] = pick;
      left = Math.min(Math.max(left, MARGIN), vw - w - MARGIN);
      top = Math.min(Math.max(top, MARGIN + above), vh - h - MARGIN);
      // The tail points at the target's middle along the side it sits on.
      const along = side === 'left' || side === 'right'
        ? Math.min(Math.max(target.top + target.height / 2 - top, 16), h - 16)
        : Math.min(Math.max(target.left + target.width / 2 - left, 16), w - 16);
      bubble.style.setProperty('--tail', `${along}px`);
    } else {
      root.classList.remove('is-spot');
      left = MARGIN + 6;
      top = vh - h - 64;
    }
    bubble.dataset.side = side || '';
    bubble.style.left = `${left}px`;
    bubble.style.top = `${top}px`;
    // On a bubble left of its target Pip stands at the near end, looking at it, clear of the logo.
    const perch = { x: side === 'left' ? left + w - SIZE - 14 : left + 14, y: top - SIZE + 6 };
    if (instant) pip.place(perch.x, perch.y);
    return perch;
  }

  async function go(next) {
    if (busy || !open) return;
    busy = true;
    bubble.classList.remove('is-on');
    step = next;
    if (step >= 0) remember('started');
    await new Promise((r) => setTimeout(r, pip.reduced ? 0 : 160));
    // Closed meanwhile (Esc, the cross, a world started): Pip is already on its way out.
    if (!open) {
      busy = false;
      return;
    }
    fill();
    const perch = layout(false);
    await pip.flyTo(perch.x, perch.y);
    if (!open) {
      busy = false;
      return;
    }
    bubble.classList.add('is-on');
    if (step >= STEPS.length) pip.wave();
    else pip.talk();
    bubble.querySelector('.tour-primary')?.focus({ preventScroll: true });
    busy = false;
  }

  function end(how) {
    if (!open) return;
    open = false;
    remember(how);
    document.removeEventListener('keydown', onKey, true);
    window.removeEventListener('resize', onResize);
    bubble.classList.remove('is-on');
    root.classList.remove('is-spot');
    root.classList.add('is-leaving');
    const leave = pip.reduced ? Promise.resolve() : pip.flyTo(-SIZE - 40, Math.max(0, pip.y - 160));
    leave.then(() => {
      pip.remove();
      root.remove();
      root = null;
      if (onChange) onChange(false);
      if (onEnd) onEnd(how);
    });
  }

  return {
    // Starts with the welcome, or with the first step when asked for from the settings.
    start({ welcome = true } = {}) {
      if (open) return;
      build();
      open = true;
      busy = false;
      if (onChange) onChange(true);
      step = welcome ? -1 : 0;
      remember(welcome ? 'offered' : 'started');
      fill();
      // Off-screen to the left first, then in.
      const perch = layout(false);
      pip.place(-SIZE - 20, perch.y + 120);
      requestAnimationFrame(() => {
        root.classList.add('is-on');
        busy = true;
        pip.flyTo(perch.x, perch.y).then(() => {
          bubble.classList.add('is-on');
          pip.talk(1100);
          busy = false;
        });
      });
    },
    // A world being generated means the user found their way: the offer goes quietly.
    dismiss() {
      if (open) end(step < 0 ? 'declined' : 'skipped');
    },
    active: () => open,
  };
}

// The sun's guest (globe.js, a double-click on it): Pip pops out of the glare, flies a little way
// in (or to `perch`, the top left of where it stands), waves, and is off over the nearer edge.
// Nothing to read, nothing in the way.
let cameo = null;
export function pipCameo(x, y, perch = null) {
  if (cameo || !Number.isFinite(x) || !Number.isFinite(y)) return;
  const root = document.createElement('div');
  root.className = 'tour is-cameo';
  document.body.appendChild(root);
  const pip = new Pip(root, 'Pip');
  cameo = pip;
  const vw = window.innerWidth, vh = window.innerHeight;
  const sx = x - SIZE / 2, sy = y - SIZE / 2;
  pip.place(sx, sy);
  pip.wrap.classList.add('is-hatching');
  const tx = Math.min(Math.max(perch ? perch.x : sx + (vw / 2 - sx) * 0.35, 20), vw - SIZE - 20);
  const ty = Math.min(Math.max(perch ? perch.y : sy + (vh / 2 - sy) * 0.35, 20), vh - SIZE - 20);
  pip.flyTo(tx, ty).then(() => {
    pip.wave(1600);
    setTimeout(() => {
      pip.flyTo(tx > vw / 2 ? vw + 40 : -SIZE - 40, Math.max(0, ty - 140)).then(() => {
        pip.remove();
        root.remove();
        cameo = null;
      });
    }, 1700);
  });
}

// Whether this start should offer the tour: it was never offered on this computer.
export function wantsTour(store = localStorage) {
  try {
    return !store.getItem(TOUR_KEY);
  } catch (_) {
    return false;
  }
}

// Where Pip stands on the top edge of a card, near its right end.
export function perchOn(card) {
  return { x: card.offsetLeft + card.offsetWidth - SIZE - 14, y: card.offsetTop - SIZE + PIXEL };
}

// For tests/gui/tour.mjs: the frames and the colours they may use.
export const pipSprite = { frames: FRAMES, palette: PALETTE };
