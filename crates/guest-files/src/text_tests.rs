// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests of `text.rs`: shaping, choosing fonts, mixing directions, cutting and drawing.
//!
//! The glyphs expected are those that HarfBuzz itself chooses from the same fonts.
//!
//! Where it fits:
//! - A module of `text.rs`; the test in `view.rs` uses [`fonts`] too.
//! - The fonts in `tests/fonts` hold only a few glyphs each, so the numbers here are theirs.

use super::*;

/// The fonts in `tests/fonts`: a few glyphs of the image's fonts, so the tests need no download.
pub fn fonts(rtl: bool, han: Han) -> Fonts {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts");
    Fonts::from_folders(vec![folder.into()], rtl, han)
}

/// A line's glyphs from left to right: each one's number, and how far it moves the line on, in the
/// font's own units.
fn run(f: &Fonts, text: &str, rtl: bool) -> Vec<(u16, i32)> {
    let line = f.line(text, false, rtl);
    let mut out = Vec::new();
    for (i, g) in line.glyphs.iter().enumerate() {
        let em = f.face(g.face).unwrap().units_per_em() as f32;
        let next = line.glyphs.get(i + 1).map_or(line.width, |n| n.x);
        out.push((g.id, ((next - g.x) * em).round() as i32));
    }
    out
}

/// The glyphs' numbers from left to right, in the name's own direction.
fn ids(f: &Fonts, text: &str) -> Vec<u16> {
    let rtl = f.runs_rtl(text);
    f.line(text, false, rtl)
        .glyphs
        .iter()
        .map(|g| g.id)
        .collect()
}

/// For each glyph, the file of the font it comes from.
fn designs(f: &Fonts, text: &str) -> Vec<&'static str> {
    let rtl = f.runs_rtl(text);
    f.line(text, false, rtl)
        .glyphs
        .iter()
        .map(|g| DESIGNS[g.face / 2 / REGIONS].regular)
        .collect()
}

/// Every script is shaped as HarfBuzz shapes it. The numbers are the output of `hb-shape
/// --no-glyph-names --no-clusters <font> <text>` for the same files.
#[test]
fn shaped_as_harfbuzz_shapes() {
    let f = fonts(false, Han::Simplified);
    // Arabic letters join: each has the form its neighbours ask for, and lam and alef become one
    // glyph.
    assert_eq!(
        run(&f, "سلام", true),
        [(21, 484), (4, 379), (18, 220), (14, 784)]
    );
    assert_eq!(ids(&f, "שלום"), [2, 6, 4, 5]);
    // In Hindi this vowel sign is drawn before the letter it follows.
    assert_eq!(
        run(&f, "हिन्दी", false),
        [(13, 259), (5, 531), (7, 309), (3, 531), (2, 259)]
    );
    // In Thai the sara am is split in two, and tone marks sit on their letters and take no room.
    assert_eq!(ids(&f, "น้ำที่"), [9, 0, 4, 11, 17, 14, 3]);
    assert_eq!(ids(&f, "abc.pdf"), [66, 67, 68, 15, 81, 69, 71]);
    // A family, a flag and a keycap are each one picture.
    for (text, id) in [
        ("👨\u{200d}👩\u{200d}👧", 20),
        ("🇸🇪", 14),
        ("1\u{fe0f}\u{20e3}", 11),
    ] {
        assert_eq!(run(&f, text, false), [(id, 2550)], "{text}");
    }
}

#[test]
fn chinese_characters_are_drawn_the_regions_way() {
    for (han, answer) in [
        (Han::Japanese, [6, 11]),
        (Han::Korean, [6, 11]),
        (Han::Simplified, [7, 12]),
        (Han::Traditional, [7, 13]),
        (Han::HongKong, [8, 11]),
    ] {
        assert_eq!(ids(&fonts(false, han), "直骨"), answer, "{han:?}");
    }
    // Kana shows that a name is Japanese, whatever the Space's language is.
    let f = fonts(false, Han::Traditional);
    let japanese = ids(&f, "直骨か");
    assert_eq!(japanese[..2], [6, 11]);
}

/// Each run keeps its direction within the line, and the first letter decides the line's own.
#[test]
fn directions_mix_in_one_line() {
    let f = fonts(false, Han::Simplified);
    // The line runs from the left, and the Hebrew word within it from the right.
    let line = ids(&f, "a שלום.pdf");
    let hebrew = ids(&f, "שלום");
    assert_eq!(line[0], ids(&f, "a")[0]);
    assert_eq!(line[2..6], hebrew);
    // A name that begins in Hebrew runs from the right, so its extension stands at the left.
    let name = "דוח.pdf";
    assert!(f.runs_rtl(name));
    assert_eq!(ids(&f, name)[..3], ids(&f, "pdf"));
    // A name without letters runs as the window does.
    assert!(!f.runs_rtl("123") && fonts(true, Han::Simplified).runs_rtl("123"));
}

