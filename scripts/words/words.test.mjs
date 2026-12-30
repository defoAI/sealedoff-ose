// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Tests what the check of the words must find, and what it must accept.
//
// A rule of the check that no longer matches anything would let every mistake through and still pass. So each rule is
// tried here with an example of both kinds.
//
// Where it fits:
// - Run by scripts/ci.sh, before the check itself: `node --test scripts/words/*.test.mjs`.
// - Tests the files beside it, which scripts/words-check.mjs uses.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { EN, counted } from './lines.mjs';
import { isSentence } from './native.mjs';
import { literals, stringsOf } from './strings-of.mjs';
import { frenchSpaces, lineWrong } from './tables.mjs';

// Returns only the texts of the strings in a script.
const texts = (src) => stringsOf(src).map((s) => s.text);

test('the strings of a script, and nothing that only looks like one', () => {
  assert.deepEqual(texts(`a('one'); // 'not this'\n/* "nor this" */ b("two")`), ['one', 'two']);
  assert.deepEqual(texts(`s.replace(/['"]/g, 'x') / 2`), ['x']);
  assert.deepEqual(texts(`a / b; c('after a division') / d`), ['after a division']);
  assert.deepEqual(texts(`'it\\'s'`), [`it's`]);
});

test('a template is one string with a hole for each value, and the strings inside it are read too', () => {
  assert.deepEqual(texts('`<b>${on ? \'Yes\' : `no ${n}`}</b>`'), ['<b>\x00</b>', 'Yes', 'no \x00']);
});

test('a string knows its line and what is before it', () => {
  const [, second] = stringsOf(`/* a\nb */ 'x'\nif (kind === 'y') {}`);
  assert.equal(second.line, 3);
  assert.match(second.before, /===$/);
});

test('the strings of native code, without comments, tests and the log', () => {
  const rust = `
    // "a comment"
    let a = "kept"; let c = '"'; let r = r#"raw "x" text"#;
    eprintln!("to the log"); x.expect("never");
#[cfg(test)]
mod tests {
    const T: &str = "a test's";
}
`;
  assert.deepEqual(literals('a.rs', rust).map((s) => [s.words, s.line]), [['kept', 3]]);
  assert.deepEqual(literals('a.m', 'NSLog(@"log"); say(@"shown");').map((s) => s.words), ['shown']);
});

test('a sentence in native code is found by its shape', () => {
  assert.equal(isSentence('It\'s gone'), 'It’s gone');
  for (const s of ['sealedoff-vmm', 'NSView', 'SealedOff Window.app']) assert.equal(isSentence(s), null, s);
});

test('a table\'s line keeps the places, the name and the claims of the English', () => {
  const withPlace = Object.keys(EN).find((k) => /\{\w+\}/.test(EN[k]) && !/\.(one|many)$/.test(k));
  assert.deepEqual(lineWrong(withPlace, EN[withPlace]), []);
  assert.match(lineWrong(withPlace, 'nothing').join(), /is left out/);
  assert.match(lineWrong(withPlace, EN[withPlace] + ' {zz}').join(), /\{zz\} is not in the English/);
  assert.match(lineWrong(withPlace, EN[withPlace] + ' anonym').join(), /nobody is anonymous/);
  assert.deepEqual(lineWrong('no.such.line', 'x'), ['not a line of the app']);
  // The form for one number may leave the number out. The form for all others may not.
  const base = [...counted].find((b) => EN[b + '.many'].match(/\{\w+\}/g)?.join() === '{n}' && !EN[b + '.many'].includes('SealedOff'));
  assert.deepEqual(lineWrong(base + '.one', 'x'), []);
  assert.deepEqual(lineWrong(base + '.many', 'x'), ['{n} is left out']);
});

test('a French line has a narrow no-break space at its marks', () => {
  for (const s of ['Ouvrir\u202f?', 'Non\u202f: «\u202f{name}\u202f»', '{h}:{mm}', 'https://a.example', 'Fin.']) assert.deepEqual(frenchSpaces(s), [], s);
  for (const s of ['Ouvrir ?', 'Ouvrir?', 'Ouvrir\u00a0!', 'Non : oui', 'Non:', 'Oui ; non', '« {name}\u202f»', '«\u202f{name} »']) {
    assert.equal(frenchSpaces(s).length, 1, s);
  }
});
