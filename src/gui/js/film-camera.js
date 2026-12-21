// Not said anywhere: GitHub made a film about Arnis in Munich, and its camera still stands on the hill
// in the Olympiapark. It shows on the flat map once the park fills it; a click opens the film's card.
(function () {
  'use strict';

  const AT = [48.1697, 11.5517];
  const FROM_ZOOM = 16;
  // Screen pixels to a drawn one.
  const PIXEL = 2;

  const COLOURS = {
    K: '#1c1a22', S: '#e4e7ee', s: '#a9b0bf', D: '#6d7690', d: '#555d75', R: '#ff4b3e', Y: '#fecc44', G: '#8fd3ff', T: '#c79a5e',
  };
  const REELS = [
    ['..KKKK..KKKK......', '.KSSSsKKSSSsK.....', 'KSKSSsKSKSSsKK....', 'KSSKSsKSSKSsKK....', '.KSSSsKKSSSsK.....'],
    ['..KKKK..KKKK......', '.KSSSsKKSSSsK.....', 'KSSKSsKSSKSsKK....', 'KSKSSsKSKSSsKK....', '.KSSSsKKSSSsK.....'],
  ];
  const BODY = [
    '.KKKKKKKKKKKK..KK.', 'KDDDDDDDDDDDK.KGK.', 'KDRRDDDDDDDDKKGGK.', 'KDRRDDDDDDDDKdGGK.', 'KDDDDDDDDDDDKdGGK.', 'KYYYYYYYYYYYKKGGK.',
    'KddddddddddddKKGK.', '.KKKKKKKKKKKK..KK.', '....KTKTKTK.......', '...KTKKTKKTK......', '..KTK.KTK.KTK.....', '.KTK..KTK..KTK....', '.KK...KKK...KK....',
  ];
  const W = REELS[0][0].length, H = REELS[0].length + BODY.length;
  // Side by side for the animations in bbox.css: at rest, with the red light out, the reels a step on.
  const FRAMES = [{ reels: 0, rec: true }, { reels: 0, rec: false }, { reels: 1, rec: true }];

  function sheet() {
    const k = PIXEL * 2;
    const c = document.createElement('canvas');
    c.width = W * k * FRAMES.length;
    c.height = H * k;
    const g = c.getContext('2d');
    FRAMES.forEach((frame, n) => REELS[frame.reels].concat(BODY).forEach((row, y) => {
      for (let x = 0; x < W; x++) {
        if (row[x] === '.') continue;
        g.fillStyle = COLOURS[row[x] === 'R' && !frame.rec ? 'd' : row[x]];
        g.fillRect((n * W + x) * k, y * k, k, k);
      }
    }));
    return c.toDataURL();
  }

  // busy(): a tool is in use, whose clicks the camera leaves alone.
  function attach(map, { busy, onFound }) {
    let marker = null;
    function make() {
      const el = document.createElement('div');
      el.style.backgroundImage = `url(${sheet()})`;
      el.addEventListener('click', (e) => {
        if (busy() || (map.dragging && map.dragging.moved())) return;
        e.stopPropagation();
        const r = el.getBoundingClientRect();
        onFound({ x: r.left + r.width / 2, y: r.top + r.height / 2 });
      });
      // Not a Leaflet target, so a drag or a drawing that starts on it goes to the map as ever.
      return L.marker(AT, {
        icon: L.divIcon({ className: 'film-camera', html: el, iconSize: [W * PIXEL, H * PIXEL], iconAnchor: [7.5 * PIXEL, H * PIXEL] }),
        interactive: false, keyboard: false, zIndexOffset: -1000,
      });
    }
    // The Moon and Mars do not zoom in this far, so it is only ever on Earth.
    function follow() {
      const near = map.getZoom() >= FROM_ZOOM;
      if (near && !marker) marker = make();
      if (marker && near !== map.hasLayer(marker)) {
        if (near) marker.addTo(map); else marker.remove();
      }
    }
    map.on('zoomend', follow);
    follow();
  }

  window.arnisFilmCamera = { attach, art: { COLOURS, REELS, BODY, W } };
})();
