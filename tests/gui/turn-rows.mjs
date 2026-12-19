// Run: node tests/gui/turn-rows.mjs
// The typed angle and Align to Streets grey out with a reason wherever the CLI refuses the pair,
// come back once that setting is undone, and a greyed one turns nothing. The map shows the turned
// area as a dashed outline only, with no text.
import assert from 'node:assert';
import fs from 'node:fs';

globalThis.document = { querySelector: () => null, addEventListener() {}, getElementById: () => null };
globalThis.window = { addEventListener() {} };
const { turnBlocks, turnChoice } = await import('../../src/gui/js/meld-features.js');

const plain = { oneWorld: false, earth: true, perPositionClimate: false };
assert.deepStrictEqual(turnBlocks(plain), { rotation: null, align: null }, 'nothing greyed by default');
assert.deepStrictEqual(turnBlocks({ ...plain, oneWorld: true }), { rotation: 'reason_not_one_world', align: 'reason_not_one_world' });
assert.deepStrictEqual(turnBlocks({ ...plain, perPositionClimate: true }), { rotation: 'reason_climate_origin', align: 'reason_climate_origin' });
// Off Earth there are no streets to measure, but a typed angle still turns the terrain.
assert.deepStrictEqual(turnBlocks({ ...plain, earth: false }), { rotation: null, align: 'reason_earth' });
// One World is named first: it is the step before the others.
assert.strictEqual(turnBlocks({ oneWorld: true, earth: false, perPositionClimate: true }).align, 'reason_not_one_world');

const open = turnBlocks(plain);
assert.deepStrictEqual(turnChoice({ blocks: open, alignChecked: true, typed: '20' }), { align: true, angle: 0 }, 'Align measures the angle itself');
assert.deepStrictEqual(turnChoice({ blocks: open, alignChecked: false, typed: '20' }), { align: false, angle: 20 });
assert.deepStrictEqual(turnChoice({ blocks: open, alignChecked: false, typed: '120' }), { align: false, angle: 90 }, 'clamped as the CLI clamps');
assert.deepStrictEqual(turnChoice({ blocks: open, alignChecked: false, typed: 'x' }), { align: false, angle: 0 });
// A greyed Align keeps its tick for later but sends nothing; the typed angle is used instead.
const moon = turnBlocks({ ...plain, earth: false });
assert.deepStrictEqual(turnChoice({ blocks: moon, alignChecked: true, typed: '15' }), { align: false, angle: 15 });
const climate = turnBlocks({ ...plain, perPositionClimate: true });
assert.deepStrictEqual(turnChoice({ blocks: climate, alignChecked: true, typed: '15' }), { align: false, angle: 0 });
assert.deepStrictEqual(turnChoice({ blocks: turnBlocks({ ...plain, oneWorld: true }), alignChecked: false, typed: '15' }), { align: false, angle: 0 });
// Undone, the setting gives both back.
assert.deepStrictEqual(turnChoice({ blocks: turnBlocks(plain), alignChecked: true, typed: '15' }), { align: true, angle: 0 });

const gui = new URL('../../src/gui/', import.meta.url);
const main = fs.readFileSync(new URL('js/main.js', gui), 'utf8');
const bbox = fs.readFileSync(new URL('js/bbox.js', gui), 'utf8');
const body = (name) => main.slice(main.indexOf(`function ${name}(`), main.indexOf('\n}\n', main.indexOf(`function ${name}(`)));
// Every place that changes a deciding setting greys the rows again.
for (const fn of ['refreshAdvancedRows', 'setCelestialBody', 'applyOneWorldPins', 'releaseOneWorldPins']) {
  assert.ok(body(fn).includes('refreshTurnRows()'), `${fn} refreshes the turn rows`);
}
assert.ok(body('refreshTurnRows').includes("setSettingsRowAvailable('align-streets-toggle', !blocks.align, blocks.align)"));
assert.ok(body('refreshTurnRows').includes("setSettingsRowAvailable('rotation-angle-input', !blocks.rotation, blocks.rotation)"));
assert.ok(body('currentTurnBlocks').includes("meldOn() && climate === 'per-position'"), 'the climate counts only with Advanced features on, as it is sent');
// Align back in force (say on the way back from the Moon) clears an angle typed meanwhile, as ticking it does.
const rows = body('refreshTurnRows');
assert.ok(rows.indexOf('window.updateRotation(0)') > rows.indexOf('if (input && currentTurn().align)'), 'a stale typed angle is cleared');
assert.ok(body('refreshAlignStreets').includes('refreshTurnRows()'));
// The data plan counts what the run reads: the turned area, not the selection.
assert.ok(main.includes('rotationAngle: isOneWorldEnabled() || selectedShapes ? 0 : currentTurn().angle'));
assert.ok(main.includes('alignToStreets: !isOneWorldEnabled() && !selectedShapes && currentTurn().align'));
// The plan sends the run's mode, so Align's measured turn is found, and is made again when it arrives.
assert.ok(main.includes('generationMode: document.getElementById("generation-mode-select").value,'));
assert.ok(!/terrainEnabled|skipOsmObjects/.test(main), 'no mode rebuilt from switches');
assert.ok(body('runTurnPreview').includes('request.args.alignToStreets) refreshDataPlan();'));
const meld = fs.readFileSync(new URL('js/meld-features.js', gui), 'utf8');
assert.ok(meld.includes("planAgain = () => { if (shown && !prefetching) check(); };"), 'only a plan already on show');
// The run and the map's outline read the same choice.
assert.ok(main.includes('var turn = currentTurn();'), 'the run sends what the rows show');
assert.ok(body('turnRequestNow').includes('currentTurn()'), 'the outline follows the same choice');
assert.ok(main.includes("reason_climate_origin: ['Set Climate to Origin.', 'meld-climate-mode-group']"));

// The outline with its angle, and no other text.
const show = bbox.slice(bbox.indexOf('function showTurnPreview('), bbox.indexOf('\n}\n', bbox.indexOf('function showTurnPreview(')));
assert.ok(show.includes('L.polygon(msg.corners'), 'the turned area is drawn');
assert.ok(show.includes("className: 'turn-angle-label'") && show.includes('Math.abs(msg.angle).toFixed(1)'), 'with the angle at a corner');
assert.ok(!/msg\.text/.test(show), 'and no sentence on the map');
assert.ok(!/turn_preview_|turn-label/.test(main + bbox), 'nothing is left of the old label');
console.log('turn-rows: ok');
