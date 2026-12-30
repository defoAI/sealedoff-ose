// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Writes the plural forms that the tests of crates/words expect: crates/words/tests/plurals.json.
//
// Languages have different forms for different numbers. crates/words has its own rules for them, which are compared
// here with another implementation, `Intl.PluralRules` in JavaScript.
//
//   node scripts/plurals-expected.mjs            writes the file
//   node scripts/plurals-expected.mjs --check    exit 1 if the file has something else in it
//
// Where it fits:
// - Run with --check by scripts/ci.sh in its lane `rest`.
// - The tests in crates/words read the file.
import { readFileSync, writeFileSync } from 'node:fs';

const file = new URL('../crates/words/tests/plurals.json', import.meta.url);
const held = JSON.parse(readFileSync(file, 'utf8'));
// What this project calls each form. The standard's "other" is `many` here, and its "many" is `lots`.
const names = { zero: 'zero', one: 'one', two: 'two', few: 'few', many: 'lots', other: 'many' };
const made = {};
// The languages and numbers are taken from the file itself. To add one, write it into the file with any answer, and run
// this script.
for (const [tag, numbers] of Object.entries(held)) {
  const rules = new Intl.PluralRules(tag);
  made[tag] = Object.fromEntries(Object.keys(numbers).map((n) => [n, names[rules.select(Number(n))]]));
}
const text = JSON.stringify(made, null, 1) + '\n';
if (process.argv.includes('--check')) {
  if (JSON.stringify(made) !== JSON.stringify(held)) {
    console.error('crates/words/tests/plurals.json is not what Intl says');
    process.exit(1);
  }
} else {
  writeFileSync(file, text);
}
