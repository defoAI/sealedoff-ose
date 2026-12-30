// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

// Checks the translations in words/lang: every line is there, and is right in form.
//
// A translation has to have the same places for names and numbers as the English, such as {name}, and it needs its own
// set of forms for counted lines, because languages have different ones.
//
// Where it fits:
// - Called by scripts/words-check.mjs, also for its options --missing and --order.
// - Tested by words.test.mjs.
import { EN, PLACES, counted, tableOf } from './lines.mjs';

// What a table calls each form of a counted line, by the name that JavaScript's Intl gives it.
const ENDING = { zero: 'zero', one: 'one', two: 'two', few: 'few', many: 'lots', other: 'many' };
const FORMS = Object.values(ENDING);
// The table for American English has only the lines that differ from British English.
const OVERLAY = 'en-US';
// The word "anonymous" in every language. No line may claim it, for neither Tor nor Incognito makes anybody anonymous
// (docs/security-model.md).
const ANONYMOUS = /anonym|anónim|anònim|anônim|anonim|anoniem|匿名|익명|مجهول/i;
const NOBODY_IS = 'nobody is anonymous: a claim the security model forbids';

// Returns the key of a counted line without its form, or null if the key is that of a plain line.
const baseOf = (k) => {
  const m = k.match(/^(.*)\.(zero|one|two|few|lots|many)$/);
  return m && counted.has(m[1]) ? m[1] : null;
};
// Returns the names of the places in a line: {name} and {n} give `name` and `n`.
const places = (s) => new Set([...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]));
// Returns the forms that a language needs, by trying the numbers from 0 to 999. Some languages have a form that is only
// used from a million on; no line is asked for that.
const formsOf = (tag) => {
  const rules = new Intl.PluralRules(tag);
  return new Set(Array.from({ length: 1000 }, (_, n) => ENDING[rules.select(n)]).concat('many'));
};

// Returns the English lines that claim that somebody is anonymous.
export const englishClaims = () =>
  Object.entries(EN).filter(([, v]) => ANONYMOUS.test(v)).map(([k]) => `en  ${k}: ${NOBODY_IS}`);

// Returns the keys that the table `own` lacks or has empty.
function lacks(tag, own) {
  if (tag === OVERLAY) return [];
  const forms = formsOf(tag);
  const want = Object.keys(EN).filter((k) => !baseOf(k));
  for (const b of counted) for (const f of FORMS) if (forms.has(f)) want.push(b + '.' + f);
  return want.filter((k) => own[k] == null || !String(own[k]).trim());
}

// Returns the lines a language lacks, as {key: English}.
export const missing = (tag) =>
  Object.fromEntries(lacks(tag, tableOf(tag)).map((k) => [k, EN[k] ?? EN[baseOf(k) + '.many']]));

// Returns the table of one place in the order of its English, so that the two can be read side by side.
//
// The forms of a counted line stand together. A line that the English does not have goes to the end, where the check
// reports it.
export function inOrder(tag, place) {
  const own = tableOf(tag, [place]);
  const keys = Object.keys(place.en).flatMap((k) => (baseOf(k) ? FORMS.map((f) => baseOf(k) + '.' + f) : [k]));
  return Object.fromEntries([...new Set([...keys, ...Object.keys(own)])].filter((k) => k in own).map((k) => [k, own[k]]));
}

// Returns what is wrong with the line `v` of the key `k`.
export function lineWrong(k, v) {
  const base = baseOf(k);
  if (EN[k] == null && !base) return ['not a line of the app'];
  if (typeof v !== 'string') return ['not text'];
  const wrong = [];
  // What the English has. For a counted line both of its forms count.
  const english = base ? [EN[base + '.one'], EN[base + '.many']] : [EN[k]];
  const all = new Set(english.flatMap((s) => [...places(s)]));
  const has = places(v);
  for (const p of has) if (!all.has(p) && !(base && p === 'n')) wrong.push(`{${p}} is not in the English`);
  // The form for one number may leave the number out.
  const mayLeaveOut = (p) => p === 'n' && base && !k.endsWith('.many');
  for (const p of base ? places(EN[base + '.many']) : all) {
    if (!has.has(p) && !mayLeaveOut(p)) wrong.push(`{${p}} is left out`);
  }
  // Rules that hold for every line.
  if (ANONYMOUS.test(v)) wrong.push(NOBODY_IS);
  if (/[{}]/.test(v.replace(/\{\w+\}/g, ''))) wrong.push('a brace that is not a place');
  if (english.some((s) => s.includes('SealedOff')) && !v.includes('SealedOff')) wrong.push('SealedOff is a name: keep it');
  if (/<|>/.test(v) && !english.some((s) => /<|>/.test(s))) wrong.push('markup');
  return wrong;
}

// Returns a message if a mark in a French line lacks its space.
//
// French puts a narrow no-break space before ? ! : ; and inside « » (words/lang/GLOSSARY.md), so that no mark stands
// alone on a new line. The colon in a time or an address has none.
export const frenchSpaces = (v) =>
  (/(?<!\u202f)[?!;»]|(?<!\u202f):(?=\s|$)|«(?!\u202f)/.test(v) ? ['no narrow no-break space (U+202F) at a mark'] : []);

// Returns everything that is wrong with the table of a language, a line for each.
export function tableWrong(tag) {
  const own = tableOf(tag);
  const wrongIn = (k, v) => [...lineWrong(k, v), ...(tag === 'fr' ? frenchSpaces(v) : [])];
  const misplaced = PLACES.flatMap((p) => Object.keys(tableOf(tag, [p])).filter((k) => p.en[k] == null && p.en[`${baseOf(k)}.many`] == null)
    .map((k) => `${tag}  ${k}: in ${p.lang}, and not in ${p.file}`));
  return misplaced.concat(lacks(tag, own).map((k) => `${tag}  ${k}: missing`))
    .concat(Object.entries(own).flatMap(([k, v]) => wrongIn(k, v).map((what) => `${tag}  ${k}: ${what}`)));
}
