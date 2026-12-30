// Run: node tests/gui/one-world-settings.mjs
// Exercise the real One World handlers without a webview or a Minecraft server.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const main = fs.readFileSync(new URL('../../src/gui/js/main.js', import.meta.url), 'utf8');
const mode = Object.assign(new EventTarget(), {
  id: 'generation-mode-select', tagName: 'SELECT', value: 'geo-only',
  options: ['geo-terrain', 'geo-only', 'terrain-only', 'blueprint'].map(value => ({ value })),
});
const version = { options: [{ value: '' }], value: '', appendChild(o) { this.options.push(o); } };
const progress = { style: {} };
const controls = {
  [mode.id]: mode, 'one-world-group': { querySelectorAll: () => [] },
  'live-version-select': version, 'progress-info': progress,
};
const storage = new Map([['pins', JSON.stringify({ 'map-item-toggle': false })], ['version', '1.21.4']]);
const ctx = vm.createContext({
  Event, CustomEvent, console, window: new EventTarget(),
  document: { getElementById: id => controls[id], createElement: () => ({}), querySelector: () => null },
  localStorage: { getItem: k => storage.get(k), setItem: (k, v) => storage.set(k, v), removeItem: k => storage.delete(k) },
  ONE_WORLD_RESTORE_KEY: 'pins', oneWorldPinned: true, selectedCelestialBody: 'earth',
  setSettingsRowAvailable: (id, on) => { controls[id].disabled = !on; },
  refreshOneWorldDesc() {}, renderOneWorldStatus() {}, getMapFrame: () => null,
  LIVE_VERSION_KEY: 'version', LIVE_START_KEY: 'start', liveStatus: null, liveInfo: null, liveInfoLoading: null, liveInfoKey: '',
  savePath: 'saves', oneWorldFolderName: () => 'Town', selectedBBox: '', oneWorldInfo: { exists: true },
  isLiveMode: () => true, offlineModeOn: () => false, oneWorldText: (_, text) => text,
  refreshSettingsState() {}, readGenerationSettings: () => ({}), liveGameMessages() {}, onLiveStatus() {}, setWorldNameLabel() {},
});
for (const name of [
  'readOneWorldRestore', 'writeOneWorldRestore', 'controlValue', 'writeControl', 'pinControl', 'pinWorldTerrain', 'initOneWorld',
  'liveActive', 'liveHasSelection', 'loadLiveInfo', 'fillLiveVersions', 'showLiveRefusal', 'startLive', 'startGeneration',
  'parallelCellsEnabled', 'syncShapesRect',
]) {
  const start = main.search(new RegExp('^(?:async )?function ' + name + '\\(', 'm'));
  assert.notEqual(start, -1, name);
  vm.runInContext(main.slice(start, main.indexOf('\n}', start) + 2), ctx);
}

ctx.initOneWorld();
ctx.pinWorldTerrain(true);
assert.equal(mode.value, 'geo-terrain');
assert.equal(ctx.readOneWorldRestore()[mode.id], 'geo-only');
ctx.pinWorldTerrain(null);
assert.equal(mode.value, 'geo-only', 'an automatic replacement is temporary');
ctx.pinWorldTerrain(true);
mode.value = 'blueprint';
mode.dispatchEvent(new Event('change', { bubbles: true })); // the mode card
assert.deepEqual(JSON.parse(storage.get('pins')), { 'map-item-toggle': false }, 'only the old mode pin is gone');
ctx.pinWorldTerrain(null);
assert.equal(mode.value, 'blueprint', 'an explicit new choice survives leaving One World');
ctx.pinWorldTerrain(false);
assert.equal(mode.value, 'geo-only');
ctx.pinWorldTerrain(true);
assert.equal(mode.value, 'blueprint', 'switching worlds restores the compatible preference');
assert.equal(ctx.readOneWorldRestore()[mode.id], undefined);

let attempts = 0;
const started = [];
ctx.invoke = async (cmd, params) => {
  if (cmd === 'gui_live_info') return ++attempts < 3
    ? { error: 'Manifest unavailable', versions: [] }
    : { error: null, versions: ['1.21.4', '1.21.5'], default_version: '1.21.5' };
  if (cmd === 'gui_live_eula_accepted') return true;
  assert.equal(cmd, 'gui_live_start');
  started.push(params.options.version);
};
await ctx.loadLiveInfo();
assert.equal(ctx.liveInfo, null, 'a failed manifest request is not cached');
await ctx.startLive();
assert.equal(attempts, 2, 'Play retries the version list');
assert.equal(progress.textContent, 'Manifest unavailable');
assert.deepEqual(started, [], 'an unavailable manifest cannot silently change the server version');
await ctx.startLive();
assert.deepEqual(started, ['1.21.4'], 'the saved version wins over Automatic after recovery');

const shapes = [];
controls['meld-workers-select'] = { value: 'auto' };
Object.assign(ctx, {
  isOneWorldEnabled: () => true, meldOn: () => true, postToMap: m => shapes.push(m.mode),
  outline: null, selectedShapes: null, refreshBboxSelectionInfo() {},
});
ctx.syncShapesRect();
ctx.isLiveMode = () => false;
ctx.syncShapesRect();
assert.deepEqual(shapes, ['rect', 'pieces'], 'Live uses the rectangle even with a saved worker count');

// A confirmation for one folder cannot start the job in a newly validated folder.
Object.assign(ctx, {
  tour: null, liveActive: () => false, selectedWorldFormat: 'java',
  SAVE_PATHS: { java: { inputId: 'path' } }, pendingSavePaths: new Map(),
  isPiecesJob: () => true, currentCellsKey: () => ctx.savePath,
  generationButtonEnabled: true, bakeRunning: false, selectedShapes: null,
  isLiveMode: () => false, precomputeRunning: false, planMaskReady: () => true,
  enabledToggle: () => false, planPieces: () => null,
  setGenerationButtonEnabled() { assert.fail('started a job without a new confirmation'); },
});
let release;
ctx.pendingSavePaths.set('path', new Promise(resolve => { release = resolve; }));
const confirmation = ctx.startGeneration(true);
ctx.savePath = 'another folder';
release(true);
await confirmation;
console.log('one-world-settings: ok');
