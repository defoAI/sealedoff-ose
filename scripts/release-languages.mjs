#!/usr/bin/env node
// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Checks what a release needs in each language: a reviewer, a reading of the safety wording, and release notes.
//
// SealedOff speaks a language only when a reviewer has read the whole table and its safety wording has been read twice;
// until then it is not offered. The safety wording is every
// line by which a user decides something, or is told what is safe and what is lost. If one of those lines changes, in
// English or in the language, the readings no longer count for a release.
//
//   node scripts/release-languages.mjs                              checks that all files have the right form
//   node scripts/release-languages.mjs --release                    checks that all is ready for the app's version
//   node scripts/release-languages.mjs --safety <tag>               prints the safety wording beside its English
//   node scripts/release-languages.mjs --reviewed <tag> "<name>"    notes that this person has read the whole table
//   node scripts/release-languages.mjs --safety-read <tag> "<name>"
//                                                                   notes that this person has read the safety wording
//   node scripts/release-languages.mjs --notes <folder>             copies the release notes of this version, or of
//                                                                   the next, into the folder
//
// Who has read what is kept in release/languages.json. That file is public, so ask a person before you write their name
// into it; any name they choose will do.
//
// Where it fits:
// - Run by scripts/ci.sh without an option, by scripts/sign-engine.sh and .github/workflows/release.yml with --release,
//   and by scripts/engine-app.sh with --notes.
// - scripts/bundle-words.mjs and crates/words read the same file to decide which languages the app speaks.
// - docs/release.md describes the reviews, under "The languages".
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { SOURCE, tables, tags as spoken } from './bundle-words.mjs';
import { EN, tableOf } from './words/lines.mjs';

const ROOT = join(import.meta.dirname, '..');
// The record of who has read what, and the folder with the release notes.
const KEPT = join(ROOT, 'release/languages.json');
const NOTES = join(ROOT, 'release/notes');
// The languages that need a reviewer. American English needs none: it is British English with some words spelled
// differently.
const tags = tables.filter((t) => t !== SOURCE && t !== 'en-US');
const kept = JSON.parse(readFileSync(KEPT, 'utf8'));
const version = /^\[workspace\.package\][^[]*?^version = "([^"]+)"/ms.exec(readFileSync(join(ROOT, 'Cargo.toml'), 'utf8'))[1];

// The keys of the safety wording, by how they begin.
const SAFETY = /^(onb|paste|toMac|send|key|ways|back|terms|promise|error|net|own|pass|locked|forget|delete|touch|protect|device|mic)\./;
// Returns the safety wording of a language, sorted by key, as [key, English, translation]. A line that one of the two
// lacks is null there.
function safety(tag) {
  const own = tableOf(tag);
  return [...new Set([...Object.keys(EN), ...Object.keys(own)])].filter((k) => SAFETY.test(k)).sort().map((k) => [k, EN[k] ?? null, own[k] ?? null]);
}
// Returns a hash of the safety wording, English and translation, which is noted with each reading.
const digest = (tag) => createHash('sha256').update(JSON.stringify(safety(tag))).digest('hex');

// Returns the headings and list points of a release note as a line of their marks. A note has to have the same ones in
// every language.
const shape = (text) => text.split('\n').map((l) => (/^(#+|-) /.exec(l) || [])[1]).filter(Boolean).join(' ');
// Returns what is wrong with the release notes in `folder`. Only if `strict` is true does a language the app speaks
// need a note.
function notesWrong(folder, strict) {
  const at = join(NOTES, folder);
  const has = (t) => existsSync(join(at, t + '.md'));
  const read = (t) => readFileSync(join(at, t + '.md'), 'utf8');
  if (!has(SOURCE)) return [`release/notes/${folder}/${SOURCE}.md is not there`];
  return [SOURCE, ...tags].flatMap((t) => {
    const name = `release/notes/${folder}/${t}.md`;
    if (!has(t)) return strict && spoken.includes(t) ? [name + ' is not there'] : [];
    return shape(read(t)) === shape(read(SOURCE)) ? [] : [name + ' has other headings or points than the English'];
  });
}

const [what, tag, name] = process.argv.slice(2);
const wrong = [];
// The options that print or write something. In all of them `tag` is the first word after the option.
if (what === '--safety') {
  for (const [k, en, own] of safety(tag)) console.log(`${k}\n  ${en ?? '(a form English does not have)'}\n  ${own ?? '(not translated)'}`);
} else if (what === '--reviewed' || what === '--safety-read') {
  if (!tags.includes(tag) || !name) {
    console.error(`usage: release-languages.mjs ${what} <${tags.join('|')}> "<name>"`);
    process.exit(2);
  }
  const by = { by: name, on: new Date().toISOString().slice(0, 10) };
  const now = kept[tag] || { reviewed: null, safety: [] };
  if (what === '--reviewed') now.reviewed = by;
  // A reading of an older wording is dropped when a new one is noted.
  else now.safety = [...now.safety.filter((r) => r.of === digest(tag)), { ...by, of: digest(tag) }];
  writeFileSync(KEPT, JSON.stringify({ ...kept, [tag]: now }, null, 2) + '\n');
} else if (what === '--notes') {
  // A build between two releases has the notes that are being written for the next one.
  const from = [version, 'next'].map((v) => join(NOTES, v)).find(existsSync) || NOTES;
  if (existsSync(from)) {
    mkdirSync(tag, { recursive: true });
    for (const f of readdirSync(from).filter((x) => spoken.includes(x.replace(/\.md$/, '')))) copyFileSync(join(from, f), join(tag, f));
  }
} else {
  // The check: every language has an entry in the record, and no other has, and all notes have the right form.
  for (const t of Object.keys(kept)) if (!tags.includes(t)) wrong.push(`release/languages.json: ${t} is no language of the app`);
  for (const t of tags) if (!kept[t]) wrong.push(`release/languages.json: ${t} is not in it`);
  const folders = existsSync(NOTES) ? readdirSync(NOTES) : [];
  for (const f of folders) wrong.push(...notesWrong(f, false));
  // For a release, also every note that is needed, and two readers for the safety wording as it is now.
  if (what === '--release') {
    wrong.push(...notesWrong(version, true));
    const held = tags.filter((x) => !spoken.includes(x));
    if (held.length) console.log(`release-languages: not offered yet: ${held.join(', ')}`);
    for (const t of tags.filter((x) => spoken.includes(x))) {
      const readers = new Set(kept[t].safety.filter((r) => r.of === digest(t)).map((r) => r.by)).size;
      if (readers < 2) wrong.push(`${t}: its safety wording, as it is now, has been read by ${readers} of 2 people`);
    }
  }
}
if (wrong.length) {
  console.error([...new Set(wrong)].join('\n') + '\n\nrelease-languages: see docs/release.md, "The languages"');
  process.exit(1);
}
