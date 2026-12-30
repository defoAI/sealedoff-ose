// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lays out, measures, cuts and draws text in every script.
//!
//! A file's name can mix scripts, directions and emoji. No single font has them all, so the fonts
//! are DejaVu Sans, for Latin, Greek and Cyrillic, and the Noto fonts that
//! `scripts/space-fonts.txt` lists; every Space's image has them.
//!
//! How it works:
//! 1. A line is split into runs of one direction (`unicode-bidi`), and each run into parts that one
//!    font can draw.
//! 2. rustybuzz *shapes* each part: it chooses the glyphs, which join or combine as the script
//!    asks, and says where they stand.
//! 3. Each glyph is turned into pixels at the window's scale, so text is sharp on a Retina screen.
//!    Emoji are pictures in their font, and are drawn in colour.
//! 4. Lines, cut texts and glyphs' pixels are kept for the next time the window is painted.
//!
//! A font is opened when a character first needs it, and mapped, not read: the one for Chinese,
//! Japanese and Korean has 20 MB, of which a name uses a few pages. Without any font Files still
//! works: widths are estimated and no text is drawn.
//!
//! Sizes are font sizes in logical pixels: 13 looks like 13 pt on the Mac. Positions inside a line
//! are in *ems*, that is in multiples of the font size.
//!
//! Where it fits:
//! - `view.rs` draws with it; `app.rs` and `menu.rs` need the widths.
//! - `canvas.rs` puts the pixels into the window. The tests are in `text_tests.rs`.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use ab_glyph_rasterizer::{point, Point, Rasterizer};
use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder, RasterImageFormat};
use rustybuzz::{Direction, UnicodeBuffer};
use unicode_bidi::{BidiInfo, Level};
use unicode_segmentation::UnicodeSegmentation;

use crate::canvas::Canvas;

/// Where a Space's image has its fonts.
const FOLDERS: [&str; 2] = ["/usr/share/fonts/dejavu", "/usr/share/fonts/sealedoff"];
/// Stands for the part of a text that was cut out.
pub const ELLIPSIS: char = '…';

// How many results of each kind are kept: lines laid out, texts cut, and glyphs' pixels. A window
// shows about a hundred lines, and fewer glyphs than these. When a limit is reached all results of
// that kind are dropped, and made again when they are needed.
const MOST_LINES: usize = 2048;
const MOST_CUTS: usize = 1024;
const MOST_BITMAPS: usize = 4096;

/// The regions that draw a shared Chinese character each in their own way. The numbers are those of
/// the faces in the files of Noto Sans CJK.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Han {
    Japanese = 0,
    Korean = 1,
    Simplified = 2,
    Traditional = 3,
    HongKong = 4,
}

/// One font design: its files, and the ranges of characters for which it is asked first.
struct Design {
    /// The file's name; `bold` is `None` for a design without a bold weight.
    regular: &'static str,
    bold: Option<&'static str>,
    first_for: &'static [(u32, u32)],
}

// Where some designs are in `DESIGNS`.
const LATIN: usize = 0;
const CJK: usize = 1;
const EMOJI: usize = 2;
/// The designs asked, in this order, when the first one lacks a character. 3 to 5 are symbols and
/// mathematics.
const THEN: [usize; 5] = [LATIN, 3, 4, 5, CJK];

/// Writes `DESIGNS` as a table: the regular file, the bold file if there is one, and after the
/// colon the first and last character of each range.
macro_rules! designs {
    ($($regular:literal $($bold:literal)? : $($from:literal $to:literal),*;)*) => {
        &[$(Design {
            regular: $regular,
            bold: designs!(@bold $($bold)?),
            first_for: &[$(($from, $to)),*],
        }),*]
    };
    (@bold) => { None };
    (@bold $bold:literal) => { Some($bold) };
}

