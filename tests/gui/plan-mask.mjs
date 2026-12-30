// Run: node tests/gui/plan-mask.mjs
// An outline from the map: written by the backend, passed as --plan-mask to a job in pieces only,
// dropped with null; the plan's pieces outside it are drawn grey and unnumbered.
import assert from 'node:assert';
import fs from 'node:fs';
import vm from 'node:vm';

const nodes = new Map();
const node = () => ({ value: '', checked: false, hidden: false, textContent: '', dataset: {}, style: {}, listeners: {}, classList: { toggle() {}, remove() {}, contains: () => false }, setAttribute() {}, addEventListener(type, f) { this.listeners[type] = f; }, append() {}, replaceChildren() {} });
globalThis.document = { body: node(), querySelector: () => null, addEventListener() {}, createElement: node, getElementById: (id) => (nodes.has(id) ? nodes.get(id) : (nodes.set(id, node()), nodes.get(id))) };
let message;
globalThis.window = { addEventListener(type, cb) { if (type === 'message') message = cb; } };
const { initMeldFeatures, initRunControls, initJobPlan, meldFlags, setPlanMask, hasPlanMask, planMaskReady, useJobMask, schedulePlan, planPieces, planPending } = await import('../../src/gui/js/meld-features.js');

const sent = [];
const map = {};
const calls = [];
const plan = { units: [{ index: 0, size: 4, regions: 16, chunks: 1024, existing_chunks: 0, bbox: '1,2,3,4' }], estimate: { workers: 1, disk_mb: [1, 2], ram_mb: [1, 2], time_min: [1, 2] }, excluded: ['5,6,7,8'] };
const invoke = async (cmd, a) => { calls.push([cmd, a]); return cmd === 'gui_write_plan_mask' ? 'C:\Temp\arnis-plan-mask-1.geojson' : plan; };
initRunControls({ key: () => 'k', map: () => map, invoke, post: (m) => sent.push(m), start: async () => {}, localize: () => {} });
const { selectBounds } = await import('../../src/gui/js/meld-features.js');
const applied = selectBounds([1, 2, 3, 4]);
const data = { type: 'bboxApplied', request: sent.at(-1).request };
assert.ok(!applied());
message({ source: {}, data });
assert.ok(!applied(), 'only the map can confirm a selection');
message({ source: map, data });
assert.ok(applied());
initJobPlan({ changed() {}, request: () => ({ savePath: 's', worldName: 'w', bboxText: '1 2 3 4', worldScale: 1 }) });
document.getElementById('advanced-meld-features-toggle').checked = true;

const square = { type: 'Polygon', coordinates: [[[2, 1], [4, 1], [4, 3], [2, 1]]] };
await setPlanMask(square);
assert.ok(hasPlanMask());
assert.deepStrictEqual(JSON.parse(calls[0][1].geojson), square, 'the backend gets the outline as sent');
// Only a job in pieces (One World with workers) takes it.
assert.ok(!meldFlags({ oneWorld: true, java: true }).some((f) => f.startsWith('--plan-mask')));
document.getElementById('meld-workers-select').value = 'auto';
assert.ok(meldFlags({ oneWorld: true, java: true }).includes('--plan-mask=C:\Temp\arnis-plan-mask-1.geojson'));
assert.ok(!meldFlags({ oneWorld: false, java: true }).some((f) => f.startsWith('--plan-mask')));

// The plan: one numbered piece, one grey piece outside the outline.
await new Promise((r) => setTimeout(r, 400));
const pieces = sent.filter((m) => m.type === 'pieceOutlines').at(-1).pieces;
assert.deepStrictEqual(pieces.map((p) => [p.state, p.n]), [['planned', 1], ['excluded', '']]);
assert.deepStrictEqual(pieces[1].bounds, [5, 6, 7, 8]);

// Returning to the original setting before the debounce timer fires used to clear
// the map and leave the hold button disabled, even with no plan pending.
const waitForPlan = () => new Promise((r) => setTimeout(r, 350));
const margin = document.getElementById('meld-margin-input');
const changeMargin = (value) => { margin.value = value; schedulePlan(); };
changeMargin('1');
changeMargin('');
assert.equal(planPieces(), null);
assert.ok(planPending());
await waitForPlan();
assert.equal(planPieces()?.n, 1);
assert.ok(!planPending());
assert.equal(sent.at(-1).pieces.length, 2);

