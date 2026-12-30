#!/usr/bin/env node
// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Writes the languages of the app, and the texts that macOS itself shows, into the bundles of the app.
//
// macOS reads from a bundle which languages an app speaks. It offers them in System Settings and shows its own panels
// in the one that is used. When it asks for the microphone, it shows a text from the bundle in the user's language.
// Both come from the tables in words/ here, so that they cannot differ.
//
//   node scripts/bundle-words.mjs --plist
//       prints the lines of Info.plist that name the languages
//   node scripts/bundle-words.mjs <Resources folder> <Info.plist key>=<key in words/en.js> ...
//       writes <language>.lproj/InfoPlist.strings with these texts for each language; run it before signing
//   node scripts/bundle-words.mjs --check <Contents folder> [<Info.plist key>=<key in words/en.js> ...]
//       exit 1 if the bundle lacks a language, or one of these texts
//
// Where it fits:
// - Used by scripts/listen-app.sh, scripts/window-app.sh and scripts/engine-app.sh for the bundles.
// - scripts/release-languages.mjs and scripts/words/native.mjs use its lists of languages.
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
// The English lines, the folder of the translations, and the tag of the English that all others are translated from.
const EN = createRequire(import.meta.url)(join(ROOT, 'words/en.js')).tables.en;
const LANG = join(ROOT, 'words/lang');
export const SOURCE = 'en-GB';
// `tables` are all languages that have a table. `tags` are those the app speaks: English, and each language that a
// reviewer has read and whose safety wording has been read twice (release/languages.json). `offered` in
// crates/words/src/lib.rs has the same rule.
export const tables = [SOURCE, ...readdirSync(LANG).filter((f) => f.endsWith('.json')).map((f) => f.slice(0, -5)).sort()];
const read = JSON.parse(readFileSync(join(ROOT, 'release/languages.json'), 'utf8'));
export const tags = tables.filter((t) => [SOURCE, 'en-US'].includes(t) || (read[t] && read[t].reviewed && read[t].safety.length >= 2));

// Returns the translations of a language. British English is the source and has none.
const own = (tag) => (tag === SOURCE ? {} : JSON.parse(readFileSync(join(LANG, tag + '.json'), 'utf8')));
// Returns a text in the form that a .strings file needs, in quotes.
const quoted = (s) => '"' + s.replace(/[\\"]/g, '\\$&').replace(/\n/g, '\\n') + '"';

// Returns the content of InfoPlist.strings in a language.
//
// `pairs` are [key in Info.plist, key in words/en.js]. A line that is not translated stays in English.
export function strings(tag, pairs) {
  const words = own(tag);
  return pairs.map(([name, key]) => {
    const s = words[key] || EN[key];
    if (!s) throw new Error('bundle-words: no line ' + key);
    return `${name} = ${quoted(s)};\n`;
  }).join('');
}

// Returns the lines for Info.plist that name the languages the app speaks.
export const plist = () => [
  `	<key>CFBundleDevelopmentRegion</key><string>${SOURCE}</string>`,
  '	<key>CFBundleAllowMixedLocalizations</key><true/>',
  '	<key>CFBundleLocalizations</key>',
  '	<array>',
  ...tags.map((t) => `		<string>${t}</string>`),
  '	</array>',
].join('\n');

// From here on it is the command line; other scripts only import the functions above.
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const pairs = args.filter((a) => a.includes('=')).map((a) => a.split('='));
  if (args[0] === '--plist') {
    console.log(plist());
  } else if (args[0] === '--check') {
    // Compare the bundle with what this script would write now.
    const info = readFileSync(join(args[1], 'Info.plist'), 'utf8');
    const named = (info.match(/<key>CFBundleLocalizations<\/key>\s*<array>([\s\S]*?)<\/array>/) || [])[1] || '';
    const lacks = tags.filter((t) => !named.includes(`<string>${t}</string>`));
    if (pairs.length) for (const t of tags) {
      const f = join(args[1], 'Resources', t + '.lproj', 'InfoPlist.strings');
      if (!existsSync(f) || readFileSync(f, 'utf8') !== strings(t, pairs)) lacks.push(t + '.lproj');
    }
    if (lacks.length) {
      console.error(`bundle-words: ${args[1]} lacks ${lacks.join(', ')}`);
      process.exit(1);
    }
  } else if (args[0] && pairs.length) {
    for (const t of tags) {
      mkdirSync(join(args[0], t + '.lproj'), { recursive: true });
      writeFileSync(join(args[0], t + '.lproj', 'InfoPlist.strings'), strings(t, pairs));
    }
  } else {
    console.error('usage: bundle-words.mjs --plist | [--check] <folder> [key=line …]');
    process.exit(2);
  }
}