/// Every font design that Files uses. The first ones have fixed places, see `LATIN`, `CJK`, `EMOJI`
/// and `THEN`.
const DESIGNS: &[Design] = designs! {
    "DejaVuSans.ttf" "DejaVuSans-Bold.ttf": ;
    "NotoSansCJK-Regular.ttc" "NotoSansCJK-Bold.ttc":
        0x1100 0x11FF, 0x2E80 0x33FF, 0x3400 0x4DBF, 0x4E00 0x9FFF, 0xA960 0xA97F, 0xAC00 0xD7FF,
        0xF900 0xFAFF, 0xFE30 0xFE4F, 0xFF00 0xFFEF, 0x1B000 0x1B16F, 0x1F200 0x1F2FF,
        0x20000 0x3FFFF;
    "NotoColorEmoji.ttf": ;
    "NotoSansSymbols-Regular.ttf": ;
    "NotoSansSymbols2-Regular.ttf": ;
    "NotoSansMath-Regular.ttf": ;
    "NotoSansArabic-Regular.ttf" "NotoSansArabic-Bold.ttf":
        0x0600 0x06FF, 0x0750 0x077F, 0x0870 0x08FF, 0xFB50 0xFDFF, 0xFE70 0xFEFE;
    "NotoSansHebrew-Regular.ttf" "NotoSansHebrew-Bold.ttf": 0x0590 0x05FF, 0xFB1D 0xFB4F;
    "NotoSansArmenian-Regular.ttf" "NotoSansArmenian-Bold.ttf": 0x0530 0x058F, 0xFB13 0xFB17;
    "NotoSansGeorgian-Regular.ttf" "NotoSansGeorgian-Bold.ttf":
        0x10A0 0x10FF, 0x1C90 0x1CBF, 0x2D00 0x2D2F;
    "NotoSansDevanagari-Regular.ttf" "NotoSansDevanagari-Bold.ttf":
        0x0900 0x097F, 0x1CD0 0x1CFF, 0xA8E0 0xA8FF;
    "NotoSansBengali-Regular.ttf" "NotoSansBengali-Bold.ttf": 0x0980 0x09FF;
    "NotoSansGurmukhi-Regular.ttf" "NotoSansGurmukhi-Bold.ttf": 0x0A00 0x0A7F;
    "NotoSansGujarati-Regular.ttf" "NotoSansGujarati-Bold.ttf": 0x0A80 0x0AFF;
    "NotoSansOriya-Regular.ttf" "NotoSansOriya-Bold.ttf": 0x0B00 0x0B7F;
    "NotoSansTamil-Regular.ttf" "NotoSansTamil-Bold.ttf": 0x0B80 0x0BFF;
    "NotoSansTelugu-Regular.ttf" "NotoSansTelugu-Bold.ttf": 0x0C00 0x0C7F;
    "NotoSansKannada-Regular.ttf" "NotoSansKannada-Bold.ttf": 0x0C80 0x0CFF;
    "NotoSansMalayalam-Regular.ttf" "NotoSansMalayalam-Bold.ttf": 0x0D00 0x0D7F;
    "NotoSansSinhala-Regular.ttf" "NotoSansSinhala-Bold.ttf": 0x0D80 0x0DFF;
    "NotoSansThai-Regular.ttf" "NotoSansThai-Bold.ttf": 0x0E00 0x0E7F;
    "NotoSansLao-Regular.ttf" "NotoSansLao-Bold.ttf": 0x0E80 0x0EFF;
    "NotoSerifTibetan-Regular.ttf" "NotoSerifTibetan-Bold.ttf": 0x0F00 0x0FFF;
    "NotoSansMyanmar-Regular.ttf" "NotoSansMyanmar-Bold.ttf":
        0x1000 0x109F, 0xA9E0 0xA9FF, 0xAA60 0xAA7F;
    "NotoSansKhmer-Regular.ttf" "NotoSansKhmer-Bold.ttf": 0x1780 0x17FF, 0x19E0 0x19FF;
    "NotoSansEthiopic-Regular.ttf" "NotoSansEthiopic-Bold.ttf":
        0x1200 0x139F, 0x2D80 0x2DDF, 0xAB00 0xAB2F;
    "NotoSansThaana-Regular.ttf" "NotoSansThaana-Bold.ttf": 0x0780 0x07BF;
    "NotoSansSyriac-Regular.ttf": 0x0700 0x074F, 0x0860 0x086F;
    "NotoSansNKo-Regular.ttf": 0x07C0 0x07FF;
    "NotoSansCherokee-Regular.ttf": 0x13A0 0x13FF, 0xAB70 0xABBF;
    "NotoSansCanadianAboriginal-Regular.ttf": 0x1400 0x167F, 0x18B0 0x18FF;
    "NotoSansMongolian-Regular.ttf": 0x1800 0x18AF;
    "NotoSansJavanese-Regular.ttf": 0xA980 0xA9DF;
    "NotoSansTifinagh-Regular.ttf": 0x2D30 0x2D7F;
    "NotoSansYi-Regular.ttf": 0xA000 0xA4CF;
    "NotoSansAdlam-Regular.ttf": 0x1E900 0x1E95F;
};

