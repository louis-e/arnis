// Run: node tests/gui/row-reasons.mjs
// Every reason a greyed setting gives has its text to show, in every language, and any setting it points to exists.
import assert from 'node:assert';
import fs from 'node:fs';

const gui = new URL('../../src/gui/', import.meta.url);
const js = fs.readdirSync(new URL('js/', gui)).filter((f) => f.endsWith('.js'))
  .map((f) => fs.readFileSync(new URL(`js/${f}`, gui), 'utf8')).join('\n');
const main = fs.readFileSync(new URL('js/main.js', gui), 'utf8');
const html = fs.readFileSync(new URL('index.html', gui), 'utf8');

const table = main.slice(main.indexOf('const ROW_REASONS = {'), main.indexOf('};', main.indexOf('const ROW_REASONS = {')));
const known = new Map([...table.matchAll(/^\s+(reason_\w+): \['[^']*'(?:, '([\w-]+)')?\]/gm)].map((m) => [m[1], m[2]]));
assert.ok(known.size > 20, 'the table was read');

const used = new Set([...js.matchAll(/'(reason_\w+)'/g)].map((m) => m[1]));
for (const key of used) assert.ok(known.has(key), `${key} is given as a reason but has no text in ROW_REASONS`);

for (const [key, target] of known) {
  if (target) assert.ok(html.includes(`id="${target}"`), `${key} points to #${target}, which is not on the page`);
}

const locales = new URL('locales/', gui);
for (const f of fs.readdirSync(locales).filter((f) => f.endsWith('.json'))) {
  const strings = JSON.parse(fs.readFileSync(new URL(f, locales), 'utf8'));
  for (const key of used) assert.ok(strings[key], `${f} has no ${key}`);
}
console.log(`row-reasons: ${used.size} reasons, all with text`);
