// Persistence, per-setting revert and global reset for the Settings modal.
// Values live in one localStorage blob. The preferences that already had their
// own keys (language, map theme, world format, Luanti, the save paths,
// telemetry) keep them and are only listed here for revert and reset.
// Defaults come from the HTML attributes, which JS assignments never change,
// so there is no ordering hazard with initSettings().
// Restore and revert always write through the control and dispatch real
// events, so the existing side-effect handlers run unchanged.

import { SETTINGS_REFRESHED_EVENT } from './settings-layout.js';

const STORAGE_KEY = 'arnis-settings';

// Bump only when stored values need migrating, not when settings are added.
const SCHEMA_VERSION = 1;

const OWN = 'own'; // stored by this module
const EXTERNAL = 'external'; // stored elsewhere, revert/reset only
const NONE = 'none'; // never stored, revert only

// Every user-changeable control in the Settings modal, in restore order.
// kind picks how the value is read, compared and written.
const SETTINGS = [
  // Generation
  { id: 'generation-mode-select', kind: 'select', store: OWN },
  { id: 'overture-toggle', kind: 'checkbox', store: OWN },
  { id: 'use-3d-toggle', kind: 'checkbox', store: OWN },
  { id: 'interior-toggle', kind: 'checkbox', store: OWN },
  { id: 'height-multiplier-slider', kind: 'number', store: OWN },
  { id: 'fillground-toggle', kind: 'checkbox', store: OWN },
  { id: 'caves-toggle', kind: 'checkbox', store: OWN },
  { id: 'canopy-height-toggle', kind: 'checkbox', store: OWN },
  { id: 'max-tree-size-group', kind: 'segmented', store: OWN, valueAttr: 'data-max-tree-size' },
  { id: 'field-preset-group', kind: 'segmented', store: OWN, valueAttr: 'data-field-preset' },
  { id: 'flood-level-slider', kind: 'number', store: OWN },
  { id: 'legacy-trees-toggle', kind: 'checkbox', store: OWN },
  { id: 'winter-toggle', kind: 'checkbox', store: OWN },
  { id: 'lidar-toggle', kind: 'checkbox', store: OWN },
  { id: 'garden-detail-toggle', kind: 'checkbox', store: OWN },
  { id: 'measured-trees-toggle', kind: 'checkbox', store: OWN },
  { id: 'measured-heights-toggle', kind: 'checkbox', store: OWN },
  { id: 'measured-roofs-toggle', kind: 'checkbox', store: OWN },
  { id: 'lidar-limit-group', kind: 'segmented', store: OWN, valueAttr: 'data-lidar-limit' },
  { id: 'post-apocalyptic-toggle', kind: 'checkbox', store: OWN },
  { id: 'christmas-group', kind: 'segmented', store: OWN, valueAttr: 'data-christmas' },

  // World
  { id: 'gamemode-group', kind: 'segmented', store: OWN, valueAttr: 'data-gamemode', preference: 'getGameMode' },
  { id: 'world-time-slider', kind: 'number', store: OWN },
  { id: 'world-type-group', kind: 'segmented', store: OWN, valueAttr: 'data-world-type' },
  { id: 'mc-version-select', kind: 'select', store: OWN },
  { id: 'mob-spawning-group', kind: 'segmented', store: OWN, valueAttr: 'data-mob-spawning' },
  { id: 'map-item-toggle', kind: 'checkbox', store: OWN },
  // The version list comes from Mojang after start-up, so the choice keeps a key of its own.
  { id: 'live-version-select', kind: 'select', store: EXTERNAL, preference: 'getLiveVersion' },
  { id: 'live-view-distance-select', kind: 'select', store: OWN },
  { id: 'live-lan-toggle', kind: 'checkbox', store: OWN },
  { id: 'signage-group', kind: 'segmented', store: OWN, valueAttr: 'data-signage' },

  // Gameplay
  { id: 'discoveries-toggle', kind: 'checkbox', store: OWN },
  { id: 'traffic-lights-toggle', kind: 'checkbox', store: OWN },
  { id: 'moving-cars-toggle', kind: 'checkbox', store: OWN },
  { id: 'pedestrians-toggle', kind: 'checkbox', store: OWN },
  { id: 'rides-toggle', kind: 'checkbox', store: OWN },
  { id: 'police-chase-toggle', kind: 'checkbox', store: OWN },
  { id: 'zombie-outbreak-toggle', kind: 'checkbox', store: OWN },
  { id: 'disasters-toggle', kind: 'checkbox', store: OWN },
  { id: 'body-gravity-toggle', kind: 'checkbox', store: OWN },
  // The facade controls have keys of their own. The active buttons can be a
  // fallback (Off or Blocks) where panels are unavailable, not the preference.
  { id: 'facade-source-group', kind: 'segmented', store: EXTERNAL, valueAttr: 'data-facade-source', preference: 'getFacadeSource' },
  // The token keeps its own key, set up in initSettings(). Its row gets the
  // revert arrow like any other text field, but the panel's Reset leaves it
  // alone: it is a credential the user had to go and create, not a world
  // setting, and a clean slate should not cost them that.
  { id: 'mapillary-token', kind: 'text', store: EXTERNAL, resettable: false },
  { id: 'facade-mode-group', kind: 'segmented', store: EXTERNAL, valueAttr: 'data-facade-mode', preference: 'getFacadeMode' },
  { id: 'facade-detail-group', kind: 'segmented', store: EXTERNAL, valueAttr: 'data-facade-detail' },
  { id: 'disable-height-limit-toggle', kind: 'checkbox', store: OWN },
  { id: 'aws-only-elevation-toggle', kind: 'checkbox', store: OWN },
  { id: 'bake-lighting-toggle', kind: 'checkbox', store: OWN },
  { id: 'voxy-lod-toggle', kind: 'checkbox', store: OWN },
  { id: 'dh-lod-toggle', kind: 'checkbox', store: OWN },
  { id: 'scale-value-slider', kind: 'number', store: OWN },

  // Meld features. Off, none of the controls below is shown or sent.
  { id: 'advanced-meld-features-toggle', kind: 'checkbox', store: OWN },
  // Main page layout: auto follows the switch above; map-first or classic override it.
  { id: 'layout-select', kind: 'select', store: OWN },
  { id: 'meld-workers-select', kind: 'select', store: OWN },
  { id: 'meld-snap-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-margin-input', kind: 'number', store: OWN },
  { id: 'meld-piece-size-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-piece-order-select', kind: 'select', store: OWN },
  { id: 'meld-skip-built-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-stitch-map-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-stretch-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-ram-budget-input', kind: 'text', store: OWN },
  { id: 'meld-threads-input', kind: 'text', store: OWN },
  { id: 'meld-seed-input', kind: 'text', store: OWN },
  { id: 'meld-ground-level-input', kind: 'text', store: OWN },
  { id: 'meld-min-y-input', kind: 'text', store: OWN },
  { id: 'meld-max-y-input', kind: 'text', store: OWN },
  { id: 'meld-road-detail-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-buildings-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-surface-patches-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-props-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-rocks-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-bushes-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-rock-density-input', kind: 'number', store: OWN },
  { id: 'meld-bush-density-input', kind: 'number', store: OWN },
  { id: 'meld-tree-realm-select', kind: 'select', store: OWN },
  { id: 'meld-tree-pack-dir-input', kind: 'text', store: OWN },
  { id: 'meld-tree-pack-mode-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-cave-style-select', kind: 'select', store: OWN },
  { id: 'meld-cave-ores-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-river-bed-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-water-detail-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-climate-mode-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-origin-input', kind: 'text', store: OWN },
  { id: 'meld-world-border-toggle', kind: 'checkbox', store: OWN },
  { id: 'meld-region-format-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-blinear-level-input', kind: 'number', store: OWN },
  { id: 'meld-osm-source-group', kind: 'segmented', store: OWN, valueAttr: 'data-v' },
  { id: 'meld-archive-folder-input', kind: 'text', store: OWN },
  { id: 'meld-pbf-url-input', kind: 'text', store: OWN },
  { id: 'meld-overpass-input', kind: 'text', store: OWN },
  { id: 'meld-offline-toggle', kind: 'checkbox', store: OWN },

  // Not persisted: picking a bbox force-resets the angle to 0 anyway.
  { id: 'rotation-angle-input', kind: 'number', store: NONE },
  // A preference, unlike the angle: it holds for every area.
  { id: 'align-streets-toggle', kind: 'checkbox', store: OWN },
  { id: 'lowered-streets-toggle', kind: 'checkbox', store: OWN },

  { id: 'enable-luanti-toggle', kind: 'checkbox', store: EXTERNAL },
  { id: 'luanti-game-group', kind: 'segmented', store: OWN, valueAttr: 'data-luanti-game' },
  // Turning Hytale off gives Advanced back, so a reset does it before resetting Advanced.
  { id: 'enable-hytale-toggle', kind: 'checkbox', store: EXTERNAL, resetFirst: true },

  // Map & Input. #bbox-coords is the area selection, not a preference, so it
  // is intentionally absent.
  { id: 'tile-theme-select', kind: 'select', store: EXTERNAL },
  { id: 'globe-day-night-toggle', kind: 'checkbox', store: OWN },
  { id: 'custom-tile-url', kind: 'text', store: EXTERNAL },

  // Application
  { id: 'save-path-input', kind: 'text', store: EXTERNAL, dynamicDefault: 'savePath' },
  { id: 'bedrock-save-path-input', kind: 'text', store: EXTERNAL, dynamicDefault: 'bedrockSavePath' },
  { id: 'luanti-save-path-input', kind: 'text', store: EXTERNAL, dynamicDefault: 'luantiSavePath' },
  { id: 'hytale-save-path-input', kind: 'text', store: EXTERNAL, dynamicDefault: 'hytaleSavePath' },
  { id: 'language-select', kind: 'select', store: EXTERNAL, dynamicDefault: 'language' },
  { id: 'open-folder-toggle', kind: 'checkbox', store: OWN },
  { id: 'discord-status-toggle', kind: 'checkbox', store: OWN },

  // Enter One World only once all preferences it can pin are in place.
  // Turning it off writes those values back, so a reset does that first.
  { id: 'one-world-group', kind: 'segmented', store: OWN, valueAttr: 'data-one-world', resetFirst: true },

  // Consent record, not a preference. The user answered it on first run and the
  // HTML default is off, so a revert or reset could only withdraw consent, which
  // is not their initial choice. No revert button, and reset leaves it alone.
  { id: 'telemetry-toggle', kind: 'checkbox', store: EXTERNAL, revertable: false },
];