/// How a text is drawn. `rtl` says that the line as a whole runs from right to left.
#[derive(Debug, Clone, Copy)]
pub struct Look {
    pub size: f32,
    pub bold: bool,
    pub color: u32,
    pub rtl: bool,
}

/// The number of one font face, made of its design, its region and its weight (`Fonts::id`).
type FaceId = usize;
/// How many regions [`Han`] has.
const REGIONS: usize = 5;

/// One glyph of a line: its font, its number in that font, and where it stands, in ems.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Glyph {
    face: FaceId,
    id: u16,
    x: f32,
    y: f32,
}

/// A line that has been laid out.
#[derive(Debug, Default)]
struct Line {
    /// The glyphs, from left to right.
    glyphs: Vec<Glyph>,
    /// The width in ems.
    width: f32,
}

/// A glyph's pixels at one size. Its place is relative to where the glyph stands on the baseline.
struct Bitmap {
    /// How far the pixels begin to the right of that place, and below it; negative for left and
    /// above.
    left: i32,
    top: i32,
    /// The width of a row of pixels.
    w: usize,
    ink: Ink,
}

/// What a glyph is painted with.
enum Ink {
    /// For each pixel, how much of it the text's own colour covers.
    Coverage(Vec<u8>),
    /// A picture: for each pixel its colour, and how solid it is.
    Picture(Vec<(u32, u8)>),
}

/// What a laid-out line is kept under: its text, whether it is bold, and whether it runs from right
/// to left.
type LineKey = (String, bool, bool);
/// What a cut text is kept under: the text, its size and the width allowed (both as bits), whether
/// it is bold, and whether it was cut in the middle.
type CutKey = (String, u32, u32, bool, bool);
/// What a glyph's pixels are kept under: its font, its number, the size in sixteenths of a pixel,
/// and by how many quarters of a pixel it is moved to the right.
type BitmapKey = (FaceId, u16, u32, u8);

/// The fonts, and the results of earlier work with them. Used by one thread only.
pub struct Fonts {
    /// Where the font files are looked for.
    folders: Vec<PathBuf>,
    /// Each face by its number, once it was needed; `None` for one that could not be opened.
    faces: Vec<OnceCell<Option<rustybuzz::Face<'static>>>>,
    /// The window runs from right to left.
    rtl: bool,
    /// The region for Chinese characters, when the text itself does not tell.
    han: Han,
    lines: RefCell<HashMap<LineKey, Rc<Line>>>,
    cuts: RefCell<HashMap<CutKey, Rc<str>>>,
    bitmaps: RefCell<HashMap<BitmapKey, Option<Rc<Bitmap>>>>,
}

impl Fonts {
    /// Returns the fonts of the Space's image. `rtl` is the window's direction, `han` the region
    /// for Chinese characters.
    pub fn load(rtl: bool, han: Han) -> Self {
        Self::from_folders(FOLDERS.iter().map(PathBuf::from).collect(), rtl, han)
    }

