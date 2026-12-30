// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Holds what every part of the check of the words needs: the English lines, the translations, and small helpers.
//
// Where it fits: used by the files beside it and by scripts/words-check.mjs. The lines are from words/en.js.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

// The repository's folder, and a function that reads a file of it.
export const ROOT = join(import.meta.dirname, '../..');
export const read = (path) => readFileSync(join(ROOT, path), 'utf8');

// Each place that has words: the file with the English lines, those lines by key, and the folder of the translations.
export const PLACES = [['words/en.js', 'words/lang']]
  .map(([file, lang]) => ({ file, lang, en: createRequire(import.meta.url)(join(ROOT, file)).tables.en }));
// All English lines by key.
export const EN = Object.assign({}, ...PLACES.map((p) => p.en));
// Returns the translations of a language that one place has, or of all places together.
export const tableOf = (tag, places = PLACES) => Object.assign({}, ...places.map((p) => JSON.parse(read(`${p.lang}/${tag}.json`))));

// The counted lines: `x` for each `x.many` that also has an `x.one`. Every other key is a line by itself.
export const counted = new Set(Object.keys(EN)
  .filter((k) => k.endsWith('.many') && EN[k.replace(/many$/, 'one')] != null)
  .map((k) => k.slice(0, -5)));
// Returns whether `k` is a plain line or a counted one.
export const isLine = (k) => EN[k] != null || counted.has(k);
// Returns the number of the line at the place `index` in `text`.
export const lineAt = (text, index) => text.slice(0, index).split('\n').length;
