// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Checks the code in Rust, Objective-C and Swift: no text for the user is in it, and every key it uses exists.
//
// The engine and the app send keys, and the words for them are in words/en.js. A string counts as a text for the
// user if it looks like the beginning of a sentence. English that has to stay in the code is on a list with its reason.
//
// Where it fits:
// - Called by scripts/words-check.mjs, which also uses `bundledLanguages` for Info.plist.
// - The strings are found by `literals` in strings-of.mjs.
// - Tested by words.test.mjs.
import { execFileSync } from 'node:child_process';
import { tags as bundled } from '../bundle-words.mjs';
import { PLACES, ROOT, read } from './lines.mjs';
import { literals } from './strings-of.mjs';

// The engine may ask only for its own lines: the app's are not there when it runs.
const { en: EN } = PLACES[0];
const counted = new Set(Object.keys(EN).filter((k) => k.endsWith('.many') && EN[k.replace(/many$/, 'one')] != null).map((k) => k.slice(0, -5)));
const isLine = (k) => EN[k] != null || counted.has(k);

// English that stays in the code, as [how it begins, why it is no text of the app].
const NOT_WORDS = {
  'SealedOff.app': 'the app itself, as a file',
  'SealedOff Window.app': 'a file in the bundle',
  'SealedOff Microphone.app': 'a file in the bundle',
  'Info.plist': 'a file in the bundle',
  'POSIX path of': 'AppleScript',
  'From other Spaces': 'the folder every Space’s agent makes, by its real name',
  'Claude Code': 'a product’s name',
  'SealedOff first run': 'a marker file’s content, read by nobody',
  'SealedOff records': 'an encryption label',
  'SealedOff Space file spool': 'an encryption label',
  'SealedOff Spaces': 'the state folder',
  'SealedOff Spaces-dev': 'the state folder of a development build',
  'SealedOff’s app runs on macOS': 'said in a terminal, on a system it is not for',
  'SealedOff’s records are not open': 'the log’s; the screen has error.*',
  'SealedOff’s terms have not been agreed': 'the log’s; the screen has error.*',
  'KeyStore: ': 'Advanced’s: a line of Engine & keys, technical',
  'Secure Enclave': 'the log’s, and Advanced’s',
  'Apple’s catalog did not answer': 'the log’s, and Advanced’s',
  'WebKit gave no picture': 'the self-tests’',
  'Tor did not start': 'compared with what an appliance says',
  'Space keys wrapped here': 'the development log’s',
  'VM ': 'the development log’s',
  'SealedOff starts this by itself': 'said in a terminal',
  'SealedOff is gone': 'said in a terminal',
  'SealedOff lock watcher': 'a queue’s name',
  'SealedOff sleep': 'a queue’s name',
  'SealedOff: a Space keeps running': 'why the Mac stays awake, in `pmset -g assertions`',
  'SealedOff: a Space listens': 'why the Mac stays awake, in `pmset -g assertions`',
  'A question waits for its answer': 'why the Mac may not nap, in Activity Monitor’s sample',
  'Apps open in Spaces': 'why the Mac may not nap, in Activity Monitor’s sample',
  'Nothing would change: it is so already': 'told to an assistant, in English always',
  'SealedOff does not trust its own record of updates': 'told to an assistant, in English always',
  'The same is on its way already': 'told to an assistant, in English always',
  'Nothing was begun for the Spaces you may see': 'told to an assistant, in English always',
  'Personas and throwaways are never shown': 'told to an assistant, in English always',
  'The websites on this Space’s list': 'told to an assistant, in English always',
  'The rules for every Space are not shown to assistants': 'told to an assistant, in English always',
  'Tell the person': 'told to an assistant, in English always',
  'Hand it to ask': 'told to an assistant, in English always',
  'USB ': 'macOS’s own names for a device’s parts',
  'Mobile Documents': 'macOS’s own name for the folder of iCloud Drive',
  'Virtual Interface': 'macOS’s own name for a disk image',
  'Disk Image': 'macOS’s own name for a disk image',
};
const NOT_WORDS_STARTS = Object.keys(NOT_WORDS);

// Strings that have the form of a key and are none: names of files, macOS's names for symbols, and words the engine
// sends to the page to say what it should ask. `apps.template` is a place in the card of a Space file. A key of the
// feed that ends in `Asked` has no line of its own, because the app takes that ending off before it shows the line.
const NOT_KEYS = /^mic(\.slash)?(\.fill)?$|^own\.(needs|wait)$|^apps\.template$|^feed\.files\.\w+Asked$|\.(app|bin|cpio|dmg|gz|img|js|json|log|m|md|pcap|pdf|plist|png|pub|rs|sh|sock|tar|toml|txt)$/;

// The crates whose texts could reach the user. A program that only writes to the log may do so in English.
const CRATES = ['host', 'engine', 'policy', 'keyring', 'keys-apple', 'desktop-macos', 'platform-macos', 'listen-macos', 'hv-apple', 'sound-macos'];
const NATIVE = [...CRATES.map((c) => `crates/${c}/src`)];

// Returns the text if it looks like a sentence or a name of several words, that is a capital letter and then another
// word. Returns null if it does not, or if it is on the list above.
export function isSentence(words) {
  const plain = words.replace(/\\n|\\\n\s*/g, ' ').replace(/'/g, '’');
  return /^\p{Lu}[\p{L}’]*(?!::)[ ,.:]+[\p{L}{%]/u.test(plain) && !NOT_WORDS_STARTS.some((w) => plain.startsWith(w))
    ? plain : null;
}

// Returns what is wrong in the native code, a line for each.
export function nativeWords() {
  const wrong = [];
  const files = execFileSync('git', ['ls-files', '--', ...NATIVE], { cwd: ROOT, encoding: 'utf8' }).split('\n')
    // Leave out the tests and the journeys, which read the app's texts themselves.
    .filter((f) => /\.(rs|m|swift)$/.test(f) && !/\/(journeys\w*|tests?)\.rs$|\/journeys\//.test(f));
  // A string is taken for a key if it has dots and its first part is that of a real key.
  const heads = new Set(Object.keys(EN).map((k) => k.split('.')[0]));
  const writtenLikeAKey = (w) => /^[a-z]\w*(\.\w+)+$/.test(w) && heads.has(w.split('.')[0]) && !NOT_KEYS.test(w);
  for (const f of files) {
    for (const { words, line, said } of literals(f, read(f))) {
      const say = (what) => wrong.push(`${f}:${line}: ${what}`);
      const sentence = isSentence(words);
      if (sentence) say(`words in code: "${sentence.slice(0, 80)}"`);
      // A key for a counted line needs both of its forms; any other has to be a line.
      if (/\.plural\(\s*$/.test(said)) {
        if (!counted.has(words)) say(`${words} is no counted line (${words}.one and .many)`);
      } else if (/[\w)\]?]\s*\.t\(\s*$/.test(said)) {
        if (EN[words] == null) say(`${words} is not in words/en.js`);
      } else if (writtenLikeAKey(words) && !isLine(words)) {
        say(`${words} is not in words/en.js`);
      }
    }
  }
  return wrong;
}