    /// Returns the fonts in `folders`. Each is opened only when a character needs it.
    pub fn from_folders(folders: Vec<PathBuf>, rtl: bool, han: Han) -> Self {
        Fonts {
            folders,
            faces: (0..DESIGNS.len() * REGIONS * 2)
                .map(|_| OnceCell::new())
                .collect(),
            rtl,
            han,
            lines: RefCell::default(),
            cuts: RefCell::default(),
            bitmaps: RefCell::default(),
        }
    }

    /// Returns no fonts at all: layout works with estimated widths, and no text is drawn.
    pub fn none() -> Self {
        Self::from_folders(Vec::new(), false, Han::Simplified)
    }

    /// Returns whether there is a font to draw with.
    pub fn available(&self) -> bool {
        self.face(self.id(LATIN, self.han, false)).is_some()
    }

    /// Returns whether the window runs from right to left.
    pub fn rtl(&self) -> bool {
        self.rtl
    }

    /// Returns whether a name runs from right to left. Its first letter decides; without any
    /// letter, the window does.
    pub fn runs_rtl(&self, name: &str) -> bool {
        match unicode_bidi::get_base_direction(name) {
            unicode_bidi::Direction::Rtl => true,
            unicode_bidi::Direction::Ltr => false,
            unicode_bidi::Direction::Mixed => self.rtl,
        }
    }

    /// Returns the number of a face. Only the design for Chinese characters differs by region, and
    /// a design without a bold weight gives its regular one.
    fn id(&self, design: usize, han: Han, bold: bool) -> FaceId {
        let region = if design == CJK { han as usize } else { 0 };
        let bold = bold && DESIGNS[design].bold.is_some();
        (design * REGIONS + region) * 2 + usize::from(bold)
    }

