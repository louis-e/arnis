// Run: node tests/gui/data-panel.mjs
// Download Plan: rows use the translated source names, a row with nothing to count is not
// drawn as "0 of 0", and the cache folder is named with a button to open it.
import assert from 'node:assert';

const nodes = new Map();
const node = () => ({ value: '', checked: false, hidden: false, textContent: '', children: [], listeners: {}, addEventListener(e, f) { this.listeners[e] = f; }, append(...c) { this.children.push(...c); }, replaceChildren(...c) { this.children = c; } });
globalThis.document = { createElement: node, getElementById: (id) => (nodes.has(id) ? nodes.get(id) : (nodes.set(id, node()), nodes.get(id))) };
const onWindow = {};
globalThis.window = { localization: { data_source_elevation: 'Altitudine' }, addEventListener: (e, f) => { onWindow[e] = f; } };
const { initDataPanel, refreshDataPlan, mb, initRunControls, cellsKey, useJobMask, cellAction, meldFlags } =
  await import('../../src/gui/js/meld-features.js');

const calls = [];
const plan = { cache_root: 'D:\arnis\cache', free_bytes: null, items: [
  { source: 'osm', cached: 0, total: 0, missing_bytes: null },
  { source: 'elevation', cached: 1, total: 4, missing_bytes: 3e6 },
] };
const invoke = async (cmd, args) => { calls.push([cmd, args]); return cmd === 'gui_data_plan' ? plan : undefined; };
let prefetched = 0;
initDataPanel({ invoke, area: () => '1 2 3 4', plan: () => ({}), prefetch: () => { prefetched++; } });

await document.getElementById('meld-plan-show').listeners.click();
const text = document.getElementById('meld-plan-out').children.map((l) => l.children.map((c) => c.textContent).join(' | '));
assert.ok(!text.some((l) => l.includes('0 of 0')), text.join('\n'));
assert.ok(text.some((l) => l.startsWith('Map data | ')), text.join('\n'));
assert.ok(text.some((l) => l.startsWith('Altitudine: 1 of 4 cached')), text.join('\n'));
assert.equal(document.getElementById('meld-plan-path').textContent, 'Files are kept in D:\arnis\cache');
assert.equal(document.getElementById('meld-plan-where').hidden, false);
// A language switch redraws the path line without a new Check.
window.localization.meld_cache_path = 'Fisiere in {path}';
onWindow['arnis-localized']();
assert.equal(document.getElementById('meld-plan-path').textContent, `Fisiere in ${plan.cache_root}`);
window.localization.meld_cache_path = undefined;

document.getElementById('meld-plan-open').listeners.click();
assert.deepEqual(calls.at(-1), ['gui_show_in_folder', { path: 'D:\arnis\cache' }]);
await document.getElementById('meld-plan-download').listeners.click();
assert.equal(prefetched, 1);
// Nothing missing prints nothing; a little prints 1 MB; terabytes get a TB step.
assert.deepEqual([mb(0), mb(1), mb(3e6), mb(4.5e12)], ['0 MB', '1 MB', '3 MB', '4.5 TB']);
// Start refused (prefetch returns false): the panel goes back to the plan, not "Downloading".
let started = false;
initDataPanel({ invoke, area: () => '1 2 3 4', plan: () => ({}), prefetch: async () => started });
await document.getElementById('meld-plan-download').listeners.click();
assert.ok(!document.getElementById('meld-plan-out').children[0].children[0].textContent.startsWith('Downloading'));

// Download & Bake: the button waits for its bake (a second click would be refused and hide Stop),
// main.js hears it start and end, and a failure has its own words.
const told = [];
let fail;
initDataPanel({ invoke: (cmd) => (cmd === 'gui_bake_archive' ? new Promise((_, reject) => { fail = reject; }) : invoke(cmd)), area: () => '1 2 3 4', plan: () => ({}), prefetch: () => {}, baking: (on) => told.push(on) });
const bake = document.getElementById('meld-prepare-bake');
const stop = document.getElementById('meld-prepare-stop');
const baked = bake.listeners.click();
assert.deepEqual([bake.disabled, stop.hidden, told], [true, false, [true]]);
fail('arnis-tiles was not found.');
await baked;
assert.deepEqual([bake.disabled, stop.hidden, told], [false, true, [true, false]]);
assert.equal(document.getElementById('meld-prepare-list').children[0].children[0].textContent, 'Could not bake: arnis-tiles was not found.');