// Only controls that pinControl can replace with a One World's value.
const WORLD_PINS = new Set([
  'scale-value-slider', 'height-multiplier-slider', 'disable-height-limit-toggle', 'aws-only-elevation-toggle',
  'meld-ground-level-input', 'generation-mode-select', 'map-item-toggle', 'meld-world-border-toggle',
]);

// Defaults the host resolves at runtime rather than from a DOM attribute.
const dynamicDefaults = Object.create(null);

let hooks = {};

// The clock's displayed default changes to midnight off Earth. Only the
// Earth preference survives a restart, which always opens back on Earth.
let earthTimeDefault;

// Set while restore/revert/reset writes, to suppress re-entrant saves.
let applying = false;

// Set when writing back would destroy a newer build's blob, or after storage
// has already refused a write. Persistence then lasts only for this run.
let writesSuppressed = false;

let saveTimer = null;

/* localStorage access */

// Any failure falls back to defaults rather than throwing during startup.
function readStored() {
  let raw;
  try {
    raw = localStorage.getItem(STORAGE_KEY);
  } catch (_) {
    return {};
  }
  if (!raw) return {};

  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch (_) {
    console.warn('Stored Arnis settings are not valid JSON, ignoring them.');
    clearStored();
    return {};
  }

  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return {};
  if (parsed.version !== SCHEMA_VERSION) {
    if (typeof parsed.version === 'number' && parsed.version > SCHEMA_VERSION) {
      // A newer build wrote this. Leave it alone so upgrading again restores it.
      console.warn('Arnis settings were written by a newer version, using defaults.');
      writesSuppressed = true;
      return {};
    }
    // No older schema exists yet, so anything else here is unusable.
    clearStored();
    return {};
  }

  const values = parsed.values;
  if (!values || typeof values !== 'object' || Array.isArray(values)) return {};
  // One World was a switch before it gained Live.
  if ('one-world-toggle' in values) {
    if (values['one-world-toggle'] === true && !('one-world-group' in values)) {
      values['one-world-group'] = 'on';
    }
    delete values['one-world-toggle'];
  }
  return values;
}