    /// Returns a face, opening it the first time. A bold file that is missing is replaced by the
    /// regular one.
    fn face(&self, id: FaceId) -> Option<&rustybuzz::Face<'static>> {
        self.faces[id]
            .get_or_init(|| {
                // Take the number apart again: see `id`.
                let (at, bold) = (id / 2, id % 2 == 1);
                let design = &DESIGNS[at / REGIONS];
                let open = |file: &str| {
                    let path = self
                        .folders
                        .iter()
                        .map(|f| f.join(file))
                        .find(|p| p.is_file())?;
                    rustybuzz::Face::from_slice(mapped(&path)?, (at % REGIONS) as u32)
                };
                design
                    .bold
                    .filter(|_| bold)
                    .and_then(open)
                    .or_else(|| open(design.regular))
            })
            .as_ref()
    }

    /// Checks whether a font has a character.
    fn has(&self, id: FaceId, c: char) -> bool {
        self.face(id).is_some_and(|f| f.glyph_index(c).is_some())
    }

    /// Chooses the font for one grapheme cluster, which is what a reader takes for one character.
    /// `before` is the font of the cluster before it.
    fn choose(&self, cluster: &str, before: Option<FaceId>, han: Han, bold: bool) -> FaceId {
        let c = cluster.chars().next().unwrap_or(' ');
        let emoji = self.id(EMOJI, han, false);
        if wants_colour(cluster) && self.has(emoji, c) {
            return emoji;
        }
        // Spaces and punctuation keep the font of the word before them.
        if !c.is_alphanumeric() {
            if let Some(b) = before.filter(|b| *b != emoji && self.has(*b, c)) {
                return b;
            }
        }
        // The design whose script this is, then the others in turn.
        let own = DESIGNS
            .iter()
            .position(|d| {
                d.first_for
                    .iter()
                    .any(|(from, to)| (*from..=*to).contains(&(c as u32)))
            })
            .unwrap_or(LATIN);
        std::iter::once(own)
            .chain(THEN)
            .map(|d| self.id(d, han, bold))
            .find(|id| self.has(*id, c))
            // No font has it: DejaVu draws its box for a missing character.
            .unwrap_or(self.id(LATIN, han, bold))
    }

    /// Returns a line that has been laid out, from the results that are kept if it is there.
    fn line(&self, text: &str, bold: bool, rtl: bool) -> Rc<Line> {
        let key = (text.to_string(), bold, rtl);
        if let Some(l) = self.lines.borrow().get(&key) {
            return l.clone();
        }
        let line = Rc::new(self.lay_out(text, bold, rtl));
        let mut lines = self.lines.borrow_mut();
        if lines.len() >= MOST_LINES {
            lines.clear();
        }
        lines.insert(key, line.clone());
        line
    }

    /// Lays out a line: splits it by direction and by font, and shapes each part.
    fn lay_out(&self, text: &str, bold: bool, rtl: bool) -> Line {
        let mut line = Line::default();
        if !self.available() {
            // Without a font each character counts as a little over half an em.
            line.width = text.graphemes(true).count() as f32 * 0.56;
            return line;
        }
        // The region for Chinese characters, the line's own direction, and the runs of one
        // direction in it.
        let han = han_of(text).unwrap_or(self.han);
        let base = if rtl { Level::rtl() } else { Level::ltr() };
        let bidi = BidiInfo::new(text, Some(base));
        for p in &bidi.paragraphs {
            let (levels, runs) = bidi.visual_runs(p, p.range.clone());
            for run in runs {
                let back = levels[run.start].is_rtl();
                // Split the run where the font changes, in reading order.
                let mut parts: Vec<(FaceId, String)> = Vec::new();
                for cluster in text[run].graphemes(true) {
                    let face = self.choose(cluster, parts.last().map(|p| p.0), han, bold);
                    match parts.last_mut() {
                        Some((f, s)) if *f == face => s.push_str(cluster),
                        _ => parts.push((face, cluster.to_string())),
                    }
                }
                // A run from right to left is read from its right end, so its first part comes last
                // on the line.
                if back {
                    parts.reverse();
                }
                for (face, s) in parts {
                    self.shape(&mut line, face, &s, back);
                }
            }
        }
        line
    }

    /// Shapes `text`, which has one font and one direction, and adds its glyphs at the right end of
    /// `line`. `back` says that it runs from right to left.
    fn shape(&self, line: &mut Line, id: FaceId, text: &str, back: bool) {
        let Some(face) = self.face(id) else { return };
        let em = face.units_per_em() as f32;
        let mut buffer = UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.set_direction(if back {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        });
        buffer.guess_segment_properties();
        let shaped = rustybuzz::shape(face, &[], buffer);
        // The font's own units become ems.
        for (g, p) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
            line.glyphs.push(Glyph {
                face: id,
                id: g.glyph_id as u16,
                x: line.width + p.x_offset as f32 / em,
                y: p.y_offset as f32 / em,
            });
            line.width += p.x_advance as f32 / em;
        }
    }

    /// Returns the width of a text at `size`, in logical pixels.
    pub fn width(&self, text: &str, size: f32, bold: bool) -> f32 {
        self.line(text, bold, self.rtl).width * size
    }

    /// Returns roughly how high capital letters are, for centring a text in a box.
    pub fn cap_height(&self, size: f32) -> f32 {
        size * 0.72
    }

    /// Returns a glyph's pixels at the font size `em` in physical pixels, moved to the right by
    /// `quarter` quarters of a pixel. Returns `None` for a glyph without any, such as a space.
    fn bitmap(&self, id: FaceId, glyph: u16, em: f32, quarter: u8) -> Option<Rc<Bitmap>> {
        let key = (id, glyph, (em * 16.0) as u32, quarter);
        if let Some(b) = self.bitmaps.borrow().get(&key) {
            return b.clone();
        }
        let made = self.face(id).and_then(|face| {
            let glyph = GlyphId(glyph);
            if id / 2 / REGIONS == EMOJI {
                picture(face, glyph, em)
            } else {
                outline(face, glyph, em, f32::from(quarter) / 4.0)
            }
        });
        let made = made.map(Rc::new);
        let mut bitmaps = self.bitmaps.borrow_mut();
        if bitmaps.len() >= MOST_BITMAPS {
            bitmaps.clear();
        }
        bitmaps.insert(key, made.clone());
        made
    }

    /// Draws `text` with its baseline at `baseline` and its left end at `x`, in logical pixels.
    pub fn draw(&self, canvas: &mut Canvas, text: &str, x: f32, baseline: f32, look: Look) {
        let k = canvas.scale();
        let em = look.size * k;
        let line = self.line(text, look.bold, look.rtl);
        for g in &line.glyphs {
            // Glyphs stand at quarters of a pixel, which spaces them evenly.
            let px = x * k + g.x * em;
            let quarters = (px * 4.0).round() as i32;
            let (left, quarter) = (quarters.div_euclid(4), quarters.rem_euclid(4) as u8);
            let Some(b) = self.bitmap(g.face, g.id, em, quarter) else {
                continue;
            };
            let ox = left + b.left;
            let oy = (baseline * k - g.y * em).round() as i32 + b.top;
            let at = |i: usize| (ox + (i % b.w) as i32, oy + (i / b.w) as i32);
            match &b.ink {
                Ink::Coverage(all) => {
                    for (i, a) in all.iter().enumerate().filter(|(_, a)| **a != 0) {
                        let (x, y) = at(i);
                        canvas.blend_px(x, y, look.color, *a);
                    }
                }
                Ink::Picture(all) => {
                    for (i, (color, a)) in all.iter().enumerate().filter(|(_, p)| p.1 != 0) {
                        let (x, y) = at(i);
                        canvas.blend_px(x, y, *color, *a);
                    }
                }
            }
        }
    }

    /// Returns the text cut at its end, with "…", so that it fits in `max` logical pixels.
    pub fn ellipsize_end(&self, text: &str, size: f32, bold: bool, max: f32) -> Rc<str> {
        self.cut(text, size, bold, max, false)
    }

    /// Returns the text cut in its middle, with "…", so that it fits in `max` logical pixels. The
    /// beginning and the end of a name, with its extension, stay readable, as in Finder.
    pub fn ellipsize_middle(&self, text: &str, size: f32, bold: bool, max: f32) -> Rc<str> {
        self.cut(text, size, bold, max, true)
    }

    /// Cuts a text so that it fits. It is cut only between grapheme clusters, so an accent stays
    /// with its letter and an emoji stays whole. The result is empty when not even "…" fits.
    fn cut(&self, text: &str, size: f32, bold: bool, max: f32, middle: bool) -> Rc<str> {
        let key = (
            text.to_string(),
            size.to_bits(),
            max.to_bits(),
            bold,
            middle,
        );
        if let Some(s) = self.cuts.borrow().get(&key) {
            return s.clone();
        }
        let fits = |s: &str| self.width(s, size, bold) <= max;
        let made: String = if fits(text) {
            text.into()
        } else {
            let all: Vec<&str> = text.graphemes(true).collect();
            // The text with `k` clusters left of it.
            let keep = |k: usize| {
                let (front, back) = if middle {
                    (k.div_ceil(2), k / 2)
                } else {
                    (k, 0)
                };
                let mut s = all[..front].concat();
                s.push(ELLIPSIS);
                s.push_str(&all[all.len() - back..].concat());
                s
            };
            // Keep as many as fit.
            let k = largest(all.len().saturating_sub(1), |k| fits(&keep(k)));
            if k == 0 && !fits("…") {
                String::new()
            } else {
                keep(k)
            }
        };
        let made: Rc<str> = made.into();
        let mut cuts = self.cuts.borrow_mut();
        if cuts.len() >= MOST_CUTS {
            cuts.clear();
        }
        cuts.insert(key, made.clone());
        made
    }
}

