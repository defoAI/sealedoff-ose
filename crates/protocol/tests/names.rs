// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that names and text cross in every script: spelled one way, whole, and without a hidden
//! character that could mislead the user.
//!
//! Where it fits:
//! - The rules are in `src/names.rs` and `src/messages/text.rs`.

use sealedoff_protocol::*;

/// A name in each script, and one with emoji, as Linux and most Macs write them (NFC).
const NAMES: &[&str] = &[
    "Müller Straße.pdf",
    "Café résumé.docx",
    "Ångström.txt",
    "請求書 三月.pdf",
    "ガイドブック.pdf",
    "한국어 문서.hwp",
    "发票（三月）.xlsx",
    "فاتورة مارس.pdf",
    "חשבונית מרץ.pdf",
    "चालान मार्च.pdf",
    "ใบแจ้งหนี้.pdf",
    "Hóa đơn tháng ba.pdf",
    "Счёт за март.pdf",
    "Τιμολόγιο.pdf",
    "می‌خواهم.txt",
    "family 👨‍👩‍👧‍👦 ❤️ 👍🏽 🇯🇵 1️⃣.jpg",
];

/// Names with their accents apart, as the Mac may give them, and the one spelling they get. The
/// pairs come from Python's `unicodedata.normalize("NFD", s)`.
const APART: &[(&str, &str)] = &[
    ("u\u{308}ber.pdf", "über.pdf"),
    ("cafe\u{301}.pdf", "café.pdf"),
    ("A\u{30A}ngstro\u{308}m.txt", "Ångström.txt"),
    ("\u{30AB}\u{3099}\u{30A4}\u{30C8}\u{3099}.pdf", "ガイド.pdf"),
    (
        "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}.hwp",
        "한글.hwp",
    ),
    ("\u{627}\u{655}\u{646}.txt", "إن.txt"),
    ("Ho\u{301}a \u{111}o\u{31B}n.pdf", "Hóa đơn.pdf"),
];

/// An ordinary name crosses unchanged, and one with its accents apart gets the one spelling.
#[test]
fn a_name_in_any_script_crosses_as_it_is() {
    for n in NAMES {
        assert!(file_name_ok(n), "{n}");
        assert_eq!(plain_name(n).as_deref(), Some(*n));
        assert_eq!(shown(n), *n, "nothing in it is hidden");
    }
    for (apart, one) in APART {
        assert!(file_name_ok(apart));
        assert_eq!(plain_name(apart).as_deref(), Some(*one));
        assert_eq!(seen(apart), seen(one));
    }
}

/// A name with something in it that no name may hold crosses under a plain one; a hidden file does
/// not cross.
#[test]
fn what_was_refused_by_accident_crosses_under_a_plain_name() {
    for (raw, want) in [
        // Marks for the direction of writing, which a chat program left in the name.
        ("\u{200E}WhatsApp Image.jpg", "WhatsApp Image.jpg"),
        ("\u{200F}חשבונית\u{200F}.pdf", "חשבונית.pdf"),
        ("ไทย\u{200B}แลนด์.txt", "ไทยแลนด์.txt"),
        ("soft\u{AD}hyphen.txt", "softhyphen.txt"),
        // The mark made this name read as "invoiceexe.pdf". Without it the name says what the file
        // is.
        ("invoice\u{202E}fdp.exe", "invoicefdp.exe"),
        ("a\\b.txt", "a_b.txt"),
        ("two\nlines.txt", "two_lines.txt"),
        ("wo\u{200D}rk\u{FE0F}.txt", "work.txt"),
    ] {
        assert_eq!(plain_name(raw).as_deref(), Some(want), "{raw:?}");
        assert!(file_name_ok(want));
    }
    for hidden in ["", ".profile", "..", "\u{200E}.profile", "\u{200B}"] {
        assert_eq!(plain_name(hidden), None, "{hidden:?}");
    }
    // The three flags that are written with characters otherwise invisible are kept.
    let flag = "England \u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}.jpg";
    assert!(file_name_ok(flag));
    assert_eq!(
        (plain_name(flag).as_deref(), shown(flag).as_str()),
        (Some(flag), flag)
    );
    // Anything else in those characters is hidden text.
    assert!(!file_name_ok("x\u{1F3F4}\u{E0061}\u{E0062}\u{E007F}.jpg"));
}

/// A name that is too long is cut between two characters as a person sees them, and keeps its
/// extension.
#[test]
fn a_long_name_is_cut_between_characters_and_keeps_its_extension() {
    for one in ["請", "가", "ก็", "नि", "👨‍👩‍👧‍👦", "e\u{323}\u{301}", "🇯🇵"]
    {
        let long = format!("{}.pdf", one.repeat(200));
        let n = plain_name(&long).unwrap();
        assert!(n.len() <= MAX_FILE_NAME && n.ends_with(".pdf") && file_name_ok(&n));
        let stem = n.strip_suffix(".pdf").unwrap();
        let whole = one_spelling(one);
        assert_eq!(
            stem,
            whole.repeat(stem.len() / whole.len()),
            "{one}: cut inside one"
        );
        assert!(
            n.len() + whole.len() > MAX_FILE_NAME,
            "{one}: as much as fits"
        );
        let second = numbered(&n, 2, false);
        assert!(second.len() <= MAX_FILE_NAME && second.ends_with(" 2.pdf"));
        let stem = second.strip_suffix(" 2.pdf").unwrap();
        assert_eq!(stem, whole.repeat(stem.len() / whole.len()));
    }
    // A single character that is longer than any name still gives a name.
    let n = plain_name(&format!("a{}", "\u{301}".repeat(300))).unwrap();
    assert!(file_name_ok(&n));
    assert_eq!(first_seen("👨‍👩‍👧‍👦👨‍👩‍👧‍👦b", 1), "👨‍👩‍👧‍👦");
    assert_eq!(first_seen("ab", 5), "ab");
}

