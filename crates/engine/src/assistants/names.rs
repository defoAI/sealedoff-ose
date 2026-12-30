// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tells whether a name that an assistant gives a Space could be mistaken for the name of another
//! Space, or for words of SealedOff's own.
//!
//! An assistant that could call a Space almost like the user's *Bank* could lead the user to type a
//! password into the wrong one.
//!
//! How it works:
//! 1. `folded` turns a name into a form that is the same for all names that look the same.
//!    `looks_like` makes the four ways a name can be read.
//! 2. `names_alike` compares two names by those forms.
//! 3. `plainly_written` accepts only ordinary writing: known scripts, not mixed in a misleading
//!    way, and no sign that could end a sentence.
//!
//! Where it fits:
//! - `SpaceManager::name_for_assistant` in `assistants/mod.rs` uses all of this for a new name.
//! - `crates/host/src/control` uses `names_alike` and `numbered_like` for its questions.

use unicode_normalization::UnicodeNormalization;

/// Folds `name` to a form that is the same for names that a person would read as the same. Accents,
/// capitals and spaces are dropped, and digits and letters of other scripts that look like Latin
/// letters become those letters.
///
/// The table was chosen by hand for the scripts that [`plainly_written`] accepts. It adds pairs
/// that Unicode's own list (which [`looks_like`] uses as well) keeps apart, although they look
/// alike in a small label: *l*, *1* and *!*, *ß* and *b*, *rn* and *m*. It treats too much as the
/// same on purpose: refusing a free name costs only another try, but a name mistaken for another
/// Space's can cost the user what is in that Space. It has no look-alikes within Chinese, Japanese
/// or Korean writing. `en` is what the Cyrillic *н* becomes.
fn folded(name: impl Iterator<Item = char>, en: char) -> String {
    let mut out = String::new();
    for c in name.flat_map(char::to_lowercase) {
        let c = match c {
            'а' | 'α' | 'ɑ' => 'a',
            'ь' | 'β' | 'ß' | 'в' | 'ʙ' => 'b',
            'с' | 'ϲ' | 'ς' => 'c',
            'ԁ' => 'd',
            'е' | 'є' | 'ε' | 'ҽ' => 'e',
            'ɡ' | 'ց' => 'g',
            'і' | 'ι' | 'ı' | 'ӏ' | 'l' | '1' | '|' | '!' | 'ł' => 'i',
            'ј' => 'j',
            'к' | 'κ' => 'k',
            'м' | 'μ' => 'm',
            // The capital of this letter (Н) looks like an H, but some read it as an N, so the
            // caller tries both.
            'н' | 'ʜ' => en,
            'һ' | 'հ' => 'h',
            'п' | 'η' | 'ո' => 'n',
            'о' | 'ο' | 'σ' | '0' | 'օ' | 'ø' => 'o',
            'р' | 'ρ' => 'p',
            'ԛ' => 'q',
            'г' | 'ɾ' => 'r',
            'ѕ' | '5' | '$' => 's',
            'т' | 'τ' => 't',
            'υ' | 'ս' | 'ц' => 'u',
            'ν' | 'ѵ' => 'v',
            'ш' | 'ω' | 'ԝ' => 'w',
            'х' | 'χ' => 'x',
            'у' | 'γ' | 'ү' => 'y',
            'ᴢ' => 'z',
            c if c.is_alphanumeric() => c,
            _ => continue,
        };
        out.push(c);
    }
    // These pairs of letters look like one letter when they stand close together.
    out.replace("rn", "m").replace("vv", "w")
}

/// Every way `name` may be read, folded: as it is written, and with Unicode's own list of
/// look-alike characters applied, each with *н* read as N and as H.
pub(super) fn looks_like(name: &str) -> Looks {
    let plain: String = name.nfkd().collect();
    let alike: String = unicode_security::skeleton(&plain).collect();
    // ハ, バ and パ are three letters: the marks that tell them apart are not accents and must not be
    // dropped, so they are added at the end with their positions.
    let mut voiced = String::new();
    let mut letters = 0;
    for c in plain.chars() {
        match c {
            '\u{3099}' | '\u{309A}' => voiced += &format!("{c}{letters}"),
            // Only characters that the folding keeps count towards a position.
            c if c.is_alphanumeric() => letters += 1,
            _ => {}
        }
    }
    let of = |s: &str, en: char| match folded(s.chars(), en) {
        s if s.is_empty() => s,
        s => s + &voiced,
    };
    [
        of(&plain, 'n'),
        of(&plain, 'h'),
        of(&alike, 'n'),
        of(&alike, 'h'),
    ]
}

/// The folded readings of one name, from [`looks_like`].
pub(super) type Looks = [String; 4];

/// Returns whether one of two names could be taken for the other.
pub fn names_alike(a: &str, b: &str) -> bool {
    alike(&looks_like(a), &looks_like(b))
}

/// Whether the two names have a reading in common.
pub(super) fn alike(a: &Looks, b: &Looks) -> bool {
    a.iter().any(|x| !x.is_empty() && b.contains(x))
}

