// "New!" on what came with this release: a badge (data-new, its key) shows on the first three starts
// and goes for good once it is clicked or data-new-when matches. A sidebar section carries one while
// it holds one; clicked, that one goes for good too, and the badges inside stay.
// On a computer that never ran Arnis (firstStart) nothing is new, so every badge is spent at once.
export function initNewBadges(doc = document, store = localStorage, { firstStart = false } = {}) {
  const all = Array.from(doc.querySelectorAll('.new-badge[data-new]'));
  if (!all.length) return;
  const template = all[0].cloneNode();
  const read = (key) => {
    try { return { starts: 0, used: false, ...JSON.parse(store.getItem(`arnis-new-${key}`) || '{}') }; } catch (_) { return { starts: 0, used: false }; }
  };
  const write = (key, s) => { try { store.setItem(`arnis-new-${key}`, JSON.stringify(s)); } catch (_) { /* shown again */ } };
  // A setting row hides its unused revert button while a badge sits in its heading (settings.css).
  const row = (b) => b.closest('.setting-heading')?.closest('.settings-row');
  const drop = (key) => doc.querySelectorAll(`.new-badge[data-new="${key}"]`).forEach((b) => {
    row(b)?.classList.remove('has-new-badge');
    b.remove();
  });
  const inSection = (item) => Array.from(doc.getElementById(item.dataset.target)?.querySelectorAll('.new-badge[data-new]') || []);
  const markSections = () => {
    doc.querySelectorAll('.settings-nav-item').forEach((item) => {
      const up = inSection(item).some((b) => !read(b.dataset.new).noted);
      const mark = item.querySelector('.new-badge');
      if (up && !mark) {
        const b = template.cloneNode();
        delete b.dataset.new;
        delete b.dataset.newWhen;
        item.insertBefore(b, item.querySelector('.settings-nav-dot'));
      } else if (!up && mark) mark.remove();
    });
  };
  const open = new Map();
  for (const key of new Set(all.map((b) => b.dataset.new))) {
    const when = all.find((b) => b.dataset.new === key && b.dataset.newWhen)?.dataset.newWhen || '';
    const seen = read(key);
    if (firstStart || (when && doc.querySelector(when))) seen.used = true;
    if (seen.used || seen.starts >= 3) {
      write(key, seen);
      drop(key);
      continue;
    }
    seen.starts += 1;
    write(key, seen);
    all.filter((b) => b.dataset.new === key).forEach((b) => row(b)?.classList.add('has-new-badge'));
    open.set(key, when);
  }
  markSections();
  if (!open.size) return;
  const EVENTS = ['change', 'click'];
  const spend = (key) => {
    write(key, { ...read(key), used: true });
    drop(key);
    open.delete(key);
  };
  // A greyed row lets a click through to what holds it, so there the badge is found by its place.
  const clicked = ({ target, clientX: x, clientY: y }) => target?.closest?.('.new-badge') || all.find((b) => {
    if (!open.has(b.dataset.new) || !target?.contains?.(b)) return false;
    const r = b.getBoundingClientRect();
    return x >= r.left && x < r.right && y >= r.top && y < r.bottom;
  });
  const later = (event) => {
    const badge = event?.type === 'click' && clicked(event);
    const item = badge && badge.closest('.settings-nav-item');
    if (item) {
      for (const b of inSection(item)) write(b.dataset.new, { ...read(b.dataset.new), noted: true });
    } else if (badge) {
      // The badge sits in the setting's label, whose click would switch the setting.
      event.preventDefault();
      spend(badge.dataset.new);
    }
    setTimeout(check, 0);
  };
  const check = () => {
    for (const [key, when] of open) if (when && doc.querySelector(when)) spend(key);
    markSections();
    if (!open.size) for (const ev of EVENTS) doc.removeEventListener(ev, later);
  };
  for (const ev of EVENTS) doc.addEventListener(ev, later);
}