// Only Earth has these sources. A reply still on its way when the body changes
// must not resurrect the old plan or start an Earth download for another body.
const el = (id) => document.getElementById(id);
let earth = true;
let bbox = '1 2 3 4';
let progress;
const pending = [];
const check = el('meld-plan-show');
const download = el('meld-plan-download');
const countries = el('meld-prepare-check');
const results = el('meld-plan-out');
window.__TAURI__ = { event: { listen: (type, f) => { progress = f; } } };
initDataPanel({
  invoke: (cmd, args) => cmd === 'gui_default_archive_folder' ? Promise.resolve('') :
    new Promise((resolve) => pending.push({ cmd, args, resolve })),
  area: () => bbox, plan: () => ({}), earth: () => earth, prefetch: async () => { prefetched++; return true; },
});
const settle = () => new Promise((r) => setTimeout(r, 350));
refreshDataPlan(true);
await settle();
assert.equal(pending.length, 0, 'a measured turn never opens an unseen plan');
const first = check.listeners.click();
const prepared = countries.listeners.click();
earth = false;
refreshDataPlan();
for (const button of [check, download, countries, bake]) {
  assert.ok(button.disabled);
  button.listeners.click();
}
assert.equal(pending.length, 2);
assert.equal(prefetched, 1);
pending.shift().resolve(plan);
pending.shift().resolve({ extracts: [], folder: 'cache' });
await Promise.all([first, prepared]);
assert.ok(results.hidden && el('meld-plan-where').hidden && el('meld-prepare-list').hidden);

earth = true;
refreshDataPlan();
for (const button of [check, download, countries, bake]) assert.ok(!button.disabled);
const original = check.listeners.click();
bbox = '2 3 4 5';
refreshDataPlan();
await settle();
assert.deepEqual(pending.map(({ args }) => args.bboxText), ['1 2 3 4', '2 3 4 5']);
pending.pop().resolve({ ...plan, cache_root: 'new' });
await Promise.resolve();
pending.pop().resolve(plan);
await original;
assert.ok(el('meld-plan-path').textContent.endsWith('new'), 'the later plan wins');
refreshDataPlan(true);
await settle();
assert.equal(pending.length, 1, 'a newly measured turn refreshes the same request');
pending.shift().resolve(plan);
await Promise.resolve();

// A re-click must not stop listening to the first download. Its completion
// cannot promise offline readiness for another selection.
await download.listeners.click();
await download.listeners.click();
assert.equal(prefetched, 2);
assert.ok(download.disabled);
bbox = '3 4 5 6';
refreshDataPlan(true);
await settle();
assert.equal(pending.length, 0, 'a running download owns its progress line');
progress({ payload: { message: 'Done! Inputs for this area are cached.' } });
assert.equal(pending.length, 1);
assert.equal(pending[0].args.bboxText, bbox);
pending.shift().resolve(plan);
await Promise.resolve();
assert.ok(!download.disabled);
const ready = () => results.children[0].children[0].textContent === 'Ready to build offline.';
assert.ok(!ready());
await download.listeners.click();
progress({ payload: { message: 'Done! Inputs for this area are cached.' } });
pending.shift().resolve(plan);
await Promise.resolve();
assert.ok(ready());

// The same disk-plan rectangle can represent different actual downloads.
// The extra local identity must not leak into the disk-only command.
await import('../../src/gui/js/piece-style.js');
document.querySelector = () => null;
el('advanced-meld-features-toggle').checked = true;
el('meld-workers-select').value = 'auto';
let root = '/saves';
initRunControls({ key: () => cellsKey(bbox, 'Paris', root, 1), post() {} });
const finish = async () => {
  progress({ payload: { message: 'Done! Inputs for this area are cached.' } });
  const { args, resolve } = pending.shift();
  assert.deepEqual(args, { bboxText: bbox });
  resolve(plan);
  await Promise.resolve();
};
useJobMask('left.geojson', bbox);
await download.listeners.click();
useJobMask('right.geojson', bbox);
await finish();
assert.ok(!ready(), 'another outline in the same rectangle');
await cellAction('skip', [2]);
await download.listeners.click();
await cellAction('include', [2]);
await finish();
assert.ok(!ready(), 'including a cell the download left out');
assert.ok(meldFlags({ oneWorld: true, java: true, plan: true }).includes('--skip-cells='), 'checks preserve pending choices');
await download.listeners.click();
root = '/other';
await finish();
assert.ok(!ready(), 'a different world with the same name');
await download.listeners.click();
await finish();
assert.ok(ready(), 'the selection stayed put');
el('use-3d-toggle').checked = true;
refreshDataPlan();
assert.ok(results.hidden, 'enabling models invalidates a previous download');
await download.listeners.click();
progress({ payload: { message: 'Done! Inputs for this area are cached.' } });
el('meld-margin-input').value = '2';
pending.shift().resolve(plan);
await Promise.resolve();
assert.ok(!ready(), 'the cut changed while checking the cache');
console.log('data-panel ok');
process.exit(0); // initRunControls owns a repeating timer.