function writeStored(values) {
  if (writesSuppressed) return;
  try {
    localStorage.setItem(
      STORAGE_KEY,
      JSON.stringify({ version: SCHEMA_VERSION, values })
    );
  } catch (error) {
    // Quota or blocked storage. Stop retrying so a slider drag does not throw
    // once per pixel.
    writesSuppressed = true;
    console.warn('Could not persist Arnis settings:', error);
  }
}

function clearStored() {
  try {
    localStorage.removeItem(STORAGE_KEY);
  } catch (_) {
    // Nothing sensible to do.
  }
}

/* Reading and writing a control */

function elementFor(entry) {
  return document.getElementById(entry.id);
}

function currentValue(entry) {
  const el = elementFor(entry);
  if (!el) return undefined;

  switch (entry.kind) {
    case 'checkbox':
      return el.checked;
    case 'number': {
      const n = parseFloat(el.value);
      return Number.isFinite(n) ? n : undefined;
    }
    case 'segmented': {
      const active = el.querySelector('.segment.active');
      return active ? active.getAttribute(entry.valueAttr) : undefined;
    }
    default:
      return el.value;
  }
}

function defaultValue(entry) {
  const el = elementFor(entry);
  if (!el) return undefined;

  if (entry.dynamicDefault) {
    // Unresolved means unknown, so the revert button stays hidden rather than
    // offering a wrong target.
    const resolved = dynamicDefaults[entry.dynamicDefault];
    return resolved === undefined ? undefined : resolved;
  }

  switch (entry.kind) {
    case 'checkbox':
      return el.defaultChecked;
    case 'number': {
      const n = parseFloat(el.defaultValue);
      return Number.isFinite(n) ? n : undefined;
    }
    case 'segmented': {
      const marked = el.querySelector('.segment[data-default]');
      const fallback = el.querySelector('.segment');
      const seg = marked || fallback;
      return seg ? seg.getAttribute(entry.valueAttr) : undefined;
    }
    case 'select': {
      const selected = Array.from(el.options).find((o) => o.defaultSelected);
      const opt = selected || el.options[0];
      return opt ? opt.value : undefined;
    }
    default:
      return el.defaultValue;
  }
}

