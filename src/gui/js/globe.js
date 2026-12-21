// The zoomed-out map: Earth, the Moon or Mars as a globe in space, from keyless NASA, Esri and Mapterhorn sources.
(function () {
  'use strict';

  const GIBS = 'https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/';
  const BLUE_MARBLE = GIBS + 'BlueMarble_NextGeneration/default/GoogleMapsCompatible_Level8/{z}/{y}/{x}.jpeg';
  const OSM = 'https://tile.openstreetmap.org/{z}/{x}/{y}.png';
  // Bundled NASA pictures (public domain), so the globe shows at once and offline.
  const BUNDLED = { 'earth-day': 'images/globe/earth-day.jpg', 'earth-night': 'images/globe/earth-night.jpg', 'moon-1': 'images/globe/moon.jpg' };
  const RELIEF = 'https://tiles.mapterhorn.com/{z}/{x}/{y}.webp';
  const TREK = 'https://trek.nasa.gov/tiles/{body}/EQ/{layer}/1.0.0/default/default028mm/{z}/{y}/{x}.jpg';

  // What the globe of each body shows, credited in the flat map's attribution while it is up.
  const CREDITS = {
    earth: 'Imagery: NASA Blue Marble and Black Marble via <a href="https://earthdata.nasa.gov/gibs" target="_blank">NASA GIBS</a>, relief <a href="https://mapterhorn.com" target="_blank">Mapterhorn</a>',
    moon: 'Imagery: NASA LRO WAC via <a href="https://trek.nasa.gov/moon/" target="_blank">NASA Moon Trek</a>',
    mars: 'Imagery: NASA Viking MDIM 2.1 via <a href="https://trek.nasa.gov/mars/" target="_blank">NASA Mars Trek</a>',
  };

  const BODIES = {
    earth: { center: null },
    moon: {
      trek: ['Moon', 'LRO_WAC_Mosaic_Global_303ppd_v02'],
      center: [0, 0],
      halo: [200, 205, 215, 0.08],
      ambient: 0.03,
      regolith: 0.8,
      exposure: 1.7,
    },
    mars: {
      trek: ['Mars', 'Mars_Viking_MDIM21_ClrMosaic_global_232m'],
      center: [-60, -10],
      halo: [236, 170, 128, 0.55],
      ambient: 0.03,
      regolith: 0.35,
      exposure: 1.2,
    },
  };

  // Leaflet zoom at or below which the globe shows; MapLibre's zoom is one lower for the same scale.
  const LEAFLET_GLOBE_AT = 4;
  const GLOBE_AT = LEAFLET_GLOBE_AT;

  const RAD = Math.PI / 180;
  const clamp = (x, a, b) => Math.max(a, Math.min(b, x));
  const ease = (t) => (t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2);

  // The zoom at which the globe's outline on screen has radius r, seen over latitude lat: the
  // camera sees less than half the sphere, and the globe grows away from the equator.
  function zoomForDisc(map, r, lat) {
    const h = map.getCanvas().clientHeight || 600;
    const camPx = (0.5 * h) / Math.tan((map.transform.fov * RAD) / 2);
    const s = Math.sin(Math.atan(r / camPx));
    const radiusPx = (camPx * s) / (1 - s);
    return Math.log2((radiusPx * 2 * Math.PI * Math.max(0.05, Math.cos(lat * RAD))) / 512);
  }
  const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  const log = (level, msg) => { if (typeof window.arnisLog === 'function') window.arnisLog(level, msg); };

  // ---------- where things are ----------

  function daysSinceJ2000(date) {
    return date.getTime() / 86400000 + 2440587.5 - 2451545.0;
  }

  function wrapLng(lng) {
    return ((lng + 540) % 360) - 180;
  }

  // From right ascension and declination (degrees) to the point overhead.
  function overhead(ra, dec, d) {
    const gmst = (18.697374558 + 24.06570982441908 * d) % 24;
    return { lat: dec, lng: wrapLng(ra - gmst * 15) };
  }

  // Where the sun stands overhead (low-precision almanac, well under a degree).
  function subsolarPoint(date) {
    const d = daysSinceJ2000(date);
    const g = (357.529 + 0.98560028 * d) * RAD;
    const q = 280.459 + 0.98564736 * d;
    const l = (q + 1.915 * Math.sin(g) + 0.02 * Math.sin(2 * g)) * RAD;
    const e = (23.439 - 0.00000036 * d) * RAD;
    const ra = Math.atan2(Math.cos(e) * Math.sin(l), Math.cos(l)) / RAD;
    const dec = Math.asin(Math.sin(e) * Math.sin(l)) / RAD;
    return overhead(ra, dec, d);
  }

  // Where the Moon stands overhead (main terms only, a degree or two).
  function sublunarPoint(date) {
    const d = daysSinceJ2000(date);
    const l = 218.316 + 13.176396 * d;
    const m = (134.963 + 13.064993 * d) * RAD;
    const f = (93.272 + 13.22935 * d) * RAD;
    const lon = (l + 6.289 * Math.sin(m)) * RAD;
    const lat = 5.128 * Math.sin(f) * RAD;
    const e = 23.439 * RAD;
    const ra = Math.atan2(Math.sin(lon) * Math.cos(e) - Math.tan(lat) * Math.sin(e), Math.cos(lon)) / RAD;
    const dec = Math.asin(Math.sin(lat) * Math.cos(e) + Math.cos(lat) * Math.sin(e) * Math.sin(lon)) / RAD;
    return overhead(ra, dec, d);
  }

  // A unit vector in MapLibre's globe frame (x east at lng 90, y north, z at lng 0).
  function sphereVector(lat, lng) {
    const cl = Math.cos(lat * RAD);
    return [Math.sin(lng * RAD) * cl, Math.sin(lat * RAD), Math.cos(lng * RAD) * cl];
  }

  // The view straight down onto (lat, lng): out of the screen, right and up.
  function viewBasis(lat, lng) {
    const p = lat * RAD, l = lng * RAD;
    return {
      out: sphereVector(lat, lng),
      right: [Math.cos(l), 0, -Math.sin(l)],
      up: [-Math.sin(p) * Math.sin(l), Math.cos(p), -Math.sin(p) * Math.cos(l)],
    };
  }

  // The camera's right, up and back, turned the way MapLibre turns it: roll, pitch, bearing, then the centre.
  function cameraAxes(map) {
    const c = map.getCenter();
    const turns = [
      ['z', -(map.getRoll ? map.getRoll() : 0) * RAD],
      ['x', map.getPitch() * RAD],
      ['z', -map.getBearing() * RAD],
      ['x', -c.lat * RAD],
      ['y', c.lng * RAD],
    ];
    const turn = (v) => turns.reduce(([x, y, z], [axis, a]) => {
      const s = Math.sin(a), k = Math.cos(a);
      if (axis === 'x') return [x, y * k - z * s, y * s + z * k];
      if (axis === 'y') return [z * s + x * k, y, z * k - x * s];
      return [x * k - y * s, x * s + y * k, z];
    }, v);
    return { right: turn([1, 0, 0]), up: turn([0, 1, 0]), back: turn([0, 0, 1]) };
  }

  // The light position that puts the atmosphere's sun at `sun` (the atmosphere negates it).
  function lightPosition(sun) {
    const s = sphereVector(sun.lat, sun.lng);
    const polar = Math.acos(clamp(-s[2], -1, 1)) / RAD;
    const azimuthal = Math.atan2(-s[1], -s[0]) / RAD - 90;
    return [1.5, azimuthal, polar];
  }

  // Off Earth the light is a photographer's: from the upper left, a little in front.
  function studioSun(view) {
    const v = [0, 1, 2].map((i) => view.back[i] * 0.8 - view.right[i] * 0.48 + view.up[i] * 0.42);
    const n = Math.hypot(v[0], v[1], v[2]);
    return [v[0] / n, v[1] / n, v[2] / n];
  }

  // The computer's rough whereabouts without asking: its time zone, else its language's country.
  function homePlace() {
    const places = window.ArnisTzPlaces;
    if (!places) return null;
    try {
      const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
      if (tz && places.zones[tz]) return { lat: places.zones[tz][0], lng: places.zones[tz][1] };
    } catch (_) { /* no Intl time zone */ }
    const langs = navigator.languages || [navigator.language];
    for (const l of langs) {
      const m = /-([A-Z]{2})\b/.exec(l || '');
      if (m && places.countries[m[1]]) return { lat: places.countries[m[1]][0], lng: places.countries[m[1]][1] };
    }
    return null;
  }

  // ---------- can this computer draw it ----------

  const SLOW_KEY = 'arnis-globe-slow';
  let supportCache = null;

  // WebGL 2 on a real GPU, and no stutter remembered from an earlier run.
  function support() {
    if (supportCache) return supportCache;
    let ok = false, reason = '';
    try {
      if (localStorage.getItem(SLOW_KEY) === '1') {
        reason = 'it ran too slowly on this computer before';
      } else if (typeof maplibregl === 'undefined') {
        reason = 'MapLibre is not loaded';
      } else {
        const c = document.createElement('canvas');
        const gl = c.getContext('webgl2', { failIfMajorPerformanceCaveat: true });
        if (!gl) {
          reason = 'no hardware WebGL 2';
        } else {
          const info = gl.getExtension('WEBGL_debug_renderer_info');
          const renderer = info ? String(gl.getParameter(info.UNMASKED_RENDERER_WEBGL)) : '';
          if (/swiftshader|llvmpipe|softpipe|lavapipe|software|basic render/i.test(renderer)) {
            reason = 'software renderer ' + renderer;
          } else if (gl.getParameter(gl.MAX_TEXTURE_SIZE) < 4096) {
            reason = 'textures limited to ' + gl.getParameter(gl.MAX_TEXTURE_SIZE) + ' px';
          } else {
            ok = true;
          }
          const lose = gl.getExtension('WEBGL_lose_context');
          if (lose) lose.loseContext();
        }
      }
    } catch (e) {
      reason = e.message;
    }
    supportCache = { ok, reason };
    if (!ok) log('info', 'Globe off: ' + reason + '. The flat map is used instead.');
    return supportCache;
  }

  function forgetSlow() {
    try { localStorage.removeItem(SLOW_KEY); } catch (_) { /* nothing kept */ }
    supportCache = null;
  }

  // ---------- canvases ----------

  function canvas(w, h) {
    const c = document.createElement('canvas');
    c.width = w; c.height = h;
    return c;
  }

  // A blur every webview draws the same, without ctx.filter (missing in older WebKit).
  function blurred(src, radius) {
    let cur = src;
    let w = src.width, h = src.height;
    while (radius > 1.5 && w > 8 && h > 8) {
      w = Math.max(1, w >> 1); h = Math.max(1, h >> 1);
      const next = canvas(w, h);
      const g = next.getContext('2d');
      g.imageSmoothingQuality = 'high';
      g.drawImage(cur, 0, 0, w, h);
      cur = next;
      radius /= 2;
    }
    const out = canvas(src.width, src.height);
    const g = out.getContext('2d');
    g.imageSmoothingQuality = 'high';
    g.drawImage(cur, 0, 0, src.width, src.height);
    return out;
  }

  function loadImage(url) {
    return new Promise((resolve) => {
      const img = new Image();
      img.crossOrigin = 'anonymous';
      img.onload = () => resolve(img);
      img.onerror = () => resolve(null);
      img.src = url;
    });
  }

  // A whole body from NASA Trek's equirectangular tiles: 2^(z+1) by 2^z of them.
  async function stitchTrek(trek, z) {
    const cols = 2 << z, rows = 1 << z;
    const c = canvas(cols * 256, rows * 256);
    const g = c.getContext('2d');
    const base = TREK.replace('{body}', trek[0]).replace('{layer}', trek[1]);
    const jobs = [];
    let got = 0;
    for (let y = 0; y < rows; y++) {
      for (let x = 0; x < cols; x++) {
        const url = base.replace('{z}', z).replace('{x}', x).replace('{y}', y);
        jobs.push(loadImage(url).then((img) => { if (img) { g.drawImage(img, x * 256, y * 256); got++; } }));
      }
    }
    await Promise.all(jobs);
    // Offline nothing comes back: no picture rather than a black one.
    return got ? c : null;
  }

  // Open water from the Blue Marble colours: dark and blue. Kept in red.
  function waterMask(src) {
    const c = canvas(src.width, src.height);
    const g = c.getContext('2d');
    g.drawImage(src, 0, 0);
    const img = g.getImageData(0, 0, c.width, c.height);
    const d = img.data;
    for (let i = 0; i < d.length; i += 4) {
      const r = d[i], gr = d[i + 1], b = d[i + 2];
      d[i] = b > r + 12 && b >= gr - 4 && r + gr + b < 330 ? 255 : 0;
      d[i + 1] = 0; d[i + 2] = 0; d[i + 3] = 255;
    }
    g.putImageData(img, 0, 0);
    return blurred(c, 2);
  }

  // Textures are fetched once per session and shared by every globe.
  const assets = {};
  const loaded = {};
  function asset(name) {
    if (assets[name]) return assets[name];
    let job;
    switch (name) {
      case 'earth-day':
      case 'earth-night':
      case 'moon-1':
        job = loadImage(BUNDLED[name]);
        break;
      case 'earth-water': job = asset('earth-day').then(waterMask); break;
      default: {
        const m = /^(moon|mars)-(\d)$/.exec(name);
        job = m ? stitchTrek(BODIES[m[1]].trek, Number(m[2])) : Promise.resolve(null);
      }
    }
    assets[name] = job.catch(() => null).then((v) => { loaded[name] = !!v; return v; });
    return assets[name];
  }

  // ---------- star field ----------

  function mulberry32(seed) {
    return function () {
      seed |= 0; seed = (seed + 0x6d2b79f5) | 0;
      let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  // Smooth value noise that repeats every `period` cells sideways.
  function noise2(seed, period) {
    const rnd = mulberry32(seed);
    const size = 256;
    const table = new Float32Array(size * size);
    for (let i = 0; i < table.length; i++) table[i] = rnd();
    const at = (x, y) => table[((((y % size) + size) % size) * size) + (((x % period) + period) % period)];
    const fade = (t) => t * t * (3 - 2 * t);
    return function (x, y) {
      const x0 = Math.floor(x), y0 = Math.floor(y);
      const fx = fade(x - x0), fy = fade(y - y0);
      const a = at(x0, y0), b = at(x0 + 1, y0), c = at(x0, y0 + 1), d = at(x0 + 1, y0 + 1);
      return a + (b - a) * fx + (c - a) * fy + (a - b - c + d) * fx * fy;
    };
  }

  // A tile of sky that repeats: faint stars, a few bright ones, a handful that bloom.
  function paintStars(w, h, scale) {
    const c = canvas(w, h);
    const g = c.getContext('2d');
    const rnd = mulberry32(7);
    g.fillStyle = '#010207';
    g.fillRect(0, 0, w, h);

    const count = Math.round((w * h) / 120);
    for (let i = 0; i < count; i++) {
      const x = rnd() * w, y = rnd() * h;
      if (rnd() > 0.4) continue;
      const t = rnd();
      const col = t < 0.12 ? '255,214,180' : t < 0.3 ? '205,220,255' : '255,252,248';
      const k = rnd();
      if (k < 0.004) {
        const r = 1.1 * scale;
        const halo = g.createRadialGradient(x, y, 0, x, y, r * 6);
        halo.addColorStop(0, `rgba(${col},0.45)`);
        halo.addColorStop(0.25, `rgba(${col},0.12)`);
        halo.addColorStop(1, `rgba(${col},0)`);
        g.fillStyle = halo;
        g.fillRect(x - r * 6, y - r * 6, r * 12, r * 12);
        g.fillStyle = `rgba(${col},1)`;
        g.beginPath(); g.arc(x, y, r, 0, Math.PI * 2); g.fill();
      } else if (k < 0.05) {
        g.fillStyle = `rgba(${col},${0.6 + 0.4 * rnd()})`;
        g.beginPath(); g.arc(x, y, 0.8 * scale, 0, Math.PI * 2); g.fill();
      } else {
        g.fillStyle = `rgba(${col},${0.1 + 0.45 * Math.pow(rnd(), 2)})`;
        g.fillRect(x, y, scale, scale);
      }
    }
    return c;
  }

  // The Milky Way: a straight band, as a great circle looks in a view this narrow, with dust lanes.
  // Five lengths of a pattern that repeats along it (u), painted as one strip so it has no joins,
  // and slid along itself as the globe turns.
  let milkyWay = null;
  const BAND_REPEATS = 5;
  function paintBand() {
    const bw = 256 * BAND_REPEATS, bh = 64;
    const band = canvas(bw, bh);
    const bg = band.getContext('2d');
    const img = bg.createImageData(bw, bh);
    const n1 = noise2(11, 16), n2 = noise2(12, 32), n3 = noise2(13, 64);
    const smooth = (t) => t * t * (3 - 2 * t);
    for (let y = 0; y < bh; y++) {
      for (let x = 0; x < bw; x++) {
        const u = x / 256, v = y / bh;
        const fbm = 0.5 * n1(u * 16, v * 4) + 0.3 * n2(u * 32, v * 8) + 0.2 * n3(u * 64, v * 16);
        const width = 0.15 + 0.06 * n1(u * 16 + 7, 3);
        const dy = (v - 0.5 - 0.04 * (n2(u * 32, 5) - 0.5)) / width;
        const core = Math.exp(-dy * dy);
        const lane = Math.max(0, 1 - Math.abs(dy + 0.15 * (n2(u * 32, 9) - 0.5)) * 2.5) * smooth(n3(u * 64, v * 16 + 5));
        const dens = core * (0.35 + 0.65 * fbm) * (1 - 0.75 * lane);
        const i = (y * bw + x) * 4;
        const warm = Math.exp(-dy * dy * 3);
        img.data[i] = 150 + 90 * warm;
        img.data[i + 1] = 165 + 60 * warm;
        img.data[i + 2] = 215 + 10 * warm;
        img.data[i + 3] = Math.min(255, dens * 62);
      }
    }
    bg.putImageData(img, 0, 0);
    return band;
  }

  function drawMilkyWay(ctx, g, w, h) {
    if (!milkyWay) milkyWay = paintBand();
    const c = g.map.getCenter();
    const t = g.travel ? g.travel.drift : [0, 0];
    const period = 1800, thick = 520;
    const along = (((-c.lng * period) / 360) % period + period) % period;
    ctx.save();
    ctx.translate(w / 2 + t[0], h / 2 + t[1] + c.lat * 2);
    ctx.rotate(-0.5);
    ctx.imageSmoothingQuality = 'high';
    // Three lengths back from the slide, five long: past the corners of a 4K window either way.
    ctx.drawImage(milkyWay, along - 3 * period, -thick / 2 + 60, BAND_REPEATS * period, thick);
    ctx.restore();
  }

  // ---------- small bodies drawn in the sky ----------

  // A lit sphere seen head-on: (lat, lng) faces the viewer, `sun` is in view space.
  // Each picture's pixels are read once; a sprite redraw only samples them.
  const pixels = new WeakMap();
  function pixelsOf(tex) {
    if (!pixels.has(tex)) {
      const sw = Math.min(tex.width, 1024), sh = Math.round(tex.height * (sw / tex.width));
      const small = canvas(sw, sh);
      small.getContext('2d').drawImage(tex, 0, 0, sw, sh);
      pixels.set(tex, { sw, sh, src: small.getContext('2d').getImageData(0, 0, sw, sh).data });
    }
    return pixels.get(tex);
  }

  // `shine`: earthshine, the faint blue-grey the Moon's night side catches from the Earth.
  function renderSphere(tex, kind, lat, lng, sun, size, regolith, shine) {
    const c = canvas(size, size);
    if (!tex) return c;
    const { sw, sh, src } = pixelsOf(tex);
    const g = c.getContext('2d');
    const img = g.createImageData(size, size);
    const v = viewBasis(lat, lng);
    const r = size / 2;
    for (let py = 0; py < size; py++) {
      for (let px = 0; px < size; px++) {
        const x = (px + 0.5 - r) / r, y = (r - py - 0.5) / r;
        const rr = x * x + y * y;
        if (rr > 1) continue;
        const z = Math.sqrt(1 - rr);
        const n = [0, 1, 2].map((i) => v.right[i] * x + v.up[i] * y + v.out[i] * z);
        const plat = Math.asin(clamp(n[1], -1, 1));
        const plng = Math.atan2(n[0], n[2]);
        let u = (plng + Math.PI) / (2 * Math.PI);
        let t;
        if (kind === 'mercator') {
          const cl = clamp(plat, -1.484, 1.484);
          t = (Math.PI - Math.log(Math.tan(Math.PI / 4 + cl / 2))) / (2 * Math.PI);
        } else {
          t = 0.5 - plat / Math.PI;
        }
        const si = (Math.min(sh - 1, Math.floor(t * sh)) * sw + Math.min(sw - 1, Math.floor(u * sw))) * 4;
        const mu0 = Math.max(0, x * sun[0] + y * sun[1] + z * sun[2]);
        const ls = (2 * mu0) / (mu0 + Math.max(z, 0.05));
        const light = 0.02 + 0.98 * ((1 - regolith) * mu0 + regolith * Math.min(1.2, ls * 0.55));
        const dark = (shine || 0) * (1 - clamp(mu0 / 0.15, 0, 1));
        const edge = clamp((1 - Math.sqrt(rr)) * r, 0, 1);
        const o = (py * size + px) * 4;
        img.data[o] = src[si] * (light * 1.1 + dark * 0.85);
        img.data[o + 1] = src[si + 1] * (light * 1.1 + dark * 0.95);
        img.data[o + 2] = src[si + 2] * (light * 1.1 + dark * 1.15);
        img.data[o + 3] = 255 * edge;
      }
    }
    g.putImageData(img, 0, 0);
    return c;
  }

  // ---------- the surface layer ----------

  const VERT = `
in vec2 a_ll;
out vec2 v_merc;
out vec2 v_eq;
out vec3 v_normal;
const float M_PI = 3.141592653589793;
void main() {
  float lng = radians(a_ll.x);
  float lat = radians(a_ll.y);
  float cl = clamp(lat, -1.4844, 1.4844);
  v_merc = vec2((lng + M_PI) / (2.0 * M_PI), (M_PI - log(tan(M_PI / 4.0 + cl / 2.0))) / (2.0 * M_PI));
  v_eq = vec2((lng + M_PI) / (2.0 * M_PI), 0.5 - lat / M_PI);
  v_normal = vec3(sin(lng) * cos(lat), sin(lat), cos(lng) * cos(lat));
  float pole = a_ll.y > 89.99 ? -32768.0 : (a_ll.y < -89.99 ? 32767.0 : 0.0);
  gl_Position = projectTile(v_merc, vec2(0.0, pole));
}`;

  // Mode 0, Earth over its imagery: night, city lights, sun glint. 1: a whole bare body. 2: Earth's bundled day picture, under the imagery.
  const FRAG = `#version 300 es
precision highp float;
uniform int u_mode;
uniform sampler2D u_lights;
uniform sampler2D u_water;
uniform sampler2D u_surface;
uniform sampler2D u_day;
uniform vec3 u_sun;
uniform vec3 u_cam;
uniform float u_night;
uniform float u_has_water;
uniform float u_ambient;
uniform float u_regolith;
uniform float u_fade;
uniform float u_exposure;
uniform float u_city;
in vec2 v_merc;
in vec2 v_eq;
in vec3 v_normal;
out vec4 fragColor;
void main() {
  vec3 n = normalize(v_normal);
  float d = dot(n, u_sun);
  vec3 v = normalize(u_cam - n);
  float mu0 = max(d, 0.0);
  float mu = max(dot(n, v), 0.05);

  if (u_mode == 2) {
    fragColor = vec4(texture(u_day, v_merc).rgb, 1.0) * u_fade;
    return;
  }

  if (u_mode == 1) {
    vec3 albedo = texture(u_surface, v_eq).rgb;
    // Lommel-Seeliger keeps a full Moon flat to the edge, as it looks.
    float ls = min(1.2, 2.0 * mu0 / (mu0 + mu) * 0.55);
    float light = u_ambient + (1.0 - u_ambient) * mix(mu0, ls, u_regolith);
    fragColor = vec4(albedo * light * u_exposure, 1.0) * u_fade;
    return;
  }

  // The imagery is dimmed towards black as the sun sinks (a little already by day, for depth),
  // and the night's lights are added on top.
  float night = smoothstep(0.04, -0.14, d);
  float shade = 1.0 - smoothstep(-0.02, 0.6, d);
  float alpha = max(night * 0.88, shade * 0.35) * u_night;
  vec3 bm = texture(u_lights, v_merc).rgb;
  float lum = dot(bm, vec3(0.299, 0.587, 0.114));
  float city = smoothstep(0.14, 0.6, lum);
  // The lights are a 2048 px picture of the world: softer as it is magnified.
  vec3 glow = (vec3(1.0, 0.70, 0.36) * city * 1.5 + vec3(1.0, 0.9, 0.7) * pow(city, 3.0) * 0.9) * u_city;
  vec3 col = (bm * smoothstep(0.06, 0.4, lum) + glow + vec3(0.010, 0.016, 0.034)) * night * u_night;

  float dusk = exp(-pow((d + 0.03) / 0.09, 2.0));
  col += vec3(0.30, 0.10, 0.03) * dusk * 0.07 * u_night;

  float day = smoothstep(-0.02, 0.2, d);
  if (u_has_water > 0.5) {
    vec3 h = normalize(u_sun + v);
    float water = texture(u_water, v_merc).r;
    float nh = max(dot(n, h), 0.0);
    float spec = pow(nh, 220.0) * 0.6 + pow(nh, 30.0) * 0.04;
    col += vec3(1.0, 0.94, 0.82) * spec * water * day;
  }

  // Air seen edge-on: a blue haze along the sunlit limb.
  float rim = pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 3.0);
  float haze = rim * smoothstep(-0.15, 0.3, d) * 0.5 * u_night;
  col = vec3(0.50, 0.68, 1.0) * haze + col * (1.0 - haze);
  alpha = haze + alpha * (1.0 - haze);

  fragColor = vec4(col, alpha) * u_fade;
}`;

  function compile(gl, type, src) {
    const s = gl.createShader(type);
    gl.shaderSource(s, src);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error('globe shader: ' + gl.getShaderInfoLog(s));
    return s;
  }

  function upload(gl, src, wrapS) {
    const t = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, src);
    gl.generateMipmap(gl.TEXTURE_2D);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, wrapS || gl.REPEAT);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return t;
  }

  const UNIFORMS = ['u_projection_matrix', 'u_projection_tile_mercator_coords', 'u_projection_clipping_plane',
    'u_projection_transition', 'u_projection_fallback_matrix', 'u_mode', 'u_lights', 'u_water',
    'u_surface', 'u_sun', 'u_cam', 'u_night', 'u_has_water', 'u_ambient', 'u_regolith', 'u_fade', 'u_exposure', 'u_city', 'u_day'];

  // `role` surface: over the imagery (or the whole body off Earth); base: Earth's bundled picture beneath it.
  function surfaceLayer(globe, body, role) {
    const programs = {};
    const tex = {};
    let gl = null, map = null, vao = null, count = 0, dead = false;

    function program(shaderData) {
      if (programs[shaderData.variantName]) return programs[shaderData.variantName];
      const vs = `#version 300 es\nprecision highp float;\n${shaderData.define}\n${shaderData.vertexShaderPrelude}\n${VERT}`;
      const p = gl.createProgram();
      gl.attachShader(p, compile(gl, gl.VERTEX_SHADER, vs));
      gl.attachShader(p, compile(gl, gl.FRAGMENT_SHADER, FRAG));
      gl.bindAttribLocation(p, 0, 'a_ll');
      gl.linkProgram(p);
      if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error('globe program: ' + gl.getProgramInfoLog(p));
      const u = {};
      UNIFORMS.forEach((k) => { u[k] = gl.getUniformLocation(p, k); });
      programs[shaderData.variantName] = { p, u };
      return programs[shaderData.variantName];
    }

    let buffers = [];

    function take(name, key) {
      asset(name).then((c) => {
        if (dead || !c) return;
        if (tex[key]) gl.deleteTexture(tex[key]);
        tex[key] = upload(gl, c);
        if (!tex[key + 'At']) tex[key + 'At'] = performance.now();
        globe.assetArrived(body, key);
        map.triggerRepaint();
      });
    }

    return {
      id: role,
      type: 'custom',
      renderingMode: '2d',
      onAdd(m, context) {
        map = m; gl = context;
        // A latitude-longitude grid with real poles, fine enough to stay round.
        const cols = 128, rows = 64;
        const verts = new Float32Array((cols + 1) * (rows + 1) * 2);
        let k = 0;
        for (let y = 0; y <= rows; y++) {
          for (let x = 0; x <= cols; x++) { verts[k++] = -180 + (360 * x) / cols; verts[k++] = 90 - (180 * y) / rows; }
        }
        const idx = new Uint16Array(cols * rows * 6);
        k = 0;
        for (let y = 0; y < rows; y++) {
          for (let x = 0; x < cols; x++) {
            const a = y * (cols + 1) + x, b = a + 1, c = a + cols + 1, d = c + 1;
            idx[k++] = a; idx[k++] = c; idx[k++] = b; idx[k++] = b; idx[k++] = c; idx[k++] = d;
          }
        }
        count = idx.length;
        vao = gl.createVertexArray();
        gl.bindVertexArray(vao);
        buffers = [gl.createBuffer(), gl.createBuffer()];
        gl.bindBuffer(gl.ARRAY_BUFFER, buffers[0]);
        gl.bufferData(gl.ARRAY_BUFFER, verts, gl.STATIC_DRAW);
        gl.enableVertexAttribArray(0);
        gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, buffers[1]);
        gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, idx, gl.STATIC_DRAW);
        gl.bindVertexArray(null);

        if (role === 'base') {
          take('earth-day', 'day');
        } else if (body === 'earth') {
          take('earth-night', 'lights');
          // The sea's glint is worked out from the day picture once the opening is over.
          setTimeout(() => (window.requestIdleCallback || setTimeout)(() => take('earth-water', 'water')), 5500);
        } else {
          // A quick picture first, the sharp one when it has come in.
          const quick = body === 'moon' ? 'moon-1' : 'mars-2';
          take(quick, 'surface');
          asset(quick).then(() => take(body + '-3', 'surface'));
        }
      },
      // A trip to another body reloads the style: what this layer put on the GPU goes with it.
      onRemove() {
        dead = true;
        if (!gl) return;
        Object.values(tex).forEach((t) => { if (t && typeof t === 'object') gl.deleteTexture(t); });
        Object.values(programs).forEach((p) => gl.deleteProgram(p.p));
        if (vao) gl.deleteVertexArray(vao);
        buffers.forEach((b) => gl.deleteBuffer(b));
        buffers = [];
        vao = null;
      },
      render(context, args) {
        const earth = body === 'earth';
        const base = role === 'base';
        if (base ? !tex.day : earth ? !tex.lights : !tex.surface) return;
        const z = map.getZoom();
        const pr = program(args.shaderData);
        const pd = args.defaultProjectionData;
        gl.useProgram(pr.p);
        gl.uniformMatrix4fv(pr.u.u_projection_matrix, false, pd.mainMatrix);
        if (pr.u.u_projection_tile_mercator_coords) gl.uniform4f(pr.u.u_projection_tile_mercator_coords, ...pd.tileMercatorCoords);
        if (pr.u.u_projection_clipping_plane) gl.uniform4f(pr.u.u_projection_clipping_plane, ...pd.clippingPlane);
        if (pr.u.u_projection_transition) gl.uniform1f(pr.u.u_projection_transition, pd.projectionTransition);
        if (pr.u.u_projection_fallback_matrix) gl.uniformMatrix4fv(pr.u.u_projection_fallback_matrix, false, pd.fallbackMatrix);

        const view = globe.view();
        const sun = earth ? sphereVector(globe.sun.lat, globe.sun.lng) : studioSun(view);
        const dist = globe.cameraDistance();
        gl.uniform1i(pr.u.u_mode, base ? 2 : earth ? 0 : 1);
        gl.uniform3f(pr.u.u_sun, sun[0], sun[1], sun[2]);
        gl.uniform3f(pr.u.u_cam, view.out[0] * dist, view.out[1] * dist, view.out[2] * dist);
        // Textures fade in as they arrive rather than popping.
        const since = (key) => (tex[key + 'At'] ? clamp((performance.now() - tex[key + 'At']) / 700, 0, 1) : 0);
        const arriving = since(base ? 'day' : earth ? 'lights' : 'surface');
        // Near the hand-over the night lifts, to match the flat map.
        gl.uniform1f(pr.u.u_night, clamp((GLOBE_AT - 0.3 - z) / 1.0, 0, 1));
        // Always day has its sun behind the viewer, where a glint would sit in the middle of every view.
        gl.uniform1f(pr.u.u_has_water, tex.water && globe.dayNight ? 1 : 0);
        gl.uniform1f(pr.u.u_ambient, earth ? 0 : BODIES[body].ambient);
        gl.uniform1f(pr.u.u_regolith, earth ? 0 : BODIES[body].regolith);
        gl.uniform1f(pr.u.u_fade, arriving);
        gl.uniform1f(pr.u.u_exposure, earth ? 1 : BODIES[body].exposure);
        gl.uniform1f(pr.u.u_city, clamp((3.6 - z) / 1.2, 0.3, 1));

        const bind = (unit, key, name) => {
          gl.activeTexture(gl.TEXTURE0 + unit);
          gl.bindTexture(gl.TEXTURE_2D, tex[key] || tex.lights || tex.surface || tex.day);
          gl.uniform1i(pr.u[name], unit);
        };
        bind(0, 'lights', 'u_lights');
        bind(1, 'water', 'u_water');
        bind(2, 'surface', 'u_surface');
        bind(3, 'day', 'u_day');

        gl.enable(gl.BLEND);
        gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
        gl.bindVertexArray(vao);
        gl.drawElements(gl.TRIANGLES, count, gl.UNSIGNED_SHORT, 0);
        gl.bindVertexArray(null);
        gl.activeTexture(gl.TEXTURE0);
        if (!base) globe.surfaceDrawn(body);
        if (arriving < 1) map.triggerRepaint();
      },
    };
  }

  // ---------- styles ----------

  function style(body, sun) {
    const selection = { type: 'geojson', data: { type: 'FeatureCollection', features: [] } };
    // The selection, build cells and worlds made; their beacons are drawn in front (drawBeacons).
    const polygons = ['==', ['geometry-type'], 'Polygon'];
    const outline = [
      { id: 'selection-fill', type: 'fill', source: 'selection', filter: polygons, paint: { 'fill-color': '#fecc44', 'fill-opacity': ['match', ['get', 'kind'], 'cell', 0.06, 'world', 0.22, 0.18] } },
      { id: 'selection-line', type: 'line', source: 'selection', filter: polygons, paint: { 'line-color': ['match', ['get', 'kind'], 'cell', 'rgba(254,204,68,0.6)', '#fecc44'], 'line-width': ['interpolate', ['linear'], ['zoom'], 1, ['match', ['get', 'kind'], 'cell', 1, 'world', 0.4, 2], 4, ['match', ['get', 'kind'], 'cell', 1, 'world', 1, 2]] } },
    ];
    if (body !== 'earth') {
      return {
        version: 8,
        projection: { type: 'globe' },
        sources: { selection: selection },
        sky: { 'atmosphere-blend': 0 },
        layers: outline,
      };
    }
    return {
      version: 8,
      projection: { type: 'globe' },
      sources: {
        bluemarble: {
          type: 'raster', tiles: [BLUE_MARBLE], tileSize: 256, maxzoom: 8,
        },
        osm: { type: 'raster', tiles: [OSM], tileSize: 256, maxzoom: 19 },
        relief: { type: 'raster-dem', tiles: [RELIEF], tileSize: 512, maxzoom: 12, encoding: 'terrarium' },
        selection: selection,
      },
      sky: { 'atmosphere-blend': ['interpolate', ['linear'], ['zoom'], 0, 1, 1.5, 0.9, 3, 0.55, 5, 0.3, 7, 0] },
      light: { anchor: 'map', position: lightPosition(sun), intensity: 0.4 },
      layers: [
        { id: 'bluemarble', type: 'raster', source: 'bluemarble', paint: { 'raster-saturation': 0.12, 'raster-contrast': 0.08, 'raster-fade-duration': 250 } },
        // The flat map's own style fades in before the hand-over.
        { id: 'osm', type: 'raster', source: 'osm', minzoom: 2.9, paint: { 'raster-opacity': ['interpolate', ['linear'], ['zoom'], 2.9, 0, 3.8, 1], 'raster-fade-duration': 250 } },
        {
          id: 'relief', type: 'hillshade', source: 'relief', minzoom: 2,
          paint: {
            'hillshade-exaggeration': ['interpolate', ['linear'], ['zoom'], 2, 0.35, 3.2, 0.3, 3.9, 0],
            'hillshade-shadow-color': 'rgba(0,0,20,0.55)',
            'hillshade-highlight-color': 'rgba(255,250,235,0.18)',
            'hillshade-accent-color': 'rgba(0,0,0,0.15)',
          },
        },
      ].concat(outline),
    };
  }

  // ---------- the globe ----------

  // Always day: the sun stands a little above and left of whatever the view looks at.
  function daylightSun(lng, lat) {
    return { lat: clamp(lat + 12, -80, 80), lng: wrapLng(lng - 12) };
  }

  // A globe in `container`. opts: center, zoom, body, date, dayNight, home, text(key, fallback),
  // onTravel(body, sprite).
  function create(container, opts) {
    opts = Object.assign({ text: (key, fallback) => fallback }, opts);
    const start = opts.center || [10, 30];
    const g = {
      body: opts.body || 'earth',
      dayNight: opts.dayNight !== false,
      sun: opts.dayNight === false ? daylightSun(start[0], start[1]) : subsolarPoint(opts.date || new Date()),
      drawn: {},
      arrived: {},
      sprites: [],
      hover: null,
      travel: null,
    };
    container.classList.add('arnis-globe');
    const dpr = Math.min(2, window.devicePixelRatio || 1);
    const stars = paintStars(Math.round(1600 * dpr), Math.round(1000 * dpr), dpr);
    // Encoded off the main thread, so the first frames are not held up.
    stars.toBlob((blob) => {
      if (blob) container.style.backgroundImage = `url(${URL.createObjectURL(blob)})`;
    }, 'image/jpeg', 0.93);
    container.style.backgroundSize = '1600px 1000px';

    const map = new maplibregl.Map({
      container: container,
      style: style(g.body, g.sun),
      center: opts.center || [10, 30],
      zoom: opts.zoom != null ? opts.zoom : 1.2,
      // The flat map's attribution carries the globe's credits too (attach).
      attributionControl: false,
      maxPitch: 70,
      minZoom: -0.5,
      fadeDuration: 250,
      pixelRatio: dpr,
      canvasContextAttributes: { antialias: true, preserveDrawingBuffer: !!opts.preserveDrawingBuffer },
    });
    g.map = map;
    // Tiles that fail (offline) leave the bundled picture showing; no need to log each one.
    map.on('error', () => {});

    const addSurface = () => {
      if (g.body === 'earth' && !map.getLayer('base')) map.addLayer(surfaceLayer(g, 'earth', 'base'), 'bluemarble');
      if (!map.getLayer('surface')) map.addLayer(surfaceLayer(g, g.body, 'surface'), 'selection-fill');
    };
    map.on('style.load', addSurface);

    // The camera in globe radii, from MapLibre so a tilted or turned view still lines up.
    g.camera = () => {
      const t = map.transform;
      const p = t && t.isGlobeRendering && t.cameraPosition;
      if (p && Math.hypot(p[0], p[1], p[2]) > 1) return [p[0], p[1], p[2]];
      const c = map.getCenter();
      const h = map.getCanvas().clientHeight || 600;
      const camPx = (0.5 * h) / Math.tan((map.transform.fov * RAD) / 2);
      const radiusPx = (512 * Math.pow(2, map.getZoom())) / (2 * Math.PI) / Math.max(0.05, Math.cos(c.lat * RAD));
      return sphereVector(c.lat, c.lng).map((v) => v * (1 + camPx / radiusPx));
    };
    g.cameraDistance = () => Math.hypot(...g.camera());
    // Out from the globe to the camera; right, up and back are the camera's own axes.
    g.view = () => {
      const p = g.camera(), d = Math.hypot(...p);
      return { out: p.map((v) => v / d), ...cameraAxes(map) };
    };
    g.assetArrived = (body, key) => { g.arrived[body + ':' + key] = true; };
    g.hoverFx = {};
    g.glides = {};
    g.besideMemo = { moon: {}, earth: {} };
    // The big picture a flight starts from, drawn before anything moves.
    g.prepare = (body, sunView, lat, lng) => spriteImage(g, spriteCache, body, sunView, lat, lng, 400);
    g.surfaceDrawn = (body) => { g.drawn[body] = true; };

    // Behind the map canvas: the limb glow, the sun, and the body to fly to.
    const sky = canvas(1, 1);
    sky.className = 'arnis-globe-sky';
    container.insertBefore(sky, container.firstChild);
    g.front = canvas(1, 1);
    g.front.className = 'arnis-globe-front';
    container.appendChild(g.front);
    const spriteCache = {};
    const paint = () => drawSky(sky, container, g, spriteCache, opts);
    map.on('render', paint);
    map.on('resize', paint);

    // The stars drift a little as the globe turns, so the sky is not painted on the glass.
    const drift = () => {
      const c = map.getCenter();
      const t = g.travel ? g.travel.drift : [0, 0];
      // A whole turn moves the tile by its own width, so crossing the date line does not jump.
      container.style.backgroundPosition = `${(-c.lng * 1600) / 360 + t[0]}px ${c.lat * 2 + t[1]}px`;
    };
    map.on('move', drift);
    drift();

    // The bodies in the sky are buttons.
    const hit = (p) => g.sprites.find((s) => Math.hypot(p.x - s.x, p.y - s.y) <= s.r * 1.15) || null;
    map.on('mousemove', (e) => {
      const s = g.travel ? null : hit(e.point);
      if ((s && s.to) !== (g.hover && g.hover.to)) {
        g.hover = s;
        if (s) g.prepare(s.to, s.sunView, s.lat, s.lng);
        map.getCanvas().style.cursor = s ? 'pointer' : '';
        map.triggerRepaint();
      }
    });
    map.on('click', (e) => {
      const s = g.travel ? null : hit(e.point);
      if (s && opts.onTravel) opts.onTravel(s.to, s);
    });
    // Not said anywhere: the sun, where it peeks out from behind the Earth, has a guest.
    map.on('dblclick', (e) => {
      const s = g.sunSpot, d = g.disc;
      if (!s || !d || g.travel || Math.hypot(e.point.x - s.x, e.point.y - s.y) > 30) return;
      if (Math.hypot(s.x - d.cx, s.y - d.cy) < d.r) return;
      e.preventDefault();
      if (opts.onSun) opts.onSun({ x: s.x, y: s.y });
    });

    // The atmosphere's glow follows the light; moved only when the sun has, by a few degrees.
    let litFor = null;
    const applyLight = (force) => {
      if (g.body !== 'earth' || !map.isStyleLoaded()) return;
      if (!force && litFor && Math.abs(litFor.lat - g.sun.lat) + Math.abs(wrapLng(litFor.lng - g.sun.lng)) < 3) return;
      litFor = { lat: g.sun.lat, lng: g.sun.lng };
      map.setLight({ anchor: 'map', position: lightPosition(g.sun), intensity: 0.4 });
    };
    map.on('move', () => {
      if (g.dayNight) return;
      const c = map.getCenter();
      g.sun = daylightSun(c.lng, c.lat);
      applyLight(false);
    });
    g.setDayNight = (on) => {
      g.dayNight = on;
      const c = map.getCenter();
      g.sun = on ? subsolarPoint(opts.date || new Date()) : daylightSun(c.lng, c.lat);
      applyLight(true);
      map.triggerRepaint();
    };

    // The sun moves a degree every four minutes.
    const tick = setInterval(() => {
      if (opts.date || !g.dayNight) return;
      g.sun = subsolarPoint(new Date());
      applyLight(true);
      map.triggerRepaint();
    }, 60000);

    g.setBody = (body) => {
      if (body === g.body) return;
      g.body = body;
      // The surface layer belongs to one body; a full reload re-adds the right one.
      ['surface', 'base'].forEach((id) => { if (map.getLayer(id)) map.removeLayer(id); });
      map.setStyle(style(body, g.sun), { diff: false });
    };

    // The other bodies' pictures come in while nobody is waiting for them.
    map.once('idle', () => setTimeout(() => {
      asset('mars-2');
    }, 1500));

    g.ready = () => {
      if (!map.loaded() || !map.areTilesLoaded()) return false;
      if (g.body === 'earth') return !!g.arrived['earth:lights'] && !!g.arrived['earth:day'];
      return !!g.arrived[g.body + ':surface'];
    };

    g.setSelection = (geojson) => {
      g.beacons = ((geojson && geojson.features) || [])
        .filter((f) => f.properties && f.properties.kind === 'beacon')
        .map((f) => ({ lng: f.geometry.coordinates[0], lat: f.geometry.coordinates[1] }));
      map.triggerRepaint();
      const apply = () => {
        const src = map.getSource('selection');
        if (src) src.setData(geojson || { type: 'FeatureCollection', features: [] });
      };
      if (map.isStyleLoaded()) apply(); else map.once('idle', apply);
    };

    g.destroy = () => { clearInterval(tick); map.remove(); };
    return g;
  }

  // The globe's outline on screen, from points on its limb.
  function limbCircle(g) {
    const map = g.map;
    const cam = g.camera();
    const limb = Math.acos(1 / Math.hypot(...cam)) * 0.995;
    const p1 = Math.asin(clamp(cam[1] / Math.hypot(...cam), -1, 1)), l1 = Math.atan2(cam[0], cam[2]);
    const pts = [];
    for (let i = 0; i < 48; i++) {
      const b = (i / 48) * Math.PI * 2;
      const p2 = Math.asin(Math.sin(p1) * Math.cos(limb) + Math.cos(p1) * Math.sin(limb) * Math.cos(b));
      const l2 = l1 + Math.atan2(Math.sin(b) * Math.sin(limb) * Math.cos(p1), Math.cos(limb) - Math.sin(p1) * Math.sin(p2));
      const ll = [wrapLng(l2 / RAD), p2 / RAD];
      const p = map.project(ll);
      pts.push({ x: p.x, y: p.y, n: sphereVector(ll[1], ll[0]) });
    }
    const cx = pts.reduce((a, p) => a + p.x, 0) / pts.length;
    const cy = pts.reduce((a, p) => a + p.y, 0) / pts.length;
    const r = pts.reduce((a, p) => a + Math.hypot(p.x - cx, p.y - cy), 0) / pts.length;
    return { cx, cy, r, pts };
  }

  function drawSky(sky, container, g, cache, opts) {
    const map = g.map;
    const dpr = window.devicePixelRatio || 1;
    const w = container.clientWidth, h = container.clientHeight;
    // Hidden (the flat map shows): nothing to draw on.
    if (!w || !h) return;
    if (sky.width !== Math.round(w * dpr) || sky.height !== Math.round(h * dpr)) {
      sky.width = Math.round(w * dpr);
      sky.height = Math.round(h * dpr);
    }
    const ctx = sky.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    g.sprites = [];
    g.sunSpot = null;
    drawMilkyWay(ctx, g, w, h);

    const fade = clamp((5.5 - map.getZoom()) / 2, 0, 1);
    const travel = g.travel;
    const leaving = travel ? clamp(1 - travel.out * 3, 0, 1) : 1;
    const { cx, cy, r, pts } = limbCircle(g);
    g.disc = { cx, cy, r };
    const view = g.view();
    const earth = g.body === 'earth';
    const sun = earth ? sphereVector(g.sun.lat, g.sun.lng) : studioSun(view);

    if (fade > 0 && r > 4 && leaving > 0) {
      if (earth) drawSunGlare(ctx, g, view, sun, h, fade * leaving);
      drawHalo(ctx, g.body, pts, sun, cx, cy, r, fade * leaving);
      if (earth) {
        // The Moon in its real direction, size against the Earth and phase, but much closer.
        const moon = sublunarPoint(opts.date || new Date());
        const m = sphereVector(moon.lat, moon.lng);
        let sx = dot(m, view.right), sy = dot(m, view.up);
        const mr = clamp(r * 0.16, 7, 44);
        let reach = Math.hypot(sx, sy) * 2.7 * r;
        // Behind the Earth it may slip behind the limb; on this side it stays clear of the globe.
        // Almost straight in front, its direction on screen would spin with every small turn of
        // the globe, so there it leans towards the upper right.
        if (dot(m, view.back) > 0) {
          const pull = clamp(1 - Math.hypot(sx, sy) / 0.35, 0, 1);
          sx += 0.7 * pull;
          sy += 0.7 * pull;
          reach = Math.max(reach, r + mr * 2.5);
        }
        // Close behind the Earth it stays where it is, half hidden; elsewhere it stays in view.
        const spot = glide(g, 'moon', dot(m, view.back) <= 0 && reach < r + mr * 2
          ? { x: cx + (sx / (Math.hypot(sx, sy) || 1)) * reach, y: cy - (sy / (Math.hypot(sx, sy) || 1)) * reach }
          : beside(w, h, cx, cy, r, Math.atan2(-sy, sx), reach, mr, opts.insets && opts.insets(), g.besideMemo.moon));
        const mx = spot.x, my = spot.y;
        const out = -dot(sun, m);
        const across = Math.hypot(dot(sun, view.right), dot(sun, view.up)) || 1;
        const k = Math.sqrt(Math.max(0, 1 - out * out)) / across;
        const sunView = [dot(sun, view.right) * k, dot(sun, view.up) * k, out];
        // Flown to, it is the flying picture from the first frame, not a second Moon fading here.
        const moonAlpha = travel && travel.sprite && travel.sprite.body === 'moon' ? 0 : fade * leaving;
        drawBody(ctx, g, cache, 'moon', mx, my, mr, sunView, 0, 0, moonAlpha, opts.text('globe_fly_moon', 'Fly to the Moon'), cx, cy, r);
      } else if (g.body === 'moon') {
        // Earth beside the Moon, up on the left, clear of the page's cards on the right.
        const er = clamp(r * 0.36, 12, 90);
        const home = opts.home || { lat: 30, lng: 10 };
        const spot = glide(g, 'earth', beside(w, h, cx, cy, r, Math.atan2(-0.45, -1.55), r * 1.62, er, opts.insets && opts.insets(), g.besideMemo.earth));
        const earthAlpha = travel && travel.sprite && travel.sprite.body === 'earth' ? 0 : fade * leaving;
        drawBody(ctx, g, cache, 'earth', spot.x, spot.y, er, [-0.48, 0.42, 0.8], home.lat, home.lng, earthAlpha, opts.text('globe_fly_earth', 'Back to Earth'), cx, cy, r);
      }
    }

    // The body being flown to, in front of the globe falling away.
    const front = g.front;
    const fctx = front.getContext('2d');
    if (front.width !== sky.width || front.height !== sky.height) { front.width = sky.width; front.height = sky.height; }
    fctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    fctx.clearRect(0, 0, w, h);
    if (fade > 0 && !travel && g.beacons && g.beacons.length) drawBeacons(fctx, g, view, fade);
    if (travel && travel.sprite) {
      const s = travel.sprite;
      const t = travel.out;
      const x = s.x0 + (s.x1 - s.x0) * t;
      const y = s.y0 + (s.y1 - s.y0) * t;
      const rr = s.r0 + (s.r1 - s.r0) * Math.pow(t, 1.6);
      fctx.globalAlpha = travel.spriteAlpha;
      fctx.drawImage(spriteImage(g, cache, s.body, s.sunView, s.lat, s.lng, 400), x - rr, y - rr, rr * 2, rr * 2);
      fctx.globalAlpha = 1;
    }
  }

  // The quick picture of each body, enough for it small in the sky.
  function spriteTex(body) {
    return body === 'earth' ? 'earth-day' : body === 'moon' ? 'moon-1' : 'mars-2';
  }

  function spriteImage(g, cache, body, sunView, lat, lng, size) {
    size = size || 180;
    const key = body + ':' + size + ':' + sunView.map((v) => Math.round(v * 30)).join(',') + ':' + Math.round(lat) + ',' + Math.round(lng);
    // The light on a body beside the globe turns with the view: only the last few pictures stay.
    const kept = cache.sprites || (cache.sprites = new Map());
    if (kept.has(key)) {
      const hit = kept.get(key);
      kept.delete(key);
      kept.set(key, hit);
      return hit;
    }
    const texName = spriteTex(body);
    if (!cache['tex:' + texName]) {
      cache['tex:' + texName] = 'loading';
      asset(texName).then((c) => { cache['tex:' + texName] = c; g.map.triggerRepaint(); });
    }
    const tex = cache['tex:' + texName];
    if (!tex || tex === 'loading') return canvas(1, 1);
    const kind = body === 'earth' ? 'mercator' : 'equirect';
    const regolith = body === 'earth' ? 0 : BODIES[body].regolith;
    const made = renderSphere(tex, kind, lat, lng, sunView, size, regolith, body === 'moon' ? 0.16 : 0);
    kept.set(key, made);
    while (kept.size > 16) kept.delete(kept.keys().next().value);
    return made;
  }

  // Where a body beside the globe goes: at angle a (screen, y down) and distance reach from its
  // middle if that is on screen and clear of the page's logo, tools, card and footer, else the
  // nearest angle and distance that are. Room is kept below it for its label. memo keeps the
  // turn it took last time, so as the globe turns it stays on that side rather than flip over.
  function beside(w, h, cx, cy, r, a, reach, br, ins, memo) {
    const boxes = [];
    if (ins) {
      boxes.push(...(ins.avoid || []));
      if (ins.card) boxes.push(ins.card);
      if (ins.tools) boxes.push(ins.tools);
      if (ins.top) boxes.push({ left: w / 2 - 100, top: 0, right: w / 2 + 100, bottom: ins.top });
      if (ins.bottom) boxes.push({ left: 0, top: h - ins.bottom, right: w, bottom: h });
    }
    // Where its middle may be, with its label: inside the window, and not inside any of the boxes.
    const inside = { left: br + 10, top: br + 10, right: w - br - 10, bottom: h - br - 44 };
    const taken = boxes.map((b) => ({ left: b.left - br - 8, top: b.top - br - 34, right: b.right + br + 8, bottom: b.bottom + br + 8 }));
    // From and to which distance the line out from the globe's middle runs through a box.
    const through = (b, ux, uy) => {
      let from = -Infinity, to = Infinity;
      for (const [u, lo, hi] of [[ux, b.left - cx, b.right - cx], [uy, b.top - cy, b.bottom - cy]]) {
        if (Math.abs(u) < 1e-9) {
          if (lo >= 0 || hi <= 0) return null;
          continue;
        }
        from = Math.max(from, Math.min(lo / u, hi / u));
        to = Math.min(to, Math.max(lo / u, hi / u));
      }
      return from < to ? { from, to } : null;
    };
    const near = r + br * 2;
    const far = Math.max(reach, near);
    // Out as far as wanted, or as far as there is room; null without any at this angle. Worked out,
    // not tried in steps: those hit a narrow gap in one frame and miss it in the next.
    const farthest = (turn) => {
      const ux = Math.cos(a + turn * RAD), uy = Math.sin(a + turn * RAD);
      const room = through(inside, ux, uy);
      if (!room) return null;
      let d = Math.min(far, room.to);
      const hits = taken.map((b) => through(b, ux, uy)).filter(Boolean);
      for (let hit; (hit = hits.find((s) => d > s.from && d < s.to));) d = hit.from;
      return d >= Math.max(near, room.from) ? d : null;
    };
    const at = (turn, d) => ({ x: cx + Math.cos(a + turn * RAD) * d, y: cy + Math.sin(a + turn * RAD) * d });
    const prev = memo && typeof memo.turn === 'number' ? memo.turn : 0;
    const cost = (turn) => Math.abs(turn) + 0.5 * Math.abs(turn - prev);
    const turns = [];
    for (let turn = -180; turn <= 180; turn++) turns.push(turn);
    // Where it was on the screen last time, which may be in a gap between two of them.
    if (memo && typeof memo.a === 'number') turns.push(wrapLng(prev - (a - memo.a) / RAD));
    if (memo) memo.a = a;
    turns.sort((p, q) => cost(p) - cost(q));
    for (const turn of turns) {
      if (farthest(turn) === null) continue;
      // Back towards its real direction as far as there is room, so it moves evenly with the globe
      // instead of from one of these angles to the next.
      let good = turn, bad = turn - Math.sign(turn) * Math.min(1, Math.abs(turn));
      for (let i = 0; i < 12 && good !== bad; i++) {
        const mid = (good + bad) / 2;
        if (farthest(mid) === null) bad = mid; else good = mid;
      }
      if (memo) memo.turn = good;
      return at(good, farthest(good));
    }
    if (memo) memo.turn = 0;
    return at(0, reach);
  }

  // A body beside the globe eases to a new spot instead of jumping there: as the globe turns, as
  // it settles after a flight, or when it has to make way for the card. A first sight is in place.
  function glide(g, key, spot) {
    const now = performance.now();
    const at = g.glides[key];
    if (!at || now - at.t > 300) {
      g.glides[key] = { x: spot.x, y: spot.y, t: now };
      return spot;
    }
    const dt = now - at.t;
    const k = 1 - Math.exp(-dt / 110);
    let dx = (spot.x - at.x) * k, dy = (spot.y - at.y) * k;
    // Never faster than about two window widths a second, so a change of side reads as a move.
    const most = 2.2 * dt;
    const len = Math.hypot(dx, dy);
    if (len > most) { dx *= most / len; dy *= most / len; }
    at.x += dx;
    at.y += dy;
    at.t = now;
    if (Math.abs(spot.x - at.x) + Math.abs(spot.y - at.y) > 0.5) g.map.triggerRepaint();
    return { x: at.x, y: at.y };
  }

  function drawBody(ctx, g, cache, body, x, y, r, sunView, lat, lng, alpha, label, cx, cy, rGlobe) {
    // Hidden behind the globe, or too far out to bother with.
    if (Math.hypot(x - cx, y - cy) < rGlobe + r * 0.3) return;
    const dpr = window.devicePixelRatio || 1;
    const img = spriteImage(g, cache, body, sunView, lat, lng, r * 2 * dpr > 100 ? 192 : 96);
    if (img.width < 2) return;
    // Pointed at, it lights up and names where it goes, easing in and out.
    const now = performance.now();
    const fx = g.hoverFx[body] || (g.hoverFx[body] = { v: 0, at: now });
    const want = g.hover && g.hover.to === body ? 1 : 0;
    fx.v = want > fx.v ? Math.min(want, fx.v + (now - fx.at) / 160) : Math.max(want, fx.v - (now - fx.at) / 160);
    fx.at = now;
    if (fx.v !== want) g.map.triggerRepaint();
    const lit = fx.v * fx.v * (3 - 2 * fx.v);
    ctx.globalAlpha = alpha;
    if (body === 'earth') {
      const glow = ctx.createRadialGradient(x, y, r * 0.95, x, y, r * 1.18);
      glow.addColorStop(0, 'rgba(110,170,255,0.55)');
      glow.addColorStop(1, 'rgba(110,170,255,0)');
      ctx.fillStyle = glow;
      ctx.beginPath(); ctx.arc(x, y, r * 1.18, 0, Math.PI * 2); ctx.fill();
    }
    if (lit > 0) {
      const ring = ctx.createRadialGradient(x, y, r, x, y, r * 1.4);
      ring.addColorStop(0, `rgba(254,204,68,${0.3 * lit})`);
      ring.addColorStop(1, 'rgba(254,204,68,0)');
      ctx.fillStyle = ring;
      ctx.beginPath(); ctx.arc(x, y, r * 1.4, 0, Math.PI * 2); ctx.fill();
    }
    ctx.drawImage(img, x - r, y - r, r * 2, r * 2);
    if (lit > 0) {
      // The active tool's outline (map-controls.css), and a label in the map's pill style.
      ctx.globalAlpha = alpha * lit;
      ctx.strokeStyle = 'rgba(254,204,68,0.9)';
      ctx.lineWidth = 1.5;
      ctx.beginPath(); ctx.arc(x, y, r + 4, 0, Math.PI * 2); ctx.stroke();
      ctx.font = '500 12.5px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif';
      const tw = ctx.measureText(label).width;
      const ly = y + r + 24 - (1 - lit) * 4;
      const bx = Math.round(x - tw / 2 - 12) + 0.5, bw = Math.round(tw + 24), by = Math.round(ly - 13) + 0.5;
      ctx.beginPath();
      if (ctx.roundRect) ctx.roundRect(bx, by, bw, 26, 9); else ctx.rect(bx, by, bw, 26);
      ctx.fillStyle = 'rgba(46,46,46,0.92)';
      ctx.fill();
      ctx.strokeStyle = 'rgba(255,255,255,0.14)';
      ctx.lineWidth = 1;
      ctx.stroke();
      ctx.fillStyle = '#ececec';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(label, x, by + 13);
    }
    ctx.globalAlpha = 1;
    g.sprites.push({ to: body, x, y, r, sunView, lat, lng });
  }

  // A gold light over each world and selection, hidden past the horizon.
  function drawBeacons(ctx, g, view, fade) {
    const map = g.map;
    const near = clamp((3.6 - map.getZoom()) / 0.8, 0, 1) * fade;
    if (near <= 0) return;
    const horizon = 1 / g.cameraDistance();
    // Beacons that land within a few pixels of one another light once, not brighter and wider.
    const lit = [];
    for (const b of g.beacons) {
      const facing = dot(sphereVector(b.lat, b.lng), view.out);
      if (facing <= horizon) continue;
      const a = near * clamp((facing - horizon) / 0.08, 0, 1);
      const p = map.project([b.lng, b.lat]);
      if (lit.some((q) => Math.abs(q.x - p.x) < 10 && Math.abs(q.y - p.y) < 10)) continue;
      lit.push(p);
      const glow = ctx.createRadialGradient(p.x, p.y, 0, p.x, p.y, 16);
      glow.addColorStop(0, `rgba(254,204,68,${0.75 * a})`);
      glow.addColorStop(0.35, `rgba(254,204,68,${0.22 * a})`);
      glow.addColorStop(1, 'rgba(254,204,68,0)');
      ctx.fillStyle = glow;
      ctx.fillRect(p.x - 16, p.y - 16, 32, 32);
      ctx.fillStyle = `rgba(255,246,214,${a})`;
      ctx.beginPath(); ctx.arc(p.x, p.y, 2.4, 0, Math.PI * 2); ctx.fill();
    }
  }

  // The sun just behind the Earth: a white core and a warm bloom, cut by the globe.
  function drawSunGlare(ctx, g, view, sun, h, alpha) {
    const forward = -dot(sun, view.back);
    if (forward <= 0.2) return;
    const focal = (h / 2) / Math.tan((g.map.transform.fov * RAD) / 2);
    // Seen from where the camera looks, which is the disc's middle only when it looks straight down.
    const eye = g.map.project(g.map.getCenter());
    const x = eye.x + (dot(sun, view.right) / forward) * focal;
    const y = eye.y - (dot(sun, view.up) / forward) * focal;
    const a = alpha * clamp((forward - 0.2) / 0.3, 0, 1);
    const bloom = ctx.createRadialGradient(x, y, 0, x, y, 220);
    bloom.addColorStop(0, `rgba(255,250,235,${0.95 * a})`);
    bloom.addColorStop(0.05, `rgba(255,236,200,${0.55 * a})`);
    bloom.addColorStop(0.3, `rgba(255,190,120,${0.12 * a})`);
    bloom.addColorStop(1, 'rgba(255,190,120,0)');
    ctx.fillStyle = bloom;
    ctx.fillRect(x - 220, y - 220, 440, 440);
    ctx.fillStyle = `rgba(255,255,250,${a})`;
    ctx.beginPath(); ctx.arc(x, y, 5, 0, Math.PI * 2); ctx.fill();
    if (a > 0.1) g.sunSpot = { x, y };
  }

  // Drawn on a scratch canvas: its ring mask (destination-in) would wipe the rest of the sky.
  let haloScratch = null;
  function drawHalo(out, body, pts, sun, cx, cy, r, alpha) {
    if (!haloScratch) haloScratch = canvas(1, 1);
    if (haloScratch.width !== out.canvas.width || haloScratch.height !== out.canvas.height) {
      haloScratch.width = out.canvas.width;
      haloScratch.height = out.canvas.height;
    }
    const ctx = haloScratch.getContext('2d');
    // All of it: a globe that just got smaller (a flight's hand-over) leaves its wider ring here.
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.globalCompositeOperation = 'source-over';
    ctx.clearRect(0, 0, haloScratch.width, haloScratch.height);
    ctx.setTransform(out.getTransform());
    let colour;
    if (body === 'earth') {
      colour = (l) => {
        const day = clamp((l + 0.05) / 0.35, 0, 1);
        const dusk = Math.exp(-Math.pow((l + 0.08) / 0.12, 2));
        const rr = 24 + 76 * day + 150 * dusk * (1 - day);
        const gg = 40 + 140 * day + 80 * dusk * (1 - day);
        const bb = 90 + 165 * day + 10 * dusk * (1 - day);
        const a = (0.12 + 0.88 * day + 0.5 * dusk * (1 - day)) * alpha;
        return `rgba(${rr | 0},${gg | 0},${bb | 0},${Math.min(1, a).toFixed(3)})`;
      };
    } else {
      const h = BODIES[body].halo;
      colour = (l) => {
        const a = h[3] * (0.25 + 0.75 * clamp((l + 0.1) / 0.5, 0, 1)) * alpha;
        return `rgba(${h[0]},${h[1]},${h[2]},${a.toFixed(3)})`;
      };
    }
    if (ctx.createConicGradient) {
      const stops = pts.map((p) => ({ t: (((Math.atan2(p.y - cy, p.x - cx) / (2 * Math.PI)) % 1) + 1) % 1, l: dot(p.n, sun) }))
        .sort((a, b) => a.t - b.t);
      const grad = ctx.createConicGradient(0, cx, cy);
      const first = stops[0], last = stops[stops.length - 1];
      const edge = last.l + (first.l - last.l) * ((1 - last.t) / (first.t + 1 - last.t));
      grad.addColorStop(0, colour(edge));
      stops.forEach((st) => grad.addColorStop(st.t, colour(st.l)));
      grad.addColorStop(1, colour(edge));
      ctx.fillStyle = grad;
    } else {
      ctx.fillStyle = colour(0.4);
    }
    ctx.save();
    ctx.fillRect(cx - r * 1.3, cy - r * 1.3, r * 2.6, r * 2.6);
    ctx.globalCompositeOperation = 'destination-in';
    // A ring only: hollow inside, so a globe that is fading never shows a lit disc.
    const thick = body === 'earth' ? 0.16 : 0.09;
    const inner = 0.9, span = 1 + thick - inner;
    const at = (x) => (x - inner) / span;
    const rg = ctx.createRadialGradient(cx, cy, r * inner, cx, cy, r * (1 + thick));
    rg.addColorStop(0, 'rgba(0,0,0,0)');
    rg.addColorStop(at(0.97), 'rgba(0,0,0,1)');
    rg.addColorStop(at(0.97 + thick * 0.2), 'rgba(0,0,0,0.85)');
    rg.addColorStop(at(0.97 + thick * 0.45), 'rgba(0,0,0,0.3)');
    rg.addColorStop(1, 'rgba(0,0,0,0)');
    ctx.fillStyle = rg;
    ctx.fillRect(cx - r * 1.3, cy - r * 1.3, r * 2.6, r * 2.6);
    ctx.restore();
    out.save();
    out.setTransform(1, 0, 0, 1, 0, 0);
    out.drawImage(haloScratch, 0, 0);
    out.restore();
  }

  // ---------- the Leaflet map hands over to the globe when zoomed out ----------

  // opts: body(), wanted(), shapes(), setBody(body), canTravel(), unavailable(), text(key, fallback).
  function attach(lmap, opts) {
    const host = lmap.getContainer();
    const el = document.createElement('div');
    el.className = 'arnis-globe-overlay';
    host.appendChild(el);
    // The globe's own gestures stay off the Leaflet map underneath.
    L.DomEvent.disableScrollPropagation(el);
    L.DomEvent.disableClickPropagation(el);
    ['pointerdown', 'touchstart', 'keydown'].forEach((t) => el.addEventListener(t, (e) => e.stopPropagation()));

    const reduced = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    const home = homePlace();
    // Day and night as the sun has them now, or always day (the setting under Map Theme).
    let dayNight = opts.dayNight ? opts.dayNight() !== false : true;
    let globe = null;
    let active = false;
    let failed = false;
    let busy = false;
    let pending = false;
    let leaving = null;
    // At the opening view, untouched: a resize frames it again.
    let atRest = false;

    const enabled = () => !failed && opts.wanted() && support().ok;

    // A flight is over: a body or theme picked during it is acted on now.
    function idle() {
      busy = false;
      if (pending) {
        pending = false;
        api.refresh();
      }
    }

    // Where the whole globe rests: centred, just under the logo and above the footer. The card
    // may cover a corner of it on a narrow window; a selection is framed beside the card instead.
    function restFrame() {
      const w = el.clientWidth, h = el.clientHeight;
      const ins = (opts.insets && opts.insets()) || {};
      const top = Math.max(ins.top || 0, 18) + 6;
      const bottom = h - Math.max(ins.bottom || 0, 18) - 6;
      const avoid = ins.avoid || [];
      const cx = w / 2;
      const fit = (from) => {
        let r = Math.max(60, (bottom - from) / 2);
        const clear = (rr) => avoid.every((b) => {
          const y = from + rr;
          const dx = Math.max(b.left - cx, 0, cx - b.right);
          const dy = Math.max(b.top - y, 0, y - b.bottom);
          return Math.hypot(dx, dy) >= rr + 14;
        });
        while (!clear(r) && r > 60) r -= 2;
        return { cx, cy: from + r, r };
      };
      // Under what covers the top (Classic's search) when that leaves more globe than shrinking.
      let best = fit(top);
      const under = Math.max(top, ...avoid.filter((b) => b.top < h / 3).map((b) => b.bottom + 10));
      if (under > top) {
        const alt = fit(under);
        if (alt.r > best.r) best = alt;
      }
      return best;
    }

    // Camera padding that puts the globe's middle at the frame's.
    function padFor(f) {
      const dx = 2 * f.cx - el.clientWidth, dy = 2 * f.cy - el.clientHeight;
      return { left: Math.max(0, dx), right: Math.max(0, -dx), top: Math.max(0, dy), bottom: Math.max(0, -dy) };
    }

    // The place in the middle of the view, where the flat map takes over.
    function middle() {
      const m = globe.map;
      let c = null;
      try { c = m.unproject([el.clientWidth / 2, el.clientHeight / 2]); } catch (_) { /* off the globe */ }
      if (!c || !isFinite(c.lat) || !isFinite(c.lng)) c = m.getCenter();
      return [c.lat, c.lng];
    }

    let reframing = 0;
    window.addEventListener('resize', () => {
      clearTimeout(reframing);
      reframing = setTimeout(() => {
        if (!active || !globe || busy || !atRest) return;
        const f = restFrame();
        globe.map.jumpTo({ zoom: zoomForDisc(globe.map, f.r, globe.map.getCenter().lat), padding: padFor(f) });
      }, 160);
    });

    let credited = null;
    function credit(body) {
      const control = lmap.attributionControl;
      if (!control) return;
      if (credited) control.removeAttribution(credited);
      credited = body ? CREDITS[body] : null;
      if (credited) control.addAttribution(credited);
    }

    function fail(reason, remember) {
      if (failed) return;
      failed = true;
      document.documentElement.classList.remove('globe-boot');
      credit(null);
      log('warn', 'Globe off: ' + reason + '. The flat map is used instead.');
      if (remember) { try { localStorage.setItem(SLOW_KEY, '1'); } catch (_) { /* not kept */ } }
      supportCache = { ok: false, reason: reason };
      active = false;
      el.classList.remove('is-on');
      host.classList.remove('globe-active');
      el.style.display = 'none';
      if (globe) { try { globe.destroy(); } catch (_) { /* already gone */ } globe = null; }
      opts.unavailable();
    }

    // The first seconds of motion show whether this computer keeps up.
    function watchFrames() {
      const deltas = [];
      let last = performance.now();
      const started = last;
      const step = (now) => {
        if (!globe || failed) return;
        if (globe.map.isMoving()) deltas.push(now - last);
        last = now;
        if (deltas.length < 45 && now - started < 9000) { requestAnimationFrame(step); return; }
        if (deltas.length < 20) return;
        deltas.sort((a, b) => a - b);
        const median = deltas[deltas.length >> 1];
        if (median > 55) fail(`it drew at ${Math.round(1000 / median)} frames a second`, true);
      };
      requestAnimationFrame(step);
    }

    function make(center, zoom) {
      try {
        globe = create(el, {
          center: center,
          zoom: zoom,
          body: opts.body(),
          home: home || { lat: 30, lng: 10 },
          dayNight: dayNight,
          text: opts.text,
          insets: opts.insets,
          onSun: (spot) => { if (opts.onSun) opts.onSun(spot); },
          onTravel: (to, sprite) => { if (opts.canTravel()) travel(to, sprite); },
        });
      } catch (e) {
        fail('it could not start (' + e.message + ')', false);
        return false;
      }
      // For the window tests.
      el.arnisGlobe = globe;
      globe.map.getCanvas().addEventListener('webglcontextlost', () => fail('the graphics context was lost', false));
      globe.map.on('zoom', (e) => {
        // Zooming in past the hand-over gives the flat map back, at the same place.
        if (!active || busy || !e.originalEvent) return;
        if (globe.map.getZoom() > GLOBE_AT) {
          const c = middle();
          globe.map.stop();
          globe.map.jumpTo({ zoom: GLOBE_AT });
          hide(c, LEAFLET_GLOBE_AT + 1);
        }
      });
      globe.map.on('movestart', (e) => { if (e.originalEvent) atRest = false; });
      watchFrames();
      return true;
    }

    // Where a body is first seen: the Earth from above the computer's part of it.
    function landing(body) {
      return body === 'earth' && home ? [home.lng, home.lat] : (BODIES[body].center || [10, 30]);
    }

    // opening: 'intro' flies in from deep space, 'still' starts there (reduced motion).
    // A body picked on the flat map starts as its whole globe too, as it does after a flight.
    function show(opening) {
      if (active || !enabled()) return;
      const intro = opening === 'intro';
      // Another body only once its picture is here: offline, Mars stays on the flat map.
      const pic = spriteTex(opts.body());
      if (opts.body() !== 'earth' && loaded[pic] !== true) {
        asset(pic).then((p) => { if (p && lmap.getZoom() <= LEAFLET_GLOBE_AT) show(opening); });
        return;
      }
      const picked = !opening && opts.body() !== (globe ? globe.body : 'earth');
      if (picked) {
        const at = landing(opts.body());
        busy = true;
        lmap.setView([at[1], at[0]], LEAFLET_GLOBE_AT, { animate: false });
        busy = false;
      }
      const c = lmap.getCenter().wrap();
      const z = lmap.getZoom() - 1;
      const center = [c.lng, clamp(c.lat, -80, 80)];
      // Shown before the map is made or resized, so it measures the real size.
      clearTimeout(leaving);
      el.style.display = 'block';
      if (!globe) {
        if (!make(intro ? [center[0] + 70, center[1] * 0.3] : center, intro ? -0.3 : z + 0.25)) return;
        if (opening) {
          const f = restFrame();
          globe.map.jumpTo(intro ? { padding: padFor(f) } : { center: center, zoom: zoomForDisc(globe.map, f.r, center[1]), padding: padFor(f) });
          atRest = !intro;
        }
      } else {
        globe.setBody(opts.body());
        globe.map.resize();
        globe.map.jumpTo({ center: center, zoom: z + 0.25 });
      }
      active = true;
      host.classList.add('globe-active');
      credit(opts.body());
      globe.setSelection(opts.shapes());
      el.classList.toggle('is-intro', !!intro);
      requestAnimationFrame(() => requestAnimationFrame(() => el.classList.add('is-on')));
      if (intro) {
        // From deep space to the whole Earth under the logo, the computer's part of it in front.
        const go = () => {
          if (!active || !globe) return;
          busy = true;
          const f = restFrame();
          globe.map.easeTo({ center: center, zoom: zoomForDisc(globe.map, f.r, center[1]), padding: padFor(f), duration: 4200, easing: ease });
          globe.map.once('moveend', () => { atRest = true; idle(); });
        };
        if (globe.map.loaded()) setTimeout(go, 500); else globe.map.once('load', () => setTimeout(go, 500));
      } else if (picked) {
        const f = restFrame();
        const rest = zoomForDisc(globe.map, f.r, center[1]);
        globe.map.jumpTo({ zoom: rest + 0.25, padding: padFor(f) });
        globe.map.easeTo({ zoom: rest, duration: reduced ? 0 : 700, easing: ease });
        globe.map.once('moveend', () => { atRest = true; });
      } else if (!opening) {
        // A short pull back into space while it fades in.
        globe.map.easeTo({ zoom: z, duration: reduced ? 0 : 700, easing: ease });
      }
    }

    function hide(center, zoom) {
      if (!active) return;
      active = false;
      if (center) lmap.setView(center, zoom, { animate: false });
      el.classList.remove('is-on', 'is-intro');
      host.classList.remove('globe-active');
      credit(null);
      leaving = setTimeout(() => { if (!active) el.style.display = 'none'; }, 500);
    }

    // Off to another body: this globe drops away and the other grows from where it was in the sky.
    function travel(to, sprite, switched) {
      if (!globe || busy || to === globe.body) return;
      busy = true;
      // Without a picture of the destination (offline), the flat map takes it from here.
      asset(spriteTex(to)).then((pic) => {
        if (!globe) { busy = false; return; }
        if (!pic) {
          busy = false;
          if (!switched) opts.setBody(to);
          hide();
          return;
        }
        fly(to, sprite, switched);
      });
    }

    function fly(to, sprite, switched) {
      const map = globe.map;
      const canvasEl = map.getCanvas();
      const w = el.clientWidth, h = el.clientHeight;
      atRest = false;
      // It arrives a little smaller than it rests, then settles in.
      const rest = restFrame();
      const finalR = rest.r * 0.82;
      const dest = landing(to);
      const sunView = sprite ? sprite.sunView : [-0.48, 0.42, 0.8];
      const t = {
        out: 0,
        spriteAlpha: 1,
        drift: [0, 0],
        sprite: {
          body: to, sunView: sunView, lat: sprite ? sprite.lat : dest[1], lng: sprite ? sprite.lng : dest[0],
          x0: sprite ? sprite.x : w / 2, y0: sprite ? sprite.y : h / 2, r0: sprite ? sprite.r : 6, r1: finalR,
          x1: rest.cx, y1: rest.cy,
        },
      };
      globe.prepare(to, sunView, t.sprite.lat, t.sprite.lng);
      globe.travel = t;
      // As if the camera turned to the other body: everything shifts the way it travels to the
      // middle, so this globe slides off the far side instead of crossing its path.
      const away = [(w / 2 - t.sprite.x0) * 0.5, (h / 2 - t.sprite.y0) * 0.5];
      const duration = reduced ? 1 : 1400;
      const t0 = performance.now();
      const frame = (now) => {
        const k = clamp((now - t0) / duration, 0, 1);
        const e = ease(k);
        t.out = e;
        t.drift = [away[0] * 0.4 * e, away[1] * 0.4 * e];
        canvasEl.style.transform = `translate(${away[0] * e}px, ${away[1] * e}px) scale(${1 - 0.7 * e})`;
        canvasEl.style.opacity = String(1 - e);
        map.triggerRepaint();
        if (k < 1) { requestAnimationFrame(frame); return; }
        arrive();
      };
      requestAnimationFrame(frame);

      function arrive() {
        // The flat map follows first, so its events find the globe busy.
        if (!switched) opts.setBody(to);
        globe.drawn[to] = false;
        globe.setBody(to);
        credit(to);
        // The same size and place the picture had, so the hand-over does not show.
        map.jumpTo({ center: dest, zoom: zoomForDisc(map, finalR, dest[1]), padding: padFor(rest) });
        canvasEl.style.transform = '';
        const start = performance.now();
        const wait = () => {
          if (!globe) return;
          if (!globe.drawn[to] && performance.now() - start < 6000) { requestAnimationFrame(wait); return; }
          const f0 = performance.now();
          const fadeIn = (now) => {
            const k = clamp((now - f0) / (reduced ? 1 : 500), 0, 1);
            canvasEl.style.opacity = String(k);
            t.spriteAlpha = 1 - k;
            map.triggerRepaint();
            if (k < 1) { requestAnimationFrame(fadeIn); return; }
            globe.travel = null;
            canvasEl.style.opacity = '';
            lmap.setView([dest[1], dest[0]], LEAFLET_GLOBE_AT, { animate: false });
            busy = false;
            map.easeTo({ zoom: zoomForDisc(map, rest.r, dest[1]), duration: reduced ? 0 : 1400, easing: ease });
            map.once('moveend', () => { atRest = true; });
            // A body picked while this flight was under way.
            if (pending) { pending = false; api.refresh(); }
          };
          requestAnimationFrame(fadeIn);
        };
        requestAnimationFrame(wait);
      }
    }

    // Keep the shapes in step with drawing, builds and world overlays while the globe shows.
    let lastShapes = '';
    setInterval(() => {
      if (!active || !globe || busy) return;
      const shapes = opts.shapes();
      const key = JSON.stringify(shapes);
      if (key !== lastShapes) { lastShapes = key; globe.setSelection(shapes); }
    }, 1000);

    lmap.on('zoomend', () => {
      if (busy) return;
      const z = lmap.getZoom();
      if (!active && z <= LEAFLET_GLOBE_AT) show(false);
      else if (active && z > LEAFLET_GLOBE_AT) hide();
      else if (active && globe) globe.map.easeTo({ center: lmap.getCenter().wrap(), zoom: z - 1, duration: reduced ? 0 : 500 });
    });
    // Drawing happens on the flat map.
    lmap.on('draw:drawstart', () => {
      if (!active) return;
      hide(middle(), LEAFLET_GLOBE_AT + 1);
    });

    // The opening: from space down to the computer's part of the world (the flat map starts there too).
    if (home && opts.body() === 'earth' && lmap.getZoom() <= LEAFLET_GLOBE_AT) {
      lmap.setView([home.lat, home.lng], LEAFLET_GLOBE_AT, { animate: false });
    }
    if (enabled() && lmap.getZoom() <= LEAFLET_GLOBE_AT) show(reduced ? 'still' : 'intro');
    // maps.html starts in space so the flat map never flashes before the globe; it shows from
    // here once the globe is fully up, or at once without one.
    const boot = () => document.documentElement.classList.remove('globe-boot');
    if (active) setTimeout(boot, reduced ? 0 : 1600);
    else boot();

    const api = {
      // After the body, the theme or the selection changed on the flat map.
      refresh() {
        if (busy) { pending = true; return; }
        if (active && !enabled()) { hide(); return; }
        if (!active && lmap.getZoom() <= LEAFLET_GLOBE_AT) show(false);
        if (active && globe) {
          // The toolbar toggle: fly there.
          if (globe.body !== opts.body()) travel(opts.body(), null, true);
          else globe.setSelection(opts.shapes());
        }
      },
      // Somewhere to go, from the search: across the globe if it shows, then down onto the flat map,
      // where landOn(duration) frames it.
      flyTo(target, landOn) {
        const center = target.bounds
          ? [(target.bounds[0][0] + target.bounds[1][0]) / 2, (target.bounds[0][1] + target.bounds[1][1]) / 2]
          : [target.lat, target.lng];
        const land = () => landOn(reduced ? 0 : 1.3);
        if (!active || !globe) { land(); return; }
        busy = true;
        atRest = false;
        globe.map.flyTo({ center: [center[1], center[0]], zoom: GLOBE_AT, duration: reduced ? 0 : 1800, essential: true });
        globe.map.once('moveend', () => {
          hide(center, LEAFLET_GLOBE_AT + 1);
          idle();
          setTimeout(land, 60);
        });
      },
      // The theme was picked again: give a globe that stuttered before another go.
      setDayNight(on) {
        dayNight = on !== false;
        if (globe) globe.setDayNight(dayNight);
      },
      retry() {
        forgetSlow();
        failed = false;
      },
      active: () => active,
      // The flat map's zoom at or below which the globe takes over, when it would (bbox.js wheel glide).
      takesOverAt: () => (enabled() ? LEAFLET_GLOBE_AT : -Infinity),
    };
    return api;
  }

  window.ArnisGlobe = {
    create: create,
    attach: attach,
    supported: () => support().ok,
    subsolarPoint: subsolarPoint,
    sublunarPoint: sublunarPoint,
  };
})();