/// Maps a font file into memory. It stays mapped until Files ends: few fonts are ever opened, and
/// each is needed until then.
fn mapped(path: &Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: the fonts of the image belong to root, and nothing changes them while the Space runs.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    Some(Box::leak(Box::new(map)))
}

/// Returns the region whose Chinese characters a text uses, when its other characters tell: kana is
/// Japanese, hangul is Korean.
fn han_of(text: &str) -> Option<Han> {
    text.chars().find_map(|c| match c as u32 {
        0x3041..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9D => Some(Han::Japanese),
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7FF => Some(Han::Korean),
        _ => None,
    })
}

/// Checks whether a cluster is to be drawn as an emoji: it is one by itself, or a variation
/// selector or a keycap asks for it. U+FE0E asks for plain text instead.
fn wants_colour(cluster: &str) -> bool {
    let c = cluster.chars().next().unwrap_or(' ') as u32;
    if cluster.contains('\u{fe0e}') {
        return false;
    }
    cluster.contains('\u{fe0f}')
        || cluster.contains('\u{20e3}')
        || matches!(c,
            0x1F004 | 0x1F0CF | 0x1F18E | 0x1F191..=0x1F19A | 0x1F1E6..=0x1F1FF | 0x1F201
            | 0x1F21A | 0x1F22F | 0x1F232..=0x1F236 | 0x1F238..=0x1F23A | 0x1F250 | 0x1F251
            | 0x1F300..=0x1F64F | 0x1F680..=0x1F6FF | 0x1F7E0..=0x1F7EB | 0x1F7F0
            | 0x1F90C..=0x1F9FF | 0x1FA70..=0x1FAFF
            | 0x231A | 0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD | 0x25FE | 0x2614
            | 0x2615 | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA | 0x26AB | 0x26BD
            | 0x26BE | 0x26C4 | 0x26C5 | 0x26CE | 0x26D4 | 0x26EA | 0x26F2 | 0x26F3 | 0x26F5
            | 0x26FA | 0x26FD | 0x2705 | 0x270A | 0x270B | 0x2728 | 0x274C | 0x274E
            | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B | 0x2B1C
            | 0x2B50 | 0x2B55)
}