// Returns undefined when the stored value is unusable, so the caller keeps the
// default. This is what covers a range or option list changing between versions.
function sanitize(entry, value) {
  const el = elementFor(entry);
  if (!el || value === undefined || value === null) return undefined;

  switch (entry.kind) {
    case 'checkbox':
      return typeof value === 'boolean' ? value : undefined;

    case 'number': {
      const n = typeof value === 'string' && value.trim() ? Number(value) : value;
      if (!Number.isFinite(n) || (el.step === '1' && !Number.isInteger(n))) return undefined;
      const min = parseFloat(el.min);
      const max = parseFloat(el.max);
      if (Number.isFinite(min) && n < min) return undefined;
      if (Number.isFinite(max) && n > max) return undefined;
      return n;
    }

    case 'select': {
      if (typeof value !== 'string') return undefined;
      const known = Array.from(el.options).some((o) => o.value === value);
      return known ? value : undefined;
    }

    case 'segmented': {
      if (typeof value !== 'string') return undefined;
      const known = el.querySelector(
        `.segment[${entry.valueAttr}="${CSS.escape(value)}"]`
      );
      return known ? value : undefined;
    }

    default:
      return typeof value === 'string' ? value : undefined;
  }
}

function writeValue(entry, value) {
  const el = elementFor(entry);
  if (!el || value === undefined) return;
  // On reset the default may already be displayed while the preference is
  // different, e.g. Automatic before the Live version list has loaded.
  const updatePreference = entry.preference && (hooks[entry.preference]?.() ?? value) !== value;

  if (entry.kind === 'segmented') {
    // The group's click handler owns the active class, so click it. A greyed
    // group has disabled segments, and a disabled button ignores click(), so
    // it is lifted for the one call: the value still has to land, or a choice
    // made on Java is lost the moment the format changed.
    const seg = el.querySelector(
      `.segment[${entry.valueAttr}="${CSS.escape(String(value))}"]`
    );
    if (seg && (updatePreference || !seg.classList.contains('active'))) {
      const wasDisabled = seg.disabled;
      seg.disabled = false;
      seg.click();
      seg.disabled = wasDisabled;
    }
    return;
  }

  if (entry.kind === 'checkbox') {
    if (el.checked === value) return;
    el.checked = value;
  } else {
    const next = String(value);
    if (el.value === next && !updatePreference) return;
    el.value = next;
  }

  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
}

