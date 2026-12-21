// GitHub's film about Arnis: when its card (index.html #film-card) offers itself, once on each
// computer. The film camera in Munich's Olympiapark (film-camera.js) opens the card at any time.

export const FILM_URL = 'https://www.youtube.com/watch?v=kyWeV-o1hDE';

const SEEN_KEY = 'arnis-film';
const WORLDS_KEY = 'arnis-worlds-done';
// By then Arnis is no longer new to them, and the Discord invite (a session's second world) is past.
const FROM_WORLD = 5;
// The film runs 1:50: while a world builds it is offered only if there is time to watch all of it.
const WATCH_S = 120;
// The first estimates of a build jump around.
const SETTLE_MS = 10000;

export function worldsDone(store = localStorage) {
  try { return Math.max(0, parseInt(store.getItem(WORLDS_KEY), 10) || 0); } catch (_) { return 0; }
}

export function countWorld(store = localStorage) {
  try { store.setItem(WORLDS_KEY, String(worldsDone(store) + 1)); } catch (_) { /* not counted */ }
}

export function markFilmSeen(store = localStorage) {
  try { store.setItem(SEEN_KEY, 'seen'); } catch (_) { /* nothing kept */ }
}

// Without storage it could not be remembered, so it is not offered.
function unseen(store) {
  try { return store.getItem(SEEN_KEY) === null; } catch (_) { return false; }
}

// While the fifth world or a later one builds: `left` seconds to go, estimated for `sinceMs`.
export function filmDueWhileBuilding(left, sinceMs, store = localStorage) {
  return left >= WATCH_S && sinceMs >= SETTLE_MS && worldsDone(store) + 1 >= FROM_WORLD && unseen(store);
}

// After a world, for those whose builds are all too short to watch it meanwhile.
export function filmDueAfterWorld(store = localStorage) {
  return worldsDone(store) >= FROM_WORLD && unseen(store);
}