/// Returns whether `c` is a sign that a name may hold at any place besides letters. No such sign
/// may end a sentence or a quotation in SealedOff's own text, or look as if it did.
fn plain_sign(c: char) -> bool {
    matches!(c, ' ' | '-' | '&' | '(' | ')' | ',' | '+' | '/' | '・' | 'ー' | '、' | '（' | '）')
        || c.is_ascii_digit()
        // Emoji, but not the block of ornaments between these two ranges, which has quotation
        // marks.
        || matches!(c, '\u{1F300}'..='\u{1F64F}' | '\u{1F680}'..='\u{1FAFF}')
}

/// Whether `name` is plain writing: letters that people write today, of one language's scripts and
/// Latin beside them where that is usual, no more than two marks on a letter, and no sign that
/// could end a sentence or a quotation of SealedOff's own text.
pub(super) fn plainly_written(name: &str) -> bool {
    use unicode_normalization::char::is_combining_mark;
    use unicode_script::{Script, UnicodeScript};
    let all: Vec<char> = name.nfd().collect();
    // Some scripts' digits look like a full stop (Arabic's zero), so they are accepted only in a
    // name that has letters of the same script.
    let has = |s: Script| all.iter().any(|c| c.script() == s && c.is_alphabetic());
    let mut scripts = Vec::new();
    let mut marks = 0;
    for (i, &c) in all.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|i| all.get(i)).copied();
        let after = all.get(i + 1).copied();
        let letter = |c: Option<char>| c.is_some_and(|c| c.is_alphabetic() || is_combining_mark(c));
        // A character of no script of its own is a mark on the letter before it.
        let script = c.script();
        if script == Script::Inherited {
            marks += 1;
            // A mark must follow a letter or another mark. Joiners, which also hold emoji together,
            // may stand anywhere.
            let joins = matches!(c, '\u{200C}' | '\u{200D}');
            if marks > 2 || !(joins || is_combining_mark(c) && letter(before)) {
                return false;
            }
            continue;
        }
        marks = 0;
        // Any other character must belong to a script in use today, or be a harmless sign.
        let known = match script {
            // All Latin letters except small capitals, other phonetic letters and the letters for
            // clicks, such as ǃ, which looks like an exclamation mark.
            Script::Latin => {
                matches!(c, 'a'..='z' | 'A'..='Z' | '\u{C0}'..='\u{1BF}' | '\u{1C4}'..='\u{24F}' | '\u{1E00}'..='\u{1EFF}')
            }
            Script::Common => match c {
                // An apostrophe within a word (Anna's), but not two together or one at either end.
                '\'' | '’' => letter(before) && letter(after),
                // A full stop within a name (node.js) or at its end (Inc.), but not one followed by
                // a space, as between two sentences.
                '.' => letter(before) && after.is_none_or(char::is_alphanumeric),
                '\u{660}'..='\u{669}' => has(Script::Arabic),
                '\u{966}'..='\u{96F}' => has(Script::Devanagari),
                c => plain_sign(c),
            },
            Script::Greek
            | Script::Cyrillic
            | Script::Armenian
            | Script::Georgian
            | Script::Hebrew
            | Script::Arabic
            | Script::Devanagari
            | Script::Bengali
            | Script::Gurmukhi
            | Script::Gujarati
            | Script::Tamil
            | Script::Telugu
            | Script::Kannada
            | Script::Malayalam
            | Script::Sinhala
            | Script::Thai
            | Script::Lao
            | Script::Khmer
            | Script::Myanmar
            | Script::Ethiopic
            | Script::Han
            | Script::Hiragana
            | Script::Katakana
            | Script::Bopomofo
            | Script::Hangul => {
                c.is_alphabetic() || is_combining_mark(c) || c.is_numeric() && has(script)
            }
            _ => false,
        };
        if !known {
            return false;
        }
        if script != Script::Common && !scripts.contains(&script) {
            scripts.push(script);
        }
    }
    // Last, look at which scripts the name mixes.
    let latin = scripts.contains(&Script::Latin);
    scripts.retain(|s| *s != Script::Latin);
    let only = |of: &[Script]| scripts.iter().all(|s| of.contains(s));
    // Scripts with letters that look like Latin ones must not be mixed with Latin.
    let passes = [
        Script::Greek,
        Script::Cyrillic,
        Script::Armenian,
        Script::Georgian,
    ];
    let one = scripts.len() <= 1
        || only(&[Script::Han, Script::Hiragana, Script::Katakana])
        || only(&[Script::Han, Script::Bopomofo])
        || only(&[Script::Han, Script::Hangul]);
    one && !(latin && scripts.iter().any(|s| passes.contains(s)))
}

/// Returns whether `name` looks like `pattern`, whatever numbers are in them. SealedOff's own names
/// for throwaways are a pattern with a number.
pub fn numbered_like(name: &str, pattern: &str) -> bool {
    let bare = |s: &str| {
        let t: String = s.chars().filter(|c| !c.is_numeric()).collect();
        looks_like(&t)
    };
    alike(&bare(name), &bare(pattern))
}