// A segmented group is a div. Even a partially enabled group cannot be
// reverted when its default button is disabled.
function revertDisabled(entry, el) {
  if (el.disabled) return true;
  if (entry.kind !== 'segmented') return false;
  const target = el.querySelector('.segment[data-default]') || el.querySelector('.segment');
  return !target || target.disabled;
}

function isModified(entry, current, def) {
  if (def === undefined) return false;
  // An empty number field still has a default the user can restore.
  if (entry.kind === 'number') return current === undefined || Math.abs(current - def) > 1e-9;
  return current !== def;
}

/* Persistence */

// Only stores what differs from the default, so a future change to a default
// still reaches users who never touched that setting.
function collectOwn() {
  const values = {};
  const pins = hooks.readOneWorldRestore?.() || {};
  const earthTime = hooks.getEarthTime?.();
  for (const entry of SETTINGS) {
    if (entry.store !== OWN) continue;
    if (entry.id === 'world-time-slider' && earthTime != null) {
      if (earthTime !== earthTimeDefault) values[entry.id] = earthTime;
      continue;
    }
    const personal = WORLD_PINS.has(entry.id) ? sanitize(entry, pins[entry.id]) : undefined;
    const preferred = entry.preference ? hooks[entry.preference]?.() : undefined;
    const value = personal ?? preferred ?? currentValue(entry);
    if (value === undefined) continue;
    const def = defaultValue(entry);
    if (def !== undefined && !isModified(entry, value, def)) continue;
    values[entry.id] = value;
  }
  return values;
}

// Debounced, since dragging a slider fires input on every pixel.
function scheduleSave() {
  if (applying) return;
  if (saveTimer !== null) clearTimeout(saveTimer);
  saveTimer = setTimeout(() => {
    saveTimer = null;
    writeStored(collectOwn());
  }, 200);
}

function flushSave() {
  if (saveTimer === null) return;
  clearTimeout(saveTimer);
  saveTimer = null;
  writeStored(collectOwn());
}

function restore() {
  const stored = readStored();
  // Older saves wrote the world's values into the settings and retained
  // the user's originals separately. Recover them before any async world
  // lookup, even if the lookup fails or the user immediately leaves the mode.
  const pins = hooks.readOneWorldRestore?.() || {};
  if (!writesSuppressed && Object.keys(pins).length) {
    if (['on', 'live'].includes(stored['one-world-group'])) {
      let changed = false;
      for (const entry of SETTINGS) {
        if (!WORLD_PINS.has(entry.id)) continue;
        const value = sanitize(entry, pins[entry.id]);
        const def = defaultValue(entry);
        if (value === undefined || value === (stored[entry.id] ?? def)) continue;
        if (value === def) delete stored[entry.id];
        else stored[entry.id] = value;
        changed = true;
      }
      if (changed) writeStored(stored);
    }
    if (!writesSuppressed) hooks.clearOneWorldRestore?.();
  }
  applying = true;
  try {
    for (const entry of SETTINGS) {
      if (entry.store !== OWN) continue;
      if (!Object.prototype.hasOwnProperty.call(stored, entry.id)) continue;
      const value = sanitize(entry, stored[entry.id]);
      if (value === undefined) continue;
      writeValue(entry, value);
    }
  } finally {
    applying = false;
  }
}

/* Revert and reset */

function revert(entry) {
  const def = defaultValue(entry);
  if (def === undefined) return;
  writeValue(entry, def);
  scheduleSave();
  refresh();
}