#[test]
fn each_part_in_the_font_that_has_it() {
    let f = fonts(false, Han::Simplified);
    assert_eq!(
        designs(&f, "日a"),
        ["NotoSansCJK-Regular.ttc", "DejaVuSans.ttf"]
    );
    assert_eq!(designs(&f, "😀"), ["NotoColorEmoji.ttf"]);
    assert_eq!(designs(&f, "1"), ["DejaVuSans.ttf"], "a digit is no emoji");
    // A character that no font has is drawn as DejaVu's box, so it does not vanish.
    assert_eq!(ids(&f, "\u{10fffd}"), [0]);
}

/// Every font that Files names is in the image, which installs what `space-fonts.txt` lists.
#[test]
fn every_font_is_one_the_image_carries() {
    let list = include_str!("../../../scripts/space-fonts.txt");
    let carried: Vec<&str> = list
        .lines()
        .filter(|l| !l.starts_with('#'))
        .flat_map(|l| l.split_whitespace().skip(1))
        .collect();
    for d in DESIGNS.iter().filter(|d| !d.regular.starts_with("DejaVu")) {
        for file in std::iter::once(d.regular).chain(d.bold) {
            assert!(carried.contains(&file), "{file} is not in space-fonts.txt");
        }
    }
}

/// A cut text fits, keeps its extension, and never splits an emoji or an accented letter.
#[test]
fn cut_between_clusters() {
    let f = fonts(false, Han::Simplified);
    let long = "a rather long name for a quarterly report.pdf";
    let whole = f.width(long, 13.0, false);
    assert_eq!(&*f.ellipsize_middle(long, 13.0, false, whole), long);
    let cut = f.ellipsize_middle(long, 13.0, false, 120.0);
    assert!(cut.starts_with("a rat") && cut.ends_with(".pdf") && cut.contains('…'));
    assert!(f.width(&cut, 13.0, false) <= 120.0);
    assert!(f.ellipsize_end(long, 13.0, false, 120.0).ends_with('…'));
    assert_eq!(&*f.ellipsize_end(long, 13.0, false, 1.0), "");
    // No cut goes through an emoji, or between a letter and its accent.
    for whole in ["👨\u{200d}👩\u{200d}👧", "e\u{301}", "हि"] {
        let text = whole.repeat(12);
        for max in 10..200 {
            let cut = f.ellipsize_middle(&text, 13.0, false, max as f32);
            let rest = cut.replace(whole, "");
            assert!(matches!(rest.as_str(), "" | "…"), "{cut:?}");
        }
    }
}

/// Words are drawn in the text's colour, emoji in their own.
#[test]
fn emoji_are_in_colour_and_words_in_theirs() {
    let f = fonts(false, Han::Simplified);
    let paint = |text: &str| {
        let (w, h) = (80, 40);
        let mut px = vec![0xffffff; w * h];
        let mut c = Canvas::new(&mut px, w, h, 2.0);
        let look = Look {
            size: 13.0,
            bold: false,
            color: 0,
            rtl: false,
        };
        f.draw(&mut c, text, 2.0, 15.0, look);
        px
    };
    let grey = |p: &u32| (p >> 16 & 255) == (p >> 8 & 255) && (p >> 8 & 255) == (p & 255);
    let words = paint("abc");
    assert!(words.iter().all(grey) && words.iter().any(|p| *p < 0x404040));
    let emoji = paint("😀");
    assert!(emoji.iter().filter(|p| !grey(p)).count() > 100);
    // The emoji stands on the line like a letter: within the line's height.
    let rows: Vec<usize> = (0..40)
        .filter(|y| emoji[y * 80..(y + 1) * 80].iter().any(|p| *p != 0xffffff))
        .collect();
    assert!(rows[0] >= 2 && *rows.last().unwrap() <= 38, "{rows:?}");
}

/// No name makes Files panic or overflows its room, with fonts or without.
#[test]
fn no_name_is_too_much() {
    let mut hostile: Vec<String> = [
        "",
        " ",
        "\u{0}",
        "\u{202e}gpj.exe",
        "\u{2067}\u{2067}",
        "\u{200d}",
        "\u{fe0f}",
        "\u{301}",
        "\u{1f1f8}",
        "ि",
        "\u{fffd}\u{fffd}",
        "a\nb\r\nc\u{2029}d",
        "\u{10ffff}",
        "ﷺ",
    ]
    .map(String::from)
    .into();
    hostile.push("\u{301}".repeat(127));
    hostile.push("ש a".repeat(60));
    hostile.push("👨\u{200d}".repeat(36));
    for rtl in [false, true] {
        for f in [fonts(rtl, Han::Japanese), Fonts::none()] {
            for s in &hostile {
                let cut = f.ellipsize_middle(s, 13.0, false, 100.0);
                assert!(f.width(&cut, 13.0, false) <= 100.0);
                let mut px = vec![0; 100 * 30];
                let mut c = Canvas::new(&mut px, 100, 30, 1.0);
                let look = Look {
                    size: 13.0,
                    bold: true,
                    color: 0,
                    rtl: f.runs_rtl(s),
                };
                f.draw(&mut c, &cut, 0.0, 20.0, look);
            }
        }
    }
}
