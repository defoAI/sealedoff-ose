// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds passwords that are easy to guess.
//!
//! A master password protects a stolen disk only if a list of common words does not contain it.
//! This file knows such a list for each language SealedOff speaks: common words, and what people
//! often choose as a password. Capitals, accents and the way a keyboard writes a word make no
//! difference.
//!
//! How it works:
//! 1. `folded` brings a password into the form in which the list has its words.
//! 2. `weak` looks it up in the list, and refuses repetitions and runs along the keyboard as well.
//!
//! Where it fits:
//! - The app asks `weak` about a new master password. [`crate::opening::guessable`], which `weak`
//!   uses as well, checks a Space's own password against this list and against the Mac's own
//!   English words.
//! - The list is `easy.txt`, made by `scripts/easy-words.py`, which names its sources and licences.

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

/// The list: folded words, sorted, one on each line.
const WORDS: &str = include_str!("easy.txt");

/// By how many times a text's length in bytes can grow when it is decomposed (UAX 15, NFKD in
/// UTF-8).
const MOST_GROWTH: usize = 11;

/// Returns `s` in the form that the words of the list have: no capitals, no accents, *ß* as *ss*,
/// katakana as hiragana, full-width letters as plain ones. It must do the same as `fold` in
/// `scripts/easy-words.py`.
pub fn folded(s: &str) -> Zeroizing<String> {
    // The buffer must not grow, because growing would leave a copy of the password's letters in
    // memory. Decomposing makes at most eleven bytes out of one.
    let room = s.len() * MOST_GROWTH;
    let mut apart = Zeroizing::new(String::with_capacity(room));
    for c in s.nfkd().flat_map(char::to_lowercase) {
        match c {
            'ß' => apart.push_str("ss"),
            'æ' => apart.push_str("ae"),
            'œ' => apart.push_str("oe"),
            'ø' => apart.push('o'),
            'ł' => apart.push('l'),
            'đ' => apart.push('d'),
            'ı' => apart.push('i'),
            'ς' => apart.push('σ'),
            // The tatweel, a line that only stretches an Arabic word.
            '\u{640}' => {}
            c if is_combining_mark(c) => {}
            'ァ'..='ヶ' => apart.push(char::from_u32(c as u32 - 0x60).expect("hiragana")),
            c => apart.push(c),
        }
    }
    let mut out = Zeroizing::new(String::with_capacity(room));
    out.extend(apart.nfc());
    out
}

/// Returns whether the list has `word`, which must be folded already.
pub fn known(word: &str) -> bool {
    let (mut from, mut to) = (0, WORDS.len());
    while from < to {
        let middle = from + (to - from) / 2;
        let bytes = WORDS.as_bytes();
        let start = bytes[from..middle]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(from, |i| from + i + 1);
        let end = bytes[middle..to]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(to, |i| middle + i);
        match WORDS[start..end].cmp(word) {
            std::cmp::Ordering::Equal => return true,
            std::cmp::Ordering::Less => from = (end + 1).min(to),
            std::cmp::Ordering::Greater => to = start,
        }
    }
    false
}

/// Runs of neighbouring keys on a keyboard, and alphabets in their usual order.
const WALKS: &[&str] = &[
    "12345678901234567890",
    "abcdefghijklmnopqrstuvwxyz",
    "qwertyuiopasdfghjklzxcvbnm",
    "1q2w3e4r5t6y7u8i9o0p",
    "qwertzuiopasdfghjklyxcvbnm",
    "azertyuiopqsdfghjklmwxcvbn",
    "йцукенгшщзхъфывапролджэячсмитьбю",
    "абвгдежзийклмнопрстуфхцчшщъыьэюя",
    "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわをん",
    "いろはにほへとちりぬるを",
    "가나다라마바사아자차카타파하",
    "ㅂㅈㄷㄱㅅㅛㅕㅑㅐㅔㅁㄴㅇㄹㅎㅗㅓㅏㅣㅋㅌㅊㅍㅠㅜㅡ",
    "ضصثقفغعهخحجدشسيبلاتنمكطئءؤرلاىةوزظ",
    "ابتثجحخدذرزسشصضطظعغفقكلمنهوي",
];

