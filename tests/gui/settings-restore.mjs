// Run: node tests/gui/settings-restore.mjs
// Exercise the store through the same events as the panel, including a restart
// while the selected world is forcing values into the controls.
import assert from 'node:assert/strict';
import { initSettingsStore, flushSettingsStore, refreshSettingsState } from '../../src/gui/js/settings-store.js';

const controls = new Map();
const scroll = new EventTarget();
const storage = new Map();
globalThis.window = new EventTarget();
globalThis.localStorage = {
  getItem: (key) => storage.get(key) ?? null,
  setItem: (key, value) => storage.set(key, value),
  removeItem: (key) => storage.delete(key),
};
globalThis.CSS = { escape: String };
globalThis.document = Object.assign(new EventTarget(), {
  getElementById: (id) => controls.get(id),
  querySelector: () => scroll,
  createElement: () => button(),
});
function button() {
  const classes = new Set();
  return Object.assign(new EventTarget(), {
    classList: { contains: (c) => classes.has(c), add: (c) => classes.add(c), remove: (c) => classes.delete(c) },
    dataset: {}, setAttribute() {}, querySelector: () => null,
    click() { if (!this.disabled) this.dispatchEvent(new Event('click')); },
  });
}
function field(id, props) {
  const label = Object.assign(button(), { insertBefore(b) { row.revert = b; } });
  const row = {
    querySelector: (s) => s === ':scope > label' ? label : row.revert,
    classList: { toggle() {} },
  };
  const el = Object.assign(new EventTarget(), { closest: () => row, row }, props);
  controls.set(id, el);
  return el;
}
function group(id, def, options) {
  const buttons = options.map((v) => ({
    getAttribute: () => v,
    classList: { contains: () => el.active === v },
    click() { if (!this.disabled) el.select(v); },
  }));
  const el = field(id, {
    active: def, select(v) { this.active = v; },
    querySelectorAll: () => buttons,
    querySelector: (s) => buttons.find((b) =>
      b.getAttribute() === (s === '.segment.active' ? el.active : s.match(/"(.+)"/)?.[1] ?? def)),
  });
  return el;
}
const reset = button();
controls.set('reset-settings-button', reset);
const scale = field('scale-value-slider', { defaultValue: '1', value: '1', min: '0.05', max: '2.5', step: '0.05' });
const time = field('world-time-slider', { defaultValue: '720', value: '720', min: '0', max: '1440', step: '10' });
const generation = field('generation-mode-select', { value: 'geo-terrain', options: [{ value: 'geo-terrain' }, { value: 'geo-only' }] });
const map = field('map-item-toggle', { checked: true, defaultChecked: true });
const aws = field('aws-only-elevation-toggle', { checked: false, defaultChecked: false });
const border = field('meld-world-border-toggle', { checked: false, defaultChecked: false });
const extend = field('disable-height-limit-toggle', { defaultChecked: true, checked: true });
const margin = field('meld-margin-input', { value: '0', defaultValue: '0', min: '0', max: '4', step: '1' });
const compression = field('meld-blinear-level-input', { value: '6', defaultValue: '6', min: '1', max: '22', step: '1' });
const measured = field('measured-trees-toggle', { checked: true, defaultChecked: true, disabled: true });
const token = field('mapillary-token', { value: 'keep', defaultValue: '' });
const telemetry = field('telemetry-toggle', { checked: true, defaultChecked: false });
const one = group('one-world-group', 'off', ['off', 'on', 'live']);
const source = group('facade-source-group', 'off', ['off', 'preset', 'mapillary']);
const mode = group('facade-mode-group', 'photos', ['blocks', 'photos']);
const version = field('live-version-select', { value: '', options: [{ value: '', defaultSelected: true }] });
let liveVersion = '1.21.1';
version.addEventListener('change', () => { liveVersion = version.value; });
let facadeSource = 'preset';
let facadeMode = 'photos';
source.select = (v) => { facadeSource = v; };
mode.select = (v) => { facadeMode = v; };
// In One World only blocks are available and a stored Preset is shown as Off.
mode.active = 'blocks';
mode.querySelector('[data-default]').disabled = true;
let pins = { 'scale-value-slider': 1.25, 'disable-height-limit-toggle': false, 'aws-only-elevation-toggle': true };
let bedrock = false;
let running = false;
let earthTime = null;
const save = () => {
  scroll.dispatchEvent(new Event('input'));
  flushSettingsStore();
  return JSON.parse(storage.get('arnis-settings')).values;
};
storage.set('arnis-settings', JSON.stringify({ version: 1, values: {
  'one-world-toggle': true, 'scale-value-slider': 2, 'facade-mode-group': 'blocks',
  'meld-margin-input': '2blocks', 'meld-blinear-level-input': 4.5,
} }));
initSettingsStore({
  getFacadeSource: () => facadeSource, getFacadeMode: () => facadeMode, getLiveVersion: () => liveVersion,
  readOneWorldRestore: () => pins, clearOneWorldRestore: () => { pins = {}; },
  getEarthTime: () => earthTime, clearEarthTime: () => { if (earthTime !== null) earthTime = 720; },
  worldFormatChanged: () => bedrock, resetWorldFormat: () => { bedrock = false; }, canReset: () => !running,
});
assert.equal(one.active, 'on', 'the old switch still migrates');
assert.equal(scale.value, '1.25', 'the last world scale cannot take over before its info loads');
assert.equal(extend.checked, false);
assert.equal(aws.checked, true);
assert.deepEqual(pins, {}, 'a new world can pin the current preferences afresh');
assert.equal(margin.value, '0', 'a partially numeric string is not a setting');
assert.equal(compression.value, '6', 'the backend takes whole compression levels');
assert.equal(mode.row.revert.tabIndex, -1, 'a forced mode has no usable undo');
pins = { 'scale-value-slider': 1.25, 'disable-height-limit-toggle': false, 'generation-mode-select': 'geo-only', 'map-item-toggle': true };
scale.value = '2';
extend.checked = true;
map.checked = false;
pins['aws-only-elevation-toggle'] = false;
border.checked = true;
pins['meld-world-border-toggle'] = false;
assert.deepEqual(save(), {
  'one-world-group': 'on', 'scale-value-slider': 1.25, 'disable-height-limit-toggle': false, 'generation-mode-select': 'geo-only',
}, 'only preferences go into the store, never a pinned scale, a forced mode or a credential');
aws.checked = false;
pins['aws-only-elevation-toggle'] = true;
assert.equal(save()['aws-only-elevation-toggle'], true);
running = true;
refreshSettingsState();
assert.ok(reset.disabled, 'a running Live server locks its settings against global reset');
running = false;
refreshSettingsState();
reset.click();
reset.click();
assert.equal(one.active, 'off');
assert.equal(scale.value, '1');
assert.equal(generation.value, 'geo-terrain');
assert.equal(facadeSource, 'off', 'the hidden preset is reset even when Off was already shown');
assert.equal(facadeMode, 'photos');
assert.equal(liveVersion, '', 'the saved Live version is cleared before the choices finish loading');
assert.equal(token.value, 'keep');
assert.ok(telemetry.checked);
assert.ok(!storage.has('arnis-settings'));
assert.ok(reset.disabled, 'only a credential, consent and a forced block mode remain');
bedrock = true;
refreshSettingsState();
assert.ok(!reset.disabled, 'the world format alone can be reset');
reset.click();
reset.click();
assert.ok(!bedrock);
measured.checked = false;
refreshSettingsState();
assert.equal(measured.row.revert.tabIndex, -1);
assert.ok(!reset.disabled, 'global reset still reaches preferences behind a disabled master');
reset.click();
reset.click();
assert.ok(measured.checked);
margin.value = '';
refreshSettingsState();
assert.equal(margin.row.revert.tabIndex, 0, 'a cleared numeric field still offers its default');
margin.row.revert.click();
assert.equal(margin.value, '0');
flushSettingsStore();
earthTime = 1200;
time.defaultValue = '0';
time.value = '30';
assert.deepEqual(save(), { 'world-time-slider': 1200 }, 'the Moon clock is local to this session');
time.row.revert.click();
assert.equal(time.value, '0', 'revert uses the Moon default');
assert.ok(!reset.disabled, 'the saved Earth time still differs from its default');
reset.click();
reset.click();
assert.equal(earthTime, 720, 'global reset also clears the Earth preference');
assert.deepEqual(save(), {});
console.log('settings-restore ok');