function resetAll() {
  if (hooks.canReset?.() === false) return;
  // Drop a pending write, or it would fire after clearStored and re-create it.
  if (saveTimer !== null) {
    clearTimeout(saveTimer);
    saveTimer = null;
  }

  applying = true;
  try {
    const order = [...SETTINGS.filter((e) => e.resetFirst), ...SETTINGS.filter((e) => !e.resetFirst)];
    for (const entry of order) {
      if (entry.revertable === false || entry.resettable === false) continue;
      const def = defaultValue(entry);
      if (def === undefined) continue;
      writeValue(entry, def);
    }
  } finally {
    applying = false;
  }

  // Runs even when writes are suppressed: discarding a newer build's blob is
  // what the user just asked for.
  clearStored();
  hooks.clearOneWorldRestore?.();
  hooks.clearEarthTime?.();
  writesSuppressed = false;

  // The world format toggle is on the main screen, so it has no registry entry.
  if (typeof hooks.resetWorldFormat === 'function') {
    try {
      hooks.resetWorldFormat();
    } catch (error) {
      console.error('Failed to reset world format:', error);
    }
  }

  refresh();
}

/* UI */

// Counter-clockwise circular arrow. The viewBox is cropped to the path's ink
// box so the glyph fills the button and matches the 16px tooltip icon.
const REVERT_ICON =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="4 4 16 16" aria-hidden="true">' +
  '<path transform="scale(-1,1) translate(-24,0)" d="M17.65 6.35A7.958 7.958 0 0 0 12 4c-4.42 0-7.99 3.58-8 8s3.57 8 8 8c3.73 0 6.84-2.55 7.73-6h-2.08c-.82 2.33-3.04 4-5.65 4-3.31 0-6-2.69-6-6s2.69-6 6-6c1.66 0 3.14.69 4.22 1.78L13 11h7V4l-2.35 2.35z"/>' +
  '</svg>';

// Appends a revert button to each row's setting name, right after the tooltip
// icon. Nesting it in the label is safe: the HTML spec gives a label no
// activation behaviour for interactive descendants, so this does not toggle
// the checkbox.
function injectRevertButtons(localization) {
  for (const entry of SETTINGS) {
    if (entry.revertable === false) continue;
    const el = elementFor(entry);
    if (!el) continue;

    const row = el.closest('.settings-row');
    if (!row) continue;

    // The heading holds the name; the label around it also holds the icon and
    // the description, and the button belongs beside the name.
    const label = row.querySelector(':scope > label');
    const slot = (label && label.querySelector('.setting-heading')) || label;
    if (!slot || slot.querySelector(':scope > .setting-revert')) continue;

    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'setting-revert';
    button.dataset.settingId = entry.id;
    button.innerHTML = REVERT_ICON;
    // Hidden buttons must not be keyboard reachable. Toggled in refresh().
    button.tabIndex = -1;
    button.setAttribute('aria-hidden', 'true');
    applyRevertLabel(button, localization);

    button.addEventListener('click', (event) => {
      event.preventDefault();
      revert(entry);
    });

    // No space before it: the room a name keeps for its icons has none (settings.css).
    if (slot.classList.contains('setting-heading')) {
      for (const node of Array.from(slot.childNodes)) if (node.nodeType === 3 && !node.textContent.trim()) node.remove();
    }
    // Before a "New!" badge: WebKit kept the heading's sibling-based padding stale when one went.
    slot.insertBefore(button, slot.querySelector(':scope > .new-badge'));
  }
}

function localizedString(localization, key, fallback) {
  if (localization && typeof localization[key] === 'string' && localization[key]) {
    return localization[key];
  }
  return fallback;
}

function applyRevertLabel(button, localization) {
  const text = localizedString(localization, 'reset_to_default', 'Reset to default');
  button.title = text;
  button.setAttribute('aria-label', text);
}

// Updates the modified markers and the reset button. A couple of dozen DOM
// reads, so it is fine to run on every input event.
function refresh() {
  const earthTime = hooks.getEarthTime?.();
  let anyModified = hooks.worldFormatChanged?.() || (earthTime != null && earthTime !== earthTimeDefault);

  for (const entry of SETTINGS) {
    if (entry.revertable === false) continue;
    const el = elementFor(entry);
    if (!el) continue;
    const row = el.closest('.settings-row');
    if (!row) continue;

    // A greyed out control must not advertise an action. Its stored value is
    // still restored and the button returns once it is enabled again.
    const current = currentValue(entry);
    const def = defaultValue(entry);
    const modified = !revertDisabled(entry, el) && isModified(entry, current, def);
    // Reset reaches disabled preferences too. Credentials survive it and
    // should not by themselves offer a reset that does nothing.
    if (!anyModified && entry.resettable !== false) {
      const preferred = entry.preference ? hooks[entry.preference]?.() ?? current : current;
      anyModified = isModified(entry, preferred, def);
    }

    row.classList.toggle('is-modified', modified);

    const button = row.querySelector('.setting-revert');
    if (button) {
      button.tabIndex = modified ? 0 : -1;
      button.setAttribute('aria-hidden', modified ? 'false' : 'true');
    }
  }

  const resetButton = document.getElementById('reset-settings-button');
  if (resetButton) {
    resetButton.disabled = !anyModified || hooks.canReset?.() === false;
    if (resetButton.disabled) cancelResetConfirm();
  }

  // The sidebar marks the sections that hold a modified row.
  document.dispatchEvent(new CustomEvent(SETTINGS_REFRESHED_EVENT));
}