/// A glyph's outline as it is read from the font, scaled to pixels and with y pointing down.
struct Outline {
    /// Pixels for each of the font's units.
    scale: f32,
    /// How far the outline is moved to the right, in pixels.
    shift: f32,
    /// Where the pen is.
    at: Point,
    /// Where the current contour began.
    start: Point,
    parts: Vec<Part>,
    /// The smallest and the largest coordinates seen.
    min: Point,
    max: Point,
}

/// One piece of an outline, with its points in order.
enum Part {
    Line(Point, Point),
    Quad(Point, Point, Point),
    Cubic(Point, Point, Point, Point),
}

impl Outline {
    /// Converts a point of the font to pixels, and widens the bounds to hold it.
    fn to(&mut self, x: f32, y: f32) -> Point {
        let p = point(x * self.scale + self.shift, -y * self.scale);
        self.min = point(self.min.x.min(p.x), self.min.y.min(p.y));
        self.max = point(self.max.x.max(p.x), self.max.y.max(p.y));
        p
    }
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.at = self.to(x, y);
        self.start = self.at;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.to(x, y);
        self.parts.push(Part::Line(self.at, p));
        self.at = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, p) = (self.to(x1, y1), self.to(x, y));
        self.parts.push(Part::Quad(self.at, a, p));
        self.at = p;
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, p) = (self.to(x1, y1), self.to(x2, y2), self.to(x, y));
        self.parts.push(Part::Cubic(self.at, a, b, p));
        self.at = p;
    }
    fn close(&mut self) {
        if self.at != self.start {
            self.parts.push(Part::Line(self.at, self.start));
            self.at = self.start;
        }
    }
}

