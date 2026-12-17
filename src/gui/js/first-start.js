// Whether this computer never ran Arnis, read when the page loads, before this start writes
// anything: someone who ran it before left one of these behind.
const EARLIER = ['telemetry-consent', 'arnis-settings', 'discord-prompt-shown', 'arnis-world-format', 'arnis-language', 'arnis-tour'];

export function neverRanBefore(store) {
  try {
    if (EARLIER.some((key) => store.getItem(key) !== null)) return false;
    for (let i = 0; i < store.length; i++) {
      if ((store.key(i) || '').startsWith('arnis-new-')) return false;
    }
    return true;
  } catch (_) {
    return false;
  }
}

export const firstStart = typeof localStorage !== 'undefined' && neverRanBefore(localStorage);
