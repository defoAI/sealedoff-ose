#!/usr/bin/env node
// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Checks every text the engine shows, in every language.
//
// All words are in words/en.js, and translated in words/lang. This check makes sure that no text is written anywhere
// else in the code, and that every language has every line with its places for names and numbers. An app around the
// engine gets these lines too, so one that the engine itself does not use is no mistake.
//
//   node scripts/words-check.mjs                 checks everything; exit 1 and a list if something is wrong
//   node scripts/words-check.mjs de              checks only this language's table
//   node scripts/words-check.mjs --missing de    prints the English of the lines it lacks, as JSON
//   node scripts/words-check.mjs --order         writes every table again in the order of the English
//
// How it works: each file in scripts/words/ makes one part of the check, and has a list of what it lets through, with
// the reason:
// - native.mjs: the code in Rust, Objective-C and Swift.
// - tables.mjs: the tables in words/lang.
// - lines.mjs and strings-of.mjs: what the others share.
//
// Where it fits:
// - Run by scripts/ci.sh in its lane `rest`, after the tests of these parts (scripts/words/words.test.mjs).
// - Who has read each language is checked by scripts/release-languages.mjs.
import { readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { EN, PLACES, ROOT } from './words/lines.mjs';
import { nativeWords } from './words/native.mjs';
import { englishClaims, inOrder, missing, tableWrong } from './words/tables.mjs';

// The languages to work on: those named on the command line, or all that have a table.
const args = process.argv.slice(2);
const only = args.filter((a) => !a.startsWith('--'));
const all = readdirSync(join(ROOT, 'words/lang')).filter((f) => f.endsWith('.json')).map((f) => f.slice(0, -5));
const unknown = only.filter((t) => !all.includes(t));
if (unknown.length) {
  console.error(`words-check: no table for ${unknown.join(', ')} in words/lang`);
  process.exit(2);
}
const tags = only.length ? only : all;

if (args.includes('--missing')) {
  for (const tag of tags) console.log(JSON.stringify(missing(tag), null, 1));
  process.exit(0);
}

if (args.includes('--order')) {
  for (const p of PLACES) for (const tag of tags) writeFileSync(join(ROOT, p.lang, tag + '.json'), JSON.stringify(inOrder(tag, p), null, 1) + '\n');
  process.exit(0);
}

// The code is only checked when no language was named.
const wrong = [
  ...(only.length ? [] : nativeWords()),
  ...englishClaims(),
  ...tags.flatMap(tableWrong),
];
if (wrong.length) {
  console.log(wrong.slice(0, 400).join('\n'));
  console.log(`\nwords-check: ${wrong.length} to put right`);
  process.exit(1);
}
console.log(`words-check: ${tags.length} languages, ${Object.keys(EN).length} lines each`);
