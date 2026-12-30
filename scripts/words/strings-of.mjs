// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Finds the strings in a source file, each with its line.
//
// There is a small reader for JavaScript, `stringsOf`, and one for Rust, Objective-C and Swift, `literals`. Neither is
// a full parser. They know just enough of each language to tell a string from a comment or a regular expression, and
// words.test.mjs has examples of what they have to find and to leave out.
//
// Where it fits: used by screen.mjs for the page and by native.mjs for the native code.

// Returns the strings of a script as {line, text, before, template}.
//
// `before` is the code just before the string, without spaces, by which the caller can tell what the string is used
// for. A template is one string with \x00 for each value in it, and the strings inside those values are returned too. A
// character that is written as a number, such as \u00a0, becomes \x01.
export function stringsOf(src) {
  // The backtick and the beginning of a value, written so that this file can be read by its own function.
  const TICK = '\x60';
  const HOLE = '$' + '{';
  const out = [];
  // The line and the place that are read now, and the last characters of code before them.
  let line = 1;
  let i = 0;
  let last = '';
  // Reads code to its end, or with `closing` to the brace that ends a value in a template.
  function code(closing) {
    let depth = 0;
    while (i < src.length) {
      const c = src[i];
      // Spaces and comments. They are left out, but their line breaks are counted.
      if (/\s/.test(c)) { line += c === '\n'; i += 1; continue; }
      if (closing && c === '}' && depth === 0) { i += 1; return; }
      if (src.startsWith('//', i)) { while (i < src.length && src[i] !== '\n') i += 1; continue; }
      if (src.startsWith('/*', i)) {
        const end = src.indexOf('*/', i) + 2;
        line += src.slice(i, end).split('\n').length - 1;
        i = end;
        continue;
      }
      // A slash begins a regular expression where a value can stand. After a value it is a division.
      if (c === '/' && (!last || /[(,=:[!&|?{};+>]$/.test(last) || /\b(return|case|typeof)$/.test(last))) {
        let set = false;
        for (i += 1; src[i] !== '/' || set; i += 1) {
          if (src[i] === '\\') i += 1;
          else if (src[i] === '[') set = true;
          else if (src[i] === ']') set = false;
        }
        i += 1;
        last = 'x';
        continue;
      }
      // A string in quotes.
      if (c === "'" || c === '"') {
        let text = '';
        for (i += 1; src[i] !== c; i += 1) {
          if (src[i] === '\\') { i += 1; text += /[ux]/.test(src[i]) ? '\x01' : src[i]; } else text += src[i];
        }
        i += 1;
        out.push({ line, text, before: last });
        last = 'x';
        continue;
      }
      // A template. For each value in it, `code` calls itself.
      if (c === TICK) {
        const it = { line, text: '', before: last, template: true };
        out.push(it);
        for (i += 1; src[i] !== TICK;) {
          if (src[i] === '\\') { it.text += src[i + 1]; i += 2; continue; }
          if (src.startsWith(HOLE, i)) { i += 2; it.text += '\x00'; last = ''; code(true); continue; }
          line += src[i] === '\n';
          it.text += src[i];
          i += 1;
        }
        i += 1;
        last = 'x';
        continue;
      }
      // Any other character of code.
      if (c === '{') depth += 1;
      if (c === '}') depth -= 1;
      last = (last + c).slice(-24);
      i += 1;
    }
  }
  code(false);
  return out;
}

// A module of tests in a Rust file, with its attributes, up to the closing brace at the beginning of a line.
const RUST_TESTS = /^#\[cfg\((?:test|all\(test[^\n]*)\)\]\n(?:#\[[^\n]*\n)*(?:pub(?:\(crate\))? )?mod \w+ \{[\s\S]*^\}/gm;
// The pieces of native code that can hold a quote: a comment, a raw string, a single character, and a string. Only the
// last is wanted; its text is group 2.
const NATIVE_PIECES = new RegExp([
  /\/\/[^\n]*/, /\/\*[\s\S]*?\*\//, /\bb?r(#+)"[\s\S]*?"\1/, /'(?:\\.|[^'\\\n])'/, /"((?:\\[\s\S]|[^"\\])*)"/,
].map((r) => r.source).join('|'), 'g');
// The code before a string that goes to the log, or that is only shown when the program has a mistake.
const SAID_TO_THE_LOG = new RegExp([
  /(?:eprintln|println|panic|unreachable|assert|assert_eq|event|expect)!?\(\s*(?:&?format!\(\s*)?$/,
  /(?:fprintf\(stderr, ?|NSLog\(@)$/,
].map((r) => r.source).join('|'));

// Returns the strings of a native source file as {words, line, said}.
//
// `said` is the code just before the string. Comments, tests, raw strings and texts for the log are left out.
export function literals(file, text) {
  // Remove the tests but keep their line breaks, so that the line numbers stay right.
  if (file.endsWith('.rs')) text = text.replace(RUST_TESTS, (s) => s.replace(/[^\n]/g, ''));
  const out = [];
  for (const m of text.matchAll(NATIVE_PIECES)) {
    if (m[2] == null) continue;
    const said = text.slice(Math.max(0, m.index - 60), m.index);
    if (SAID_TO_THE_LOG.test(said)) continue;
    out.push({ words: m[2], line: text.slice(0, m.index).split('\n').length, said });
  }
  return out;
}