/// Returns whether a word list finds this master password quickly, whatever its length.
pub fn weak(password: &str) -> bool {
    let line = folded(password.trim());
    let p = Zeroizing::new(line.chars().collect::<Vec<char>>());
    let mut kinds = p.clone();
    kinds.sort_unstable();
    kinds.dedup();
    // Weak as well: the same few characters, something typed twice or more, or a run along the
    // keyboard.
    let again = (1..=p.len() / 2).any(|n| p.chunks(n).all(|c| p.starts_with(c)));
    let walk = p.len() >= 6
        && WALKS.iter().any(|w| {
            let w = folded(w);
            w.contains(line.as_str()) || w.chars().rev().collect::<String>().contains(line.as_str())
        });
    kinds.len() < 5 || again || walk || crate::opening::guessable(password, "sealedoff")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::opening::guessable;

    #[test]
    fn the_list_is_folded_sorted_and_found_whole() {
        let lines: Vec<&str> = WORDS.lines().collect();
        assert!(lines.windows(2).all(|w| w[0] < w[1]), "sorted, none twice");
        for l in &lines {
            assert_eq!(folded(l).as_str(), *l, "as the script folds");
            assert!(known(l), "{l}");
        }
        for not in [
            "",
            "a",
            "zzzzzz",
            "kT9#vv2L",
            "\u{10FFFF}",
            "aanbevelenx",
            "\n",
            "aa\naan",
        ] {
            assert!(!known(not), "{not}");
        }
        assert!(WORDS.len() < 512 * 1024, "a list, not a dictionary");
    }

    #[test]
    fn easy_passwords_of_every_first_language_are_found() {
        for p in [
            // German, French, Spanish, Italian, Portuguese and Dutch.
            "ichliebedich",
            "Schmetterling1",
            "Österreich",
            "oesterreich99",
            "motdepasse",
            "Joyeuxanniversaire",
            "contraseña",
            "CONTRASENA1",
            "tequieromucho",
            "buongiorno!",
            "forzajuve1",
            "minhasenha",
            "felicidade",
            "wachtwoord",
            "zonneschijn12",
            // Japanese: both kinds of kana, kanji and Latin letters.
            "パスワード１２３",
            "ぱすわーど123",
            "おはようございます",
            "arigatou1234",
            "konnichiwa",
            // Korean, also typed with the keyboard left on English.
            "안녕하세요123",
            "dkssudgktpdy",
            "DKSSUDGKTPDY1",
            "saranghae1",
            // Chinese: characters and pinyin.
            "我爱你一生一世",
            "生日快乐123",
            "生日快樂123",
            "woaini1314",
            "zhongguo88",
            // Arabic, with and without its marks.
            "السلامعليكم",
            "السعودية123",
            "أَحِبُّكَ12345",
            "habibi12345",
            // Full-width letters, and the digits of another script.
            "ｐａｓｓｗｏｒｄ",
            "مرحبا١٢٣٤",
        ] {
            assert!(guessable(p, "Money"), "{p}");
        }
        for p in [
            "vier grüne äpfel",
            "たぬきと月とうどん",
            "초록 사과 네 개",
            "四个绿苹果在桌上",
            "أربع تفاحات خضراء",
            "kT9#vv2L",
        ] {
            assert!(!guessable(p, "Money"), "{p}");
        }
        // The Space's own name is easy to guess, whatever its script and spelling.
        assert!(guessable("BÜROBERLIN 1", "Bu\u{308}roberlin"));
        assert!(guessable("仕事用のスペース1", "仕事用のスペース"));
    }

    #[test]
    fn a_master_password_a_list_finds_is_weak_in_any_script() {
        // Weak: known words, repetitions and runs along a keyboard or an alphabet.
        for p in [
            "password12345",
            "aaaaaaaaaaaaaaaa",
            "abcabcabcabcabc",
            "letmeinletmein",
            "123456789012345",
            "qwertyuiopasdf",
            "SealedOff2026!",
            "qwertzuiopasdf",
            "azertyuiopqsdf",
            "йцукенгшщзхъ",
            "あいうえおかきくけこさし",
            "カキクケコサシスセソタチ",
            "가나다라마바사아자차카타",
            "愛愛愛愛愛愛愛愛愛愛愛愛",
            "あいしてるあいしてる",
            "ichliebedich",
            "Geburtstagskind1",
            "motdepasse1234",
            "안녕하세요12345678",
            "ｑｗｅｒｔｙｕｉｏｐａｓ",
        ] {
            assert!(weak(p), "{p}");
        }
        // Not weak: a few words together, or a random mix.
        for p in [
            "maple orbit velvet",
            "twelve chars",
            "kT9#vv2LqpX!m",
            "わたしのねこはしろくてまるい",
            "четыре зелёных яблока",
            "우리집 고양이는 하얗다",
            "قطتي بيضاء ومستديرة",
        ] {
            assert!(!weak(p), "{p}");
        }
    }
}
