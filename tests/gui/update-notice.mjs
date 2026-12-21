// Run: node tests/gui/update-notice.mjs
// The footer's short notice of a newer release (main.js renderUpdateNotice): every language names the
// version once, and is short enough for Explorer's pill between the search bar and the credits.
import assert from 'node:assert';
import fs from 'node:fs';

const dir = new URL('../../src/gui/locales/', import.meta.url);
for (const file of fs.readdirSync(dir)) {
  const text = JSON.parse(fs.readFileSync(new URL(file, dir), 'utf8')).update_available_short;
  assert.equal(text?.split('{version}').length, 2, `${file}: {version} once`);
  assert.ok(text.replace('{version}', '3.10.0').length <= 36, `${file}: too long for the pill`);
}
console.log('update-notice ok');