// A reply to the first request while the setting changes back is stale too.
let release;
initRunControls({ key: () => 'k', map: () => ({}), post: (m) => sent.push(m), start() {}, localize() {},
  invoke: () => new Promise((resolve) => { release = resolve; }) });
schedulePlan(true);
await waitForPlan();
changeMargin('2');
changeMargin('');
release({ ...plan, job: 'stale' });
await Promise.resolve();
assert.equal(planPieces(), null);
await waitForPlan();
release({ ...plan, job: 'current' });
await Promise.resolve();
assert.equal(planPieces()?.job, 'current');
assert.ok(!planPending());

// A masked selection can have the same bounds as the previous one. Its new outline
// must be on disk before a plan can be confirmed. A failed write is not a rectangle.
let rejectMask, requests = 0;
initRunControls({ key: () => 'k', map: () => ({}), post: (m) => sent.push(m), start() {}, localize() {},
  invoke: (cmd) => {
    if (cmd === 'gui_write_plan_mask') return new Promise((_, reject) => { rejectMask = reject; });
    requests++;
    return plan;
  } });
// Include the main window's handler. A clear sent back to the map would echo
// a null outline, silently replacing the failed selection with its rectangle.
const main = fs.readFileSync(new URL('../../src/gui/js/main.js', import.meta.url), 'utf8');
const host = vm.createContext({
  document, setPlanMask, isOneWorldEnabled: () => true, refreshBboxSelectionInfo() {},
  postToMap: (m) => { if (m.type === 'planMask') host.noteOutline(m.geojson); },
});
vm.runInContext(main.slice(main.indexOf('let outline = null;'), main.indexOf('function parallelCellsEnabled(')), host);
const failed = host.noteOutline(square);
assert.ok(!planMaskReady(), 'a direct start must wait for the outline');
assert.equal(planPieces(), null);
assert.ok(planPending());
await waitForPlan();
assert.equal(requests, 0);
rejectMask('too large');
await failed;
assert.equal(document.getElementById('bbox-selection-info').textContent, 'too large');
assert.ok(!planMaskReady());
await waitForPlan();
assert.equal(requests, 0, 'no unmasked fallback');
assert.equal(planPieces(), null);
assert.ok(!planPending(), 'the failure has been reported');
await host.noteOutline(null);
assert.ok(planMaskReady());
await waitForPlan();
assert.equal(requests, 1, 'a new unmasked choice plans again');
assert.ok(!hasPlanMask());
assert.ok(!meldFlags({ oneWorld: true, java: true }).some((f) => f.startsWith('--plan-mask')));
// The backend replaces the previous file. Keep just the newest queued
// outline and never let a slow first write remove the current one.
const writes = [];
initRunControls({ key: () => 'k', map: () => ({}), post() {}, start() {}, localize() {},
  invoke: (cmd, input) => new Promise((resolve) => writes.push({ input, resolve })) });
const one = setPlanMask({ n: 1 });
const two = setPlanMask({ n: 2 });
const three = setPlanMask({ n: 3 });
assert.equal(writes.length, 1);
writes[0].resolve('first');
await Promise.all([one, two]);
assert.equal(writes.length, 2);
assert.equal(JSON.parse(writes[1].input.geojson).n, 3);
assert.ok(!planMaskReady());
writes[1].resolve('last');
await three;
assert.ok(planMaskReady());
assert.ok(meldFlags({ oneWorld: true, java: true }).includes('--plan-mask=last'));

// A write that fails returns the reason and leaves no mask.
initRunControls({ key: () => 'k', map: () => ({}), invoke: async () => { throw new Error('too big'); }, post() {}, start: async () => {}, localize: () => {} });
assert.match(await setPlanMask(square), /too big/);
assert.ok(!planMaskReady(), 'do not prewarm or start the full rectangle on failure');
assert.ok(!hasPlanMask());

// A job's kept outline (Resume, Rebuild) is not on the map, which clears its own: Advanced off clears it here.
const advanced = document.getElementById('advanced-meld-features-toggle');
initMeldFeatures();
useJobMask('/w/arnis/jobs/j_m01.geojson', '1 2 3 4');
assert.ok(hasPlanMask());
advanced.checked = false;
advanced.listeners.change();
assert.ok(!hasPlanMask(), 'no outline is left to warn about');
console.log('plan-mask: ok');
process.exit(0);