/// Two names that the other side would take for one both arrive, the second with a number.
#[test]
fn two_names_that_differ_only_in_spelling_both_land() {
    let p = |names: &[&str]| names.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut l = Landing::in_a_space();
    assert_eq!(l.of(&p(&["u\u{308}"]), true).unwrap(), ["ü"]);
    assert_eq!(l.of(&p(&["ü"]), true).unwrap(), ["ü 2"]);
    assert_eq!(
        l.of(&p(&["u\u{308}", "a.txt"]), false).unwrap(),
        ["ü", "a.txt"]
    );
    assert_eq!(l.of(&p(&["ü", "a.txt"]), false).unwrap(), ["ü 2", "a.txt"]);
    assert_eq!(l.of(&p(&["ü", "A.txt"]), false).unwrap(), ["ü 2", "A.txt"]);
    // The Mac's disks take these two for one name.
    let mut m = Landing::on_the_mac();
    assert_eq!(m.of(&p(&["Straße.txt"]), false).unwrap(), ["Straße.txt"]);
    assert_eq!(
        m.of(&p(&["STRASSE.txt"]), false).unwrap(),
        ["STRASSE 2.txt"]
    );
    assert_eq!(
        m.of(&p(&["STRASSE.txt"]), false).unwrap(),
        ["STRASSE 2.txt"],
        "the same again"
    );
    // A name without a plain form is not used, and nothing arrives in a folder that was not given
    // before.
    for nowhere in [
        &[][..],
        &[".."],
        &[".profile"],
        &[""],
        &["ü", ".."],
        &["never given", "a.txt"],
        &["..", "a.txt"],
    ] {
        assert_eq!(l.of(&p(nowhere), false), None, "{nowhere:?}");
    }
}

/// Text that is shown keeps every script and emoji, and has a sign in place of what is hidden.
#[test]
fn a_preview_shows_what_is_hidden_and_leaves_writing_alone() {
    for whole in [
        "日本語のテキスト、カタカナも。",
        "مرحبا بالعالم، ١٢٣",
        "می‌خواهم",
        "שלום עולם",
        "नमस्ते, क्‍ष",
        "ภาษาไทยไม่มีช่องว่าง",
        "👩🏽‍🚀 🏳️‍🌈 👨‍👩‍👧‍👦 🇩🇪 ☎️ ©️ #️⃣",
        "葛\u{E0100}城",
    ] {
        assert_eq!(shown(whole), whole);
    }
    for (raw, want) in [
        ("pay\u{202E}001", "pay\u{FFFD}001"),
        ("\u{2067}abc\u{2069}", "\u{FFFD}abc\u{FFFD}"),
        ("pass\u{200D}word", "pass\u{FFFD}word"),
        // Text can be hidden in a row of variation selectors after an emoji.
        ("😀\u{FE00}\u{FE01}\u{E0101}", "😀\u{FE00}\u{FFFD}\u{FFFD}"),
        ("a\u{FE0F}", "a\u{FFFD}"),
        ("a\u{206A}\u{34F}", "a\u{FFFD}\u{FFFD}"),
    ] {
        assert_eq!(shown(raw), want, "{raw:?}");
    }
}

/// A copied text crosses as bytes, so it arrives as it was wherever it is cut into messages. A name
/// arrives as it was too.
#[test]
fn copied_text_and_names_survive_their_messages() {
    let text = NAMES.join("\n") + APART[4].0;
    for size in [1, 2, 3, 7, 4096] {
        let mut got = Vec::new();
        for chunk in text.as_bytes().chunks(size) {
            let m = GuestMsg::ClipboardData {
                request: 7,
                data: chunk.to_vec(),
                last: false,
            };
            assert!(m.validate().is_ok());
            let mut d = Decoder::default();
            d.push(&encode(&m).unwrap());
            let Ok(Some(GuestMsg::ClipboardData { data, .. })) = d.next_msg() else {
                panic!("not the message sent")
            };
            got.extend(data);
        }
        assert_eq!(got, text.as_bytes());
    }
    for n in NAMES {
        let m = HostMsg::ReceiveEntry {
            transfer: 1,
            path: vec![n.to_string()],
            folder: false,
            modified: 0,
        };
        assert!(m.validate().is_ok(), "{n}");
        let mut d = Decoder::default();
        d.push(&encode(&m).unwrap());
        assert_eq!(d.next_msg().unwrap(), Some(m));
    }
}

/// A send can hold ten thousand names that are one name on the Mac. Each gets a number of its own,
/// and this does not take long.
#[test]
fn ten_thousand_names_that_are_one_on_the_mac_are_told_apart_in_moments() {
    let began = std::time::Instant::now();
    let mut s = Siblings::caseless();
    for i in 0..10_000u32 {
        let name: String = "abcdefghijklmn"
            .chars()
            .enumerate()
            .map(|(bit, c)| match i >> bit & 1 {
                1 => c.to_ascii_uppercase(),
                _ => c,
            })
            .collect();
        let given = s.give(format!("{name}.txt"), false);
        let want = match i {
            0 => format!("{name}.txt"),
            _ => format!("{name} {}.txt", i + 1),
        };
        assert_eq!(given, want);
    }
    assert!(began.elapsed().as_secs() < 20, "{:?}", began.elapsed());
}