/// Turns a glyph's outline into pixels, moved to the right by `shift` pixels. Returns `None` for a
/// glyph without an outline.
fn outline(face: &rustybuzz::Face, glyph: GlyphId, em: f32, shift: f32) -> Option<Bitmap> {
    let mut path = Outline {
        scale: em / face.units_per_em() as f32,
        shift,
        at: point(0.0, 0.0),
        start: point(0.0, 0.0),
        parts: Vec::new(),
        min: point(f32::MAX, f32::MAX),
        max: point(f32::MIN, f32::MIN),
    };
    face.outline_glyph(glyph, &mut path)?;
    if path.parts.is_empty() {
        return None;
    }
    // The whole pixels around the outline.
    let (left, top) = (path.min.x.floor(), path.min.y.floor());
    let (w, h) = (
        (path.max.x.ceil() - left) as usize,
        (path.max.y.ceil() - top) as usize,
    );
    // A real glyph is never this large. A broken outline draws nothing.
    let most = (em * 16.0) as usize + 16;
    if w == 0 || h == 0 || w > most || h > most {
        return None;
    }
    // Fill it, relative to its own top left corner.
    let mut r = Rasterizer::new(w, h);
    let p = |q: Point| point(q.x - left, q.y - top);
    for part in path.parts {
        match part {
            Part::Line(a, b) => r.draw_line(p(a), p(b)),
            Part::Quad(a, b, c) => r.draw_quad(p(a), p(b), p(c)),
            Part::Cubic(a, b, c, d) => r.draw_cubic(p(a), p(b), p(c), p(d)),
        }
    }
    let mut all = vec![0u8; w * h];
    r.for_each_pixel(|i, a| {
        if let Some(to) = all.get_mut(i) {
            *to = (a.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    });
    Some(Bitmap {
        left: left as i32,
        top: top as i32,
        w,
        ink: Ink::Coverage(all),
    })
}

/// Returns an emoji, which is a PNG in the font, scaled to the font size `em`.
fn picture(face: &rustybuzz::Face, glyph: GlyphId, em: f32) -> Option<Bitmap> {
    let image = face.glyph_raster_image(glyph, em.ceil() as u16)?;
    if image.format != RasterImageFormat::PNG {
        return None;
    }
    // Decode the picture.
    let mut decoder = png::Decoder::new(std::io::Cursor::new(image.data));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut data).ok()?;
    let (iw, ih) = (info.width as usize, info.height as usize);
    let samples = info.color_type.samples();
    // Returns a pixel's red, green, blue and opacity.
    let pixel = |x: usize, y: usize| -> [f32; 4] {
        let p = &data[y * info.line_size + x * samples..][..samples];
        let v = |i: usize| f32::from(p[i]);
        match samples {
            1 => [v(0), v(0), v(0), 255.0],
            2 => [v(0), v(0), v(0), v(1)],
            3 => [v(0), v(1), v(2), 255.0],
            _ => [v(0), v(1), v(2), v(3)],
        }
    };
    // Scale it to the text's size.
    let scale = em / f32::from(image.pixels_per_em.max(1));
    let size = |n: usize| ((n as f32 * scale).round() as usize).max(1);
    let (w, h) = (size(iw), size(ih));
    let mut all = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            // Each new pixel is the mean of the picture's pixels that it covers, weighted by how
            // solid they are.
            let span = |i: usize, n: usize, of: usize| {
                let from = i * of / n;
                from..((i + 1) * of).div_ceil(n).clamp(from + 1, of)
            };
            let (mut sum, mut n) = ([0.0f32; 4], 0.0);
            for sy in span(y, h, ih) {
                for sx in span(x, w, iw) {
                    let p = pixel(sx, sy);
                    for i in 0..3 {
                        sum[i] += p[i] * p[3];
                    }
                    sum[3] += p[3];
                    n += 1.0;
                }
            }
            let c = |i: usize| (sum[i] / sum[3].max(1.0)).round() as u32;
            all.push((c(0) << 16 | c(1) << 8 | c(2), (sum[3] / n).round() as u8));
        }
    }
    Some(Bitmap {
        left: (f32::from(image.x) * scale).round() as i32,
        top: (-(f32::from(image.y) + ih as f32) * scale).round() as i32,
        w,
        ink: Ink::Picture(all),
    })
}

/// Returns the largest `k` in `0..=n` for which `fits(k)`, by halving the range. If one `k` fits,
/// every smaller one must; 0 is taken to fit.
fn largest(n: usize, fits: impl Fn(usize) -> bool) -> usize {
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

#[cfg(test)]
#[path = "text_tests.rs"]
pub(crate) mod tests;