/* Global reset button, with an inline two-step confirmation */

let confirmTimer = null;

// The button carries an icon, so only its label span is rewritten.
function setResetText(button, text) {
  const label = button.querySelector('.settings-reset-label') || button;
  label.textContent = text;
}

function cancelResetConfirm() {
  const button = document.getElementById('reset-settings-button');
  if (confirmTimer !== null) {
    clearTimeout(confirmTimer);
    confirmTimer = null;
  }
  if (!button) return;
  button.classList.remove('is-confirming');
  setResetText(button, button.dataset.idleLabel || 'Reset all settings');
}

function initResetButton(localization) {
  const button = document.getElementById('reset-settings-button');
  if (!button) return;

  applyResetLabels(button, localization);

  button.addEventListener('click', () => {
    if (button.classList.contains('is-confirming')) {
      cancelResetConfirm();
      resetAll();
      return;
    }
    // Ask once, so a stray click cannot wipe every setting. Self-cancels.
    button.classList.add('is-confirming');
    setResetText(button, button.dataset.confirmLabel);
    confirmTimer = setTimeout(cancelResetConfirm, 4000);
  });

  // Focus stays on the button after the first click, so this runs before the
  // document Escape handler. Backing out must not also close the panel.
  button.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && button.classList.contains('is-confirming')) {
      cancelResetConfirm();
      event.stopPropagation();
    }
  });
}

// The button stands alone in the sidebar, so its idle label names what it
// resets; the confirm label stays short in every locale.
function applyResetLabels(button, localization) {
  button.dataset.idleLabel = localizedString(
    localization,
    'reset_all_settings',
    'Reset all settings'
  );
  button.dataset.confirmLabel = localizedString(
    localization,
    'reset_all_settings_confirm',
    'Confirm?'
  );
  setResetText(
    button,
    button.classList.contains('is-confirming')
      ? button.dataset.confirmLabel
      : button.dataset.idleLabel
  );
}

/* Public API */

// Must run after initSettings(), so the slider label and rotation preview
// handlers are attached before restore() dispatches its events.
export function initSettingsStore(options = {}) {
  hooks = options || {};
  earthTimeDefault = parseFloat(document.getElementById('world-time-slider')?.defaultValue);

  injectRevertButtons(options.localization);
  initResetButton(options.localization);
  restore();

  const scrollable = document.querySelector('.settings-scrollable');
  if (scrollable) {
    const onEdit = () => {
      scheduleSave();
      refresh();
    };
    scrollable.addEventListener('input', onEdit);
    scrollable.addEventListener('change', onEdit);
    // The game mode group is buttons, so it never fires input or change.
    scrollable.addEventListener('click', (event) => {
      if (event.target.closest('.segment')) onEdit();
    });
  }

  window.addEventListener('beforeunload', flushSave);
  window.addEventListener('pagehide', flushSave);

  refresh();
}

// Supplies a default the host had to detect at runtime.
export function setDynamicDefault(name, value) {
  dynamicDefaults[name] = value;
  refresh();
}

// Call after changing a control from code without dispatching events.
export function refreshSettingsState() {
  refresh();
}

export function localizeSettingsStore(localization) {
  document.querySelectorAll('.setting-revert').forEach((button) => {
    applyRevertLabel(button, localization);
  });
  const resetButton = document.getElementById('reset-settings-button');
  if (resetButton) applyResetLabels(resetButton, localization);
}

export function cancelSettingsResetConfirm() {
  cancelResetConfirm();
}

// Called when the panel closes, which is more reliable than webview teardown.
export function flushSettingsStore() {
  flushSave();
}
