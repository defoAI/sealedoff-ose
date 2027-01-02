// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Makes good and bad Space files for tests: a bad one for each way in which a Space file can be
//! wrong.
//!
//! After something is broken, the file is put together again: hashed, marked and sealed. So the
//! rule under test is the first one that the file breaks. A bad name in a marked card, for example,
//! still has a mark that fits.
//!
//! How it works:
//! 1. [`good`] and [`all`] start from the card they are given, or from [`fixture`].
//! 2. A function for each area (the file, the card, the mark, the lock, the packed files) adds its
//!    bad files, each with the code that it must be refused with.
//!
//! Where it fits:
//! - `tests/corpus.rs` compares these files with the kept set. `scripts/ci.sh` runs that test, and
//!   the developer's CLI (`crates/cli/src/file.rs`) adds each file to a real engine.
//! - It is built only with the feature `breaks`, which neither the app nor the maker's tool has.

use crate::card::{
    Card, Maker, Open, Part, PartKind, ProgramOpen, Programs, Question, QuestionKind, Window,
    FORMAT, NEWEST,
};
use crate::code::Code;
use crate::container::{Head, CARD, FILES, FIRST_LINE, MARK, PROGRAMS, STARTUP};
use crate::hex;
use crate::mark::{HandOver, Mark, SecretKey};
use crate::seal::{Cost, Keys, Sealer, PIECE, SALT};
use crate::testing::{deflated, entry, second_form, stream, Noise};
use sha2::{Digest, Sha256};
use std::io::Write;

/// The key that marks every Space file here. It protects nothing, since anyone can read its secret
/// half on this line. `scripts/engine-app.sh` refuses to release an app that contains it.
pub const TEST_KEY_SEED: [u8; 32] = *b"SealedOff TEST maker key - no 1!";
/// A second test key, for marks that must not fit and for hand-overs.
pub const OTHER_TEST_KEY_SEED: [u8; 32] = *b"SealedOff TEST maker key - no 2!";
/// The website that the test keys stand for. Nobody can own a name that ends in `.test`.
pub const TEST_WEBSITE: &str = "maker.sealedoff.test";
/// The password of every locked Space file here.
pub const PASSWORD: &str = "test password for Space files";
/// The salt of the locked files. It is fixed, so that the files are the same each time.
const SALT_BYTES: [u8; SALT] = *b"TEST salt: fixed";

/// At which point a bad Space file is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// When it is read on the Mac, before anything of it is shown.
    Read,
    /// When it is unpacked in a VM. The Mac never opens what is packed.
    Unpack,
}

/// One bad Space file, and how it must be refused.
#[derive(Debug, Clone)]
pub struct Bad {
    /// What is wrong with it, which is also its name in the kept set.
    pub name: &'static str,
    /// The whole file.
    pub bytes: Vec<u8>,
    /// The code it is refused with.
    pub code: Code,
    /// At which point it is refused.
    pub stage: Stage,
    /// Whether it is locked with [`PASSWORD`].
    pub locked: bool,
}

/// The pieces of a Space file as bytes, whether they are right or not.
#[derive(Clone)]
struct Raw {
    card: Vec<u8>,
    mark: Option<Vec<u8>>,
    parts: Vec<(u8, Vec<u8>)>,
    /// Bytes that follow the last part.
    tail: Vec<u8>,
}

impl Raw {
    /// Puts the parts one after another, as in the body of a Space file.
    fn body(&self) -> Vec<u8> {
        let mut b = Vec::new();
        let mut put = |kind: u8, bytes: &[u8]| {
            b.push(kind);
            b.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            b.extend_from_slice(bytes);
        };
        put(CARD, &self.card);
        if let Some(m) = &self.mark {
            put(MARK, m);
        }
        for (kind, bytes) in &self.parts {
            put(*kind, bytes);
        }
        b.extend_from_slice(&self.tail);
        b
    }

    /// Returns the whole file without a lock, in format 1.
    fn clear(&self) -> Vec<u8> {
        self.clear_as(FORMAT)
    }

    /// Returns the whole file without a lock, with `format` in its head.
    fn clear_as(&self, format: u16) -> Vec<u8> {
        [Head::clear(format).bytes, self.body()].concat()
    }

    /// Returns the whole file, locked with `keys`, in format 1.
    fn locked(&self, keys: &Keys) -> Vec<u8> {
        self.locked_as(FORMAT, keys)
    }

    /// Returns the whole file, locked with `keys`, with `format` in its head.
    fn locked_as(&self, format: u16, keys: &Keys) -> Vec<u8> {
        let head = Head::locked(format, Cost::Standard, SALT_BYTES, keys.check);
        let mut s = Sealer::new(head.bytes.clone(), keys, &head.bytes);
        s.write_all(&self.body()).expect("memory");
        s.finish().expect("memory")
    }
}

/// Returns the test key.
fn key() -> SecretKey {
    SecretKey::from_seed(&TEST_KEY_SEED)
}

/// Makes a packed folder.
fn folder(path: &[u8]) -> Vec<u8> {
    entry(1, 0o755, path, None)
}

/// Makes a packed file.
fn file(path: &[u8], data: &[u8]) -> Vec<u8> {
    entry(2, 0o644, path, Some(data))
}

/// Makes a packed link.
fn link(path: &[u8], to: &[u8]) -> Vec<u8> {
    entry(3, 0o777, path, Some(to))
}

/// Makes the card's entry for a part, with the size and hash of `bytes`.
fn part(kind: PartKind, bytes: &[u8], entries: u64, unpacked: u64) -> Part {
    Part {
        kind,
        size: bytes.len() as u64,
        sha256: hex(&Sha256::digest(bytes)),
        entries,
        bytes: unpacked,
    }
}

/// Packs the files that the good Space files carry: a note, a folder, a link, and enough bytes to
/// fill `pieces` sealed pieces. Returns the part, its number of entries, and its size unpacked.
fn good_files(pieces: usize) -> (Vec<u8>, u64, u64) {
    // Bytes that can't be made smaller, the same each time.
    let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
    let length = if pieces == 0 { 2048 } else { pieces * PIECE };
    let filler: Vec<u8> = (0..length).map(|_| (noise.next() >> 24) as u8).collect();
    let s = stream(&[
        folder(b"Documents"),
        file(
            b"Documents/welcome.txt",
            b"A file that came in a Space file.\n",
        ),
        file(b"Documents/filler.bin", &filler),
        link(b"welcome", b"Documents/welcome.txt"),
    ]);
    (deflated(&s), 4, 34 + filler.len() as u64 + 21)
}

fn good_programs() -> (Vec<u8>, u64, u64) {
    let s = stream(&[
        folder(b"bin"),
        entry(2, 0o755, b"bin/hello", Some(b"#!/bin/sh\necho hello\n")),
        entry(2, 0o755, b"bin/first-start", Some(b"#!/bin/sh\nexit 0\n")),
    ]);
    (deflated(&s), 3, 21 + 17)
}

/// Returns `card` as the test maker's, with the test website and nothing that needs the internet.
fn base(card: &Card) -> Card {
    let mut c = card.clone();
    c.maker = Some(Maker {
        website: TEST_WEBSITE.into(),
    });
    c.programs = None;
    c.startup = None;
    c.updates = None;
    c.parts.clear();
    c
}

/// Returns the card with a files part. `pieces` is how many sealed pieces its files fill when it is
/// locked; 0 makes a small part.
fn with_files(card: &Card, pieces: usize) -> (Card, Vec<(u8, Vec<u8>)>) {
    let mut c = base(card);
    let (bytes, entries, unpacked) = good_files(pieces);
    c.parts = vec![part(PartKind::Files, &bytes, entries, unpacked)];
    (c, vec![(FILES, bytes)])
}

/// Returns the card with a programs part.
fn with_programs(card: &Card) -> (Card, Vec<(u8, Vec<u8>)>) {
    let (mut c, mut parts) = with_files(card, 0);
    let (bytes, entries, unpacked) = good_programs();
    c.parts
        .insert(0, part(PartKind::Programs, &bytes, entries, unpacked));
    c.programs = Some(Programs {
        first_start: Some("bin/first-start".into()),
        open: vec![ProgramOpen {
            name: "Hello".into(),
            run: "bin/hello".into(),
            icon: None,
            terminal: true,
        }],
        ..Default::default()
    });
    parts.insert(0, (PROGRAMS, bytes));
    (c, parts)
}

fn marked(card: &Card, parts: Vec<(u8, Vec<u8>)>) -> Raw {
    let bytes = card.to_bytes();
    Raw {
        mark: Some(key().mark(&bytes, card.format).to_bytes()),
        card: bytes,
        parts,
        tail: Vec::new(),
    }
}

fn unmarked(card: &Card, parts: Vec<(u8, Vec<u8>)>) -> Raw {
    Raw {
        card: card.to_bytes(),
        mark: None,
        parts,
        tail: Vec::new(),
    }
}

/// Returns the card from which the kept set is made. Nothing in it needs the internet or a build,
/// so that a Space made from it starts on any Mac that has the Space image.
pub fn fixture() -> Card {
    Card {
        format: FORMAT,
        contract: crate::card::CONTRACT,
        id: "test.sealedoff.fixture".into(),
        version: "1.0.0".into(),
        name: "Fixture".into(),
        about: Some("A Space file for the tests.".into()),
        color: Some("violet".into()),
        symbol: Some("flask".into()),
        maker: None,
        base: crate::card::BASE.into(),
        needs: crate::card::FIRST_SEALEDOFF.into(),
        apps: crate::card::Apps {
            template: "empty".into(),
            packages: vec![],
            kits: vec![],
        },
        open: vec![],
        programs: None,
        startup: None,
        asks: crate::card::Asks {
            internet: crate::card::Internet::None,
            ..Default::default()
        },
        questions: vec![],
        start: None,
        updates: None,
        lang: Default::default(),
        parts: vec![],
    }
}

/// Makes the good Space files of this format: the name of each, its bytes, and whether it is
/// locked. Every later SealedOff must still add them.
pub fn good(card: &Card) -> Vec<(&'static str, Vec<u8>, bool)> {
    let keys = Keys::derive(PASSWORD, &SALT_BYTES, Cost::Standard);
    let (big_card, big) = with_files(card, 3);
    let (files_card, files) = with_files(card, 0);
    let (programs_card, programs) = with_programs(card);
    let mut plain = base(card);
    plain.maker = None;
    // A mark with a hand-over from an old key.
    let (old, new) = (SecretKey::from_seed(&OTHER_TEST_KEY_SEED), key());
    let mut handed = marked(&base(card), vec![]);
    let mut m = Mark::read(handed.mark.as_ref().expect("marked")).expect("ours");
    m.hand_overs = vec![old.hand_over(&card.id, &new.public())];
    handed.mark = Some(m.to_bytes());
    vec![
        ("card-only", unmarked(&plain, vec![]).clear(), false),
        ("marked", marked(&base(card), vec![]).clear(), false),
        ("marked-handed-on", handed.clear(), false),
        (
            "with-files",
            marked(&files_card, files.clone()).clear(),
            false,
        ),
        (
            "with-files-unmarked",
            unmarked(
                &{
                    let mut c = files_card.clone();
                    c.maker = None;
                    c
                },
                files.clone(),
            )
            .clear(),
            false,
        ),
        (
            "with-programs",
            marked(&programs_card, programs).clear(),
            false,
        ),
        (
            "locked-card-only",
            marked(&base(card), vec![]).locked(&keys),
            true,
        ),
        (
            "locked-with-files",
            marked(&big_card, big).locked(&keys),
            true,
        ),
    ]
}

/// What the bad Space files are made from.
struct Stock {
    card: Card,
    /// A good Space file with files in it: its card, its parts, its pieces, and all its bytes.
    files_card: Card,
    files: Vec<(u8, Vec<u8>)>,
    good: Raw,
    whole: Vec<u8>,
    /// The keys that [`PASSWORD`] gives.
    keys: Keys,
}

/// Makes a bad Space file that is not locked and is refused when it is read.
fn read(name: &'static str, bytes: Vec<u8>, code: Code) -> Bad {
    Bad {
        name,
        bytes,
        code,
        stage: Stage::Read,
        locked: false,
    }
}

/// Makes every bad Space file from `card`, which must be a good one.
pub fn all(card: &Card) -> Vec<Bad> {
    let (files_card, files) = with_files(card, 0);
    let good = marked(&files_card, files.clone());
    let from = Stock {
        card: card.clone(),
        whole: good.clear(),
        keys: Keys::derive(PASSWORD, &SALT_BYTES, Cost::Standard),
        files_card,
        files,
        good,
    };
    let mut out = Vec::new();
    the_file_itself(&from, &mut out);
    card_as_text(&from, &mut out);
    card_as_fields(&from, &mut out);
    without_a_mark(&from, &mut out);
    the_mark(&from, &mut out);
    locked_files(&from, &mut out);
    what_is_packed(&from, &mut out);
    out
}

/// Packs a small start-up script with its names. Returns the part, its entries and its size unpacked.
fn good_startup() -> (Vec<u8>, u64, u64) {
    let run = b"#!/bin/sh\necho ready\n";
    let names = b"files.sealedoff.test\n";
    let s = stream(&[file(b"names", names), entry(2, 0o755, b"run", Some(run))]);
    (deflated(&s), 2, (run.len() + names.len()) as u64)
}

/// Returns the card with a start-up script, and with files too if `files` says so. It is of format 2.
fn with_startup(card: &Card, files: bool) -> (Card, Vec<(u8, Vec<u8>)>) {
    let (mut c, mut parts) = match files {
        true => with_files(card, 0),
        false => (base(card), vec![]),
    };
    let (bytes, entries, unpacked) = good_startup();
    c.parts
        .insert(0, part(PartKind::Startup, &bytes, entries, unpacked));
    c.startup = Some(crate::card::Startup {
        names: vec!["files.sealedoff.test".into()],
    });
    c.needs = crate::card::FIRST_WITH_STARTUP.into();
    c.format = c.format_needed();
    parts.insert(0, (STARTUP, bytes));
    (c, parts)
}

/// Makes the good Space files of format 2, which are those with a start-up script: see [`good`].
pub fn good_2(card: &Card) -> Vec<(&'static str, Vec<u8>, bool)> {
    let keys = Keys::derive(PASSWORD, &SALT_BYTES, Cost::Standard);
    let (alone, script) = with_startup(card, false);
    let (both, parts) = with_startup(card, true);
    let nobodys = Card {
        maker: None,
        ..alone
    };
    vec![
        (
            "startup-unmarked",
            unmarked(&nobodys, script).clear_as(NEWEST),
            false,
        ),
        (
            "startup-with-files",
            marked(&both, parts.clone()).clear_as(NEWEST),
            false,
        ),
        (
            "startup-locked",
            marked(&both, parts).locked_as(NEWEST, &keys),
            true,
        ),
    ]
}

/// Makes every kind of bad Space file of format 2: see [`all`].
pub fn all_2(card: &Card) -> Vec<Bad> {
    let (good, parts) = with_startup(card, true);
    let mut out = Vec::new();
    let mut add = |name, bytes, code| out.push(read(name, bytes, code));
    let whole = marked(&good, parts.clone()).clear_as(NEWEST);
    let mut newer = whole.clone();
    newer[FIRST_LINE.len() + 4] = NEWEST as u8 + 1;
    add("startup-format-newer", newer, Code::NewerFormat);
    // The head says one format and the card the other.
    add(
        "startup-head-of-format-1",
        marked(&good, parts.clone()).clear(),
        Code::NewerFormat,
    );
    {
        let (mut c, p) = with_files(card, 0);
        c.format = NEWEST;
        let bytes = marked(&c, p).clear_as(NEWEST);
        add("startup-format-2-for-nothing", bytes, Code::NewerFormat);
    }
    {
        let mut r = marked(&good, parts.clone());
        r.parts.swap(0, 1);
        let bytes = r.clear_as(NEWEST);
        add("startup-after-the-files", bytes, Code::PartsOutOfOrder);
    }
    let mut card_case = |name, change: &dyn Fn(&mut Card), code| {
        let mut c = good.clone();
        change(&mut c);
        let kinds: Vec<PartKind> = c.parts.iter().map(|p| p.kind).collect();
        let kept = parts.iter().zip(&good.parts);
        let kept = kept.filter(|(_, p)| kinds.contains(&p.kind));
        let kept = kept.map(|(b, _)| b.clone()).collect();
        add(name, marked(&c, kept).clear_as(NEWEST), code);
    };
    let named = |c: &mut Card, names: &[&str]| {
        c.startup.as_mut().expect("it has one").names =
            names.iter().map(|n| n.to_string()).collect()
    };
    card_case(
        "startup-the-card-says-nothing",
        &|c| c.startup = None,
        Code::Startup,
    );
    card_case(
        "startup-not-there",
        &|c| c.parts.retain(|p| p.kind != PartKind::Startup),
        Code::Startup,
    );
    card_case(
        "startup-name-not-a-website",
        &|c| named(c, &["localhost"]),
        Code::Startup,
    );
    card_case(
        "startup-name-an-ending",
        &|c| named(c, &["co.uk"]),
        Code::Startup,
    );
    card_case(
        "startup-name-twice",
        &|c| named(c, &["a.sealedoff.test", "a.sealedoff.test"]),
        Code::Startup,
    );
    card_case(
        "startup-name-it-asks-to-reach",
        &|c| {
            c.asks.internet = crate::card::Internet::Listed;
            c.asks.websites = vec!["sealedoff.test".into()];
        },
        Code::Startup,
    );
    card_case(
        "startup-too-many-names",
        &|c| {
            let many: Vec<String> = (0..17).map(|i| format!("n{i}.sealedoff.test")).collect();
            named(c, &many.iter().map(String::as_str).collect::<Vec<_>>())
        },
        Code::Startup,
    );
    card_case(
        "startup-in-a-space-that-erases",
        &|c| {
            c.parts.retain(|p| p.kind != PartKind::Files);
            c.asks.erase_each_time = true;
        },
        Code::AsksConflict,
    );
    card_case(
        "startup-too-large",
        &|c| c.parts[0].bytes = PartKind::Startup.max_bytes() + 1,
        Code::TooBig,
    );
    card_case(
        "startup-too-many-entries",
        &|c| c.parts[0].entries = PartKind::Startup.max_entries() + 1,
        Code::TooMany,
    );
    // What is wrong inside the part is found only where it is unpacked, in the Space.
    for (name, entries, count, bytes, code) in [
        (
            "startup-packed-link",
            vec![link(b"run", b"/bin/sh")],
            1,
            7,
            Code::NotPlain,
        ),
        (
            "startup-packed-climbs-out",
            vec![file(b"../run", b"x")],
            1,
            1,
            Code::PathClimbs,
        ),
    ] {
        let packed = deflated(&stream(&entries));
        let mut c = good.clone();
        c.parts = vec![part(PartKind::Startup, &packed, count, bytes)];
        out.push(Bad {
            name,
            bytes: marked(&c, vec![(STARTUP, packed)]).clear_as(NEWEST),
            code,
            stage: Stage::Unpack,
            locked: false,
        });
    }
    out
}

/// Makes a question of this kind.
fn ask(id: &str, kind: QuestionKind) -> Question {
    Question {
        id: id.into(),
        kind,
        label: "Your answer".into(),
        help: None,
        default: None,
        choices: vec![],
        optional: false,
    }
}

/// Adds files that are cut short, are put together wrongly, or are no Space files.
fn the_file_itself(from: &Stock, out: &mut Vec<Bad>) {
    let Stock {
        card,
        files,
        good,
        whole,
        ..
    } = from;
    let head = FIRST_LINE.len() + 7;
    let card_len = good.card.len();
    let mut add = |name, bytes, code| out.push(read(name, bytes, code));
    // Files that end too early, at different places.
    add("cut-in-first-line", whole[..40].to_vec(), Code::CutOff);
    add("cut-in-head", whole[..head - 2].to_vec(), Code::CutOff);
    add(
        "cut-in-card",
        whole[..head + 9 + card_len / 2].to_vec(),
        Code::CutOff,
    );
    add(
        "cut-before-files",
        whole[..whole.len() - files[0].1.len() - 9].to_vec(),
        Code::CutOff,
    );
    add(
        "cut-in-files",
        whole[..whole.len() - 1000].to_vec(),
        Code::CutOff,
    );
    add(
        "cut-last-byte",
        whole[..whole.len() - 1].to_vec(),
        Code::CutOff,
    );
    // Files that are no Space file, or of an unknown kind.
    add("empty", Vec::new(), Code::NotASpaceFile);
    add(
        "a-zip-renamed",
        b"PK\x03\x04\x14\x00\x00\x00\x08\x00 not a Space file at all".to_vec(),
        Code::NotASpaceFile,
    );
    add(
        "first-line-changed",
        {
            let mut b = whole.clone();
            b[0] = b's';
            b
        },
        Code::NotASpaceFile,
    );
    add(
        "format-newer",
        {
            let mut b = whole.clone();
            b[FIRST_LINE.len() + 4] = 2;
            b
        },
        Code::NewerFormat,
    );
    add(
        "lock-kind-unknown",
        {
            let mut b = whole.clone();
            b[FIRST_LINE.len() + 6] = 9;
            b
        },
        Code::Cost,
    );
    add(
        "files-twice",
        {
            let mut r = good.clone();
            r.parts.push(files[0].clone());
            r.clear()
        },
        Code::PartsOutOfOrder,
    );
    add(
        "bytes-after-the-end",
        {
            let mut r = good.clone();
            r.tail = b"\0and then some more".to_vec();
            r.clear()
        },
        Code::PartsOutOfOrder,
    );
    add(
        "two-cards",
        {
            let mut r = good.clone();
            r.parts.insert(0, (CARD, good.card.clone()));
            r.clear()
        },
        Code::PartsOutOfOrder,
    );
    add(
        "mark-after-files",
        {
            let mut r = good.clone();
            r.parts.push((MARK, good.mark.clone().expect("marked")));
            r.clear()
        },
        Code::PartsOutOfOrder,
    );
    add(
        "no-card-first",
        {
            let mut b = whole.clone();
            b[head] = FILES;
            b
        },
        Code::PartsOutOfOrder,
    );
    add(
        "part-of-a-later-format",
        {
            let mut r = good.clone();
            r.parts.push((5, b"a licence".to_vec()));
            r.clear()
        },
        Code::PartUnknown,
    );
    add(
        "files-one-bit-changed",
        {
            let mut b = whole.clone();
            let n = b.len();
            b[n - 500] ^= 1;
            b
        },
        Code::PartDiffers,
    );
    add(
        "files-shorter-than-promised",
        {
            let mut r = good.clone();
            r.parts[0].1.truncate(files[0].1.len() - 10);
            r.clear()
        },
        Code::PartDiffers,
    );
    add(
        "card-length-enormous",
        {
            let mut b = whole.clone();
            b[head + 1..head + 9].copy_from_slice(&u64::MAX.to_le_bytes());
            b
        },
        Code::TooBig,
    );
    {
        let (pc, pp) = with_programs(card);
        let mut r = marked(&pc, pp);
        r.parts.swap(0, 1);
        add("files-before-programs", r.clear(), Code::PartsOutOfOrder);
    }
}

/// Adds files whose card was changed as text and then marked again.
fn card_as_text(from: &Stock, out: &mut Vec<Bad>) {
    let Stock {
        card,
        files_card,
        files,
        good,
        ..
    } = from;
    let mut add = |name, bytes, code| out.push(read(name, bytes, code));
    let text = String::from_utf8(good.card.clone()).expect("a card is text");
    let as_text = |t: String| {
        let bytes = t.into_bytes();
        Raw {
            mark: Some(key().mark(&bytes, FORMAT).to_bytes()),
            card: bytes,
            parts: files.clone(),
            tail: Vec::new(),
        }
        .clear()
    };
    add(
        "card-field-unknown",
        as_text(text.replacen("\"contract\":", "\"runs_on_the_mac\":true,\"contract\":", 1)),
        Code::CardField,
    );
    add(
        "card-field-twice",
        as_text(text.replacen("\"contract\":1,", "\"contract\":1,\"contract\":1,", 1)),
        Code::CardNotRead,
    );
    add(
        "card-spaced-out",
        as_text(text.replacen("{\"format\":1,", "{ \"format\": 1,", 1)),
        Code::CardNotRead,
    );
    add(
        "card-name-a-number",
        as_text(text.replacen(
            &format!(
                "\"name\":{}",
                serde_json::to_string(&card.name).expect("text")
            ),
            "\"name\":5",
            1,
        )),
        Code::CardField,
    );
    add(
        "card-not-json",
        as_text("{\"format\":1,".into()),
        Code::CardNotRead,
    );
    add(
        "card-nested-deep",
        as_text(format!("{}1{}", "[".repeat(4000), "]".repeat(4000))),
        Code::CardNotRead,
    );
    add(
        "card-format-other",
        as_text(text.replacen("{\"format\":1,", "{\"format\":2,", 1)),
        Code::NewerFormat,
    );
    for (name, from, to) in [
        (
            "asks-copying-out-allow",
            "\"copying_out\":\"ask\"",
            "\"copying_out\":\"allow\"",
        ),
        (
            "asks-files-allow",
            "\"files\":\"ask\"",
            "\"files\":\"allow\"",
        ),
        (
            "asks-microphone",
            "\"airgapped\":false",
            "\"airgapped\":false,\"microphone\":\"allow\"",
        ),
        (
            "asks-keep-running",
            "\"airgapped\":false",
            "\"airgapped\":false,\"keep_running\":true",
        ),
        (
            "asks-without-asking",
            "\"airgapped\":false",
            "\"airgapped\":false,\"without_asking\":true",
        ),
        (
            "asks-devices",
            "\"airgapped\":false",
            "\"airgapped\":false,\"devices\":[\"keys\"]",
        ),
        (
            "asks-shared-folder",
            "\"airgapped\":false",
            "\"airgapped\":false,\"shared_folder\":\"/Users\"",
        ),
        (
            "asks-own-password",
            "\"unlock\":\"touch-id-once\"",
            "\"unlock\":\"own-password\"",
        ),
        (
            "asks-relay",
            "\"connection\":\"normal\"",
            "\"connection\":\"relay\"",
        ),
    ] {
        // The card used here asks for the least of everything.
        let mut c = files_card.clone();
        c.asks = Default::default();
        let t = String::from_utf8(c.to_bytes()).expect("text");
        assert!(t.contains(from), "{name}");
        add(name, as_text(t.replacen(from, to, 1)), Code::AsksOutside);
    }
}

/// Adds files whose card has a wrong value in a field and was then marked again.
fn card_as_fields(from: &Stock, out: &mut Vec<Bad>) {
    let Stock {
        files_card, files, ..
    } = from;
    let mut add = |name, bytes, code| out.push(read(name, bytes, code));
    let mut card_case = |name: &'static str, change: &dyn Fn(&mut Card), code: Code| {
        let mut c = files_card.clone();
        change(&mut c);
        add(name, marked(&c, files.clone()).clear(), code);
    };
    let listed = |c: &mut Card, site: &str| {
        c.asks.internet = crate::card::Internet::Listed;
        c.asks.websites = vec![site.into()];
        c.open.clear();
    };
    card_case(
        "website-one-part",
        &|c| listed(c, "localhost"),
        Code::Website,
    );
    card_case(
        "website-a-whole-ending",
        &|c| listed(c, "co.uk"),
        Code::Website,
    );
    card_case(
        "website-punycode",
        &|c| listed(c, "xn--80ak6aa92e.com"),
        Code::Website,
    );
    card_case(
        "website-look-alike",
        &|c| listed(c, "аpple.com"),
        Code::Website,
    );
    card_case(
        "website-with-a-port",
        &|c| listed(c, "acme.example:8443"),
        Code::Website,
    );
    card_case(
        "website-an-address",
        &|c| listed(c, "192.168.1.1"),
        Code::Website,
    );
    card_case(
        "website-capitals",
        &|c| listed(c, "Acme.example"),
        Code::Website,
    );
    card_case(
        "websites-without-listed",
        &|c| {
            c.asks.internet = crate::card::Internet::Any;
            c.asks.websites = vec!["acme.example".into()];
            c.open.clear()
        },
        Code::AsksConflict,
    );
    card_case(
        "airgapped-and-online",
        &|c| {
            c.asks = Default::default();
            c.asks.airgapped = true;
            c.open.clear()
        },
        Code::AsksConflict,
    );
    card_case(
        "name-hidden-characters",
        &|c| c.name = "Acme\u{200B} Terminal".into(),
        Code::Words,
    );
    card_case(
        "name-turned-around",
        &|c| c.name = "Acme \u{202E}lanimreT".into(),
        Code::Words,
    );
    card_case(
        "name-one-of-ours",
        &|c| c.name = "Vault".into(),
        Code::Words,
    );
    card_case(
        "name-that-looks-like-one-of-ours",
        &|c| c.name = "V\u{430}ult".into(),
        Code::Words,
    );
    card_case(
        "name-sealedoff",
        &|c| c.name = "SealedOff Update".into(),
        Code::Words,
    );
    card_case(
        "name-for-a-terminal",
        &|c| c.name = "Acme\u{1b}[2J".into(),
        Code::Words,
    );
    card_case(
        "name-two-lines",
        &|c| c.name = "Acme\nMade by SealedOff".into(),
        Code::Words,
    );
    card_case("name-too-long", &|c| c.name = "A".repeat(41), Code::Words);
    card_case(
        "about-a-link",
        &|c| c.about = Some("Get the real one at https://acme.example".into()),
        Code::Words,
    );
    card_case(
        "id-not-an-id",
        &|c| c.id = "Acme Terminal".into(),
        Code::BadId,
    );
    card_case(
        "version-not-a-version",
        &|c| c.version = "latest".into(),
        Code::BadVersion,
    );
    card_case(
        "needs-not-a-version",
        &|c| c.needs = "0.1.0".into(),
        Code::BadVersion,
    );
    card_case("colour-red", &|c| c.color = Some("red".into()), Code::Look);
    card_case(
        "symbol-the-key",
        &|c| c.symbol = Some("key".into()),
        Code::Look,
    );
    card_case(
        "template-an-appliance",
        &|c| c.apps.template = "tor-gateway".into(),
        Code::Template,
    );
    card_case(
        "package-an-option",
        &|c| c.apps.packages = vec!["--allow-untrusted".into()],
        Code::Package,
    );
    card_case(
        "package-with-a-version",
        &|c| c.apps.packages = vec!["firefox=1.0-r0".into()],
        Code::Package,
    );
    card_case(
        "packages-too-many",
        &|c| c.apps.packages = (0..25).map(|i| format!("pkg{i}")).collect(),
        Code::Package,
    );
    card_case(
        "kit-not-an-id",
        &|c| c.apps.kits = vec!["../dev".into()],
        Code::Kit,
    );
    card_case("contract-newer", &|c| c.contract = 2, Code::Contract);
    card_case(
        "base-another",
        &|c| c.base = "alpine-9.99".into(),
        Code::Contract,
    );
    card_case(
        "project-not-one",
        &|c| {
            c.start = Some(crate::card::Start {
                github: Some("owner/name; rm -rf ~".into()),
            })
        },
        Code::Project,
    );
    card_case(
        "question-id-twice",
        &|c| c.questions = vec![ask("a", QuestionKind::Text), ask("a", QuestionKind::Text)],
        Code::Question,
    );
    card_case(
        "question-too-many",
        &|c| {
            c.questions = (0..13)
                .map(|i| ask(&format!("q{i}"), QuestionKind::Text))
                .collect()
        },
        Code::Question,
    );
    card_case(
        "question-choice-without-choices",
        &|c| c.questions = vec![ask("a", QuestionKind::Choice)],
        Code::Question,
    );
    card_case(
        "question-secret-with-a-default",
        &|c| {
            let mut q = ask("a", QuestionKind::Secret);
            q.default = Some("hunter2".into());
            c.questions = vec![q]
        },
        Code::Question,
    );
    card_case(
        "question-label-hidden",
        &|c| {
            let mut q = ask("a", QuestionKind::Text);
            q.label = "Your Mac\u{2019}s password\u{200B}".into();
            c.questions = vec![q]
        },
        Code::Words,
    );
    let opens = |c: &mut Card, app: &str, address: Option<&str>| {
        c.asks = Default::default();
        c.open = vec![Open {
            app: app.into(),
            address: address.map(str::to_string),
            window: Window::Tabs,
        }];
    };
    card_case("open-names-nothing", &|c| opens(c, "", None), Code::Entry);
    card_case(
        "open-a-command-line",
        &|c| opens(c, "firefox --private-window", None),
        Code::Entry,
    );
    card_case(
        "open-not-https",
        &|c| opens(c, "firefox", Some("http://acme.example/")),
        Code::Entry,
    );
    card_case(
        "open-a-file-address",
        &|c| opens(c, "firefox", Some("file:///etc/passwd")),
        Code::Entry,
    );
    card_case(
        "open-with-a-login",
        &|c| opens(c, "firefox", Some("https://user:pw@acme.example/")),
        Code::Entry,
    );
    card_case(
        "open-answer-not-asked",
        &|c| opens(c, "firefox", Some("https://{server}/")),
        Code::Entry,
    );
    card_case(
        "open-outside-its-list",
        &|c| {
            opens(c, "firefox", Some("https://other.example/"));
            c.asks.internet = crate::card::Internet::Listed;
            c.asks.websites = vec!["acme.example".into()]
        },
        Code::AsksConflict,
    );
    card_case(
        "programs-named-and-not-there",
        &|c| c.programs = Some(Programs::default()),
        Code::Programs,
    );
    card_case(
        "parts-promised-twice",
        &|c| {
            let p = c.parts[0].clone();
            c.parts.push(p)
        },
        Code::PartsList,
    );
    card_case(
        "parts-hash-not-a-hash",
        &|c| c.parts[0].sha256 = "Z".repeat(64),
        Code::PartsList,
    );
    card_case(
        "language-words-ours",
        &|c| {
            c.lang.insert(
                "de".into(),
                crate::card::Language {
                    name: Some("Tresor von SealedOff".into()),
                    ..Default::default()
                },
            );
        },
        Code::Language,
    );
    card_case(
        "updates-not-an-address",
        &|c| {
            c.updates = Some(crate::card::Updates {
                address: "https://{server}/new".into(),
            })
        },
        Code::Entry,
    );
}

/// Adds files that have no mark, although something in them needs one.
fn without_a_mark(from: &Stock, out: &mut Vec<Bad>) {
    let Stock { card, .. } = from;
    let mut add = |name, bytes, code| out.push(read(name, bytes, code));
    {
        let mut c = base(card);
        c.maker = None;
        c.questions = vec![ask("token", QuestionKind::Secret)];
        add(
            "secret-asked-without-a-mark",
            unmarked(&c, vec![]).clear(),
            Code::NeedsMark,
        );
        let (pc, pp) = with_programs(card);
        add(
            "programs-without-a-mark",
            unmarked(&pc, pp).clear(),
            Code::NeedsMark,
        );
    }
}

/// Adds files whose mark is wrong.
fn the_mark(from: &Stock, out: &mut Vec<Bad>) {
    let Stock {
        files_card,
        good,
        whole,
        ..
    } = from;
    let mut add = |name, bytes, code| out.push(read(name, bytes, code));
    let other = SecretKey::from_seed(&OTHER_TEST_KEY_SEED);
    let with_mark = |m: Vec<u8>| {
        let mut r = good.clone();
        r.mark = Some(m);
        r.clear()
    };
    let ours = Mark::read(good.mark.as_ref().expect("marked")).expect("ours");
    {
        // The card was changed after it was marked, in a way that leaves every hash right.
        let at = whole
            .windows(9)
            .position(|w| w == b"\"version\"")
            .expect("a card has a version");
        let mut b = whole.clone();
        let digit = b[at..]
            .iter()
            .position(|x| x.is_ascii_digit())
            .expect("a number")
            + at;
        b[digit] = if b[digit] == b'9' { b'8' } else { b[digit] + 1 };
        add("card-changed-after-the-mark", b, Code::MarkBroken);
    }
    add(
        "mark-by-another-key",
        with_mark(
            Mark {
                key: other.public(),
                ..ours.clone()
            }
            .to_bytes(),
        ),
        Code::MarkBroken,
    );
    add(
        "mark-over-another-card",
        with_mark(key().mark(b"another card", FORMAT).to_bytes()),
        Code::MarkBroken,
    );
    add(
        "mark-for-another-format",
        with_mark(key().mark(&good.card, FORMAT + 1).to_bytes()),
        Code::MarkBroken,
    );
    {
        let mut m = ours.clone();
        second_form(&mut m.signature);
        add(
            "mark-in-a-second-form",
            with_mark(m.to_bytes()),
            Code::MarkBroken,
        );
    }
    add(
        "mark-key-of-small-order",
        with_mark(
            Mark {
                key: crate::mark::Key({
                    let mut k = [0u8; 32];
                    k[0] = 1;
                    k
                }),
                signature: {
                    let mut s = [0u8; 64];
                    s[0] = 1;
                    s
                },
                hand_overs: vec![],
            }
            .to_bytes(),
        ),
        Code::MarkBroken,
    );
    add(
        "mark-not-as-written",
        with_mark([b" ".as_slice(), &ours.to_bytes()].concat()),
        Code::MarkNotRead,
    );
    add(
        "mark-rubbish",
        with_mark(b"{\"key\":1}".to_vec()),
        Code::MarkNotRead,
    );
    add(
        "mark-too-big",
        with_mark(vec![b' '; 5000]),
        Code::MarkNotRead,
    );
    {
        let forged = key().hand_over(&files_card.id, &key().public());
        let m = Mark {
            hand_overs: vec![HandOver {
                key: other.public(),
                signature: forged.signature,
            }],
            ..ours.clone()
        };
        add(
            "hand-over-not-the-old-keys-own",
            with_mark(m.to_bytes()),
            Code::HandOver,
        );
        let m = Mark {
            hand_overs: vec![other.hand_over("example.another.space", &key().public())],
            ..ours.clone()
        };
        add(
            "hand-over-for-another-space-file",
            with_mark(m.to_bytes()),
            Code::HandOver,
        );
        let m = Mark {
            hand_overs: vec![key().hand_over(&files_card.id, &key().public())],
            ..ours.clone()
        };
        add(
            "hand-over-to-itself",
            with_mark(m.to_bytes()),
            Code::HandOver,
        );
    }
}

/// Adds files whose lock is damaged or changed.
fn locked_files(from: &Stock, out: &mut Vec<Bad>) {
    let Stock { card, keys, .. } = from;
    let (big_card, big) = with_files(card, 3);
    let big = marked(&big_card, big);
    let sealed = big.locked(keys);
    let lock_head = FIRST_LINE.len() + 8 + SALT + 32;
    let piece = PIECE + 16;
    let mut locked = |name: &'static str, bytes: Vec<u8>, code: Code| {
        out.push(Bad {
            name,
            bytes,
            code,
            stage: Stage::Read,
            locked: true,
        })
    };
    assert!(
        sealed.len() > lock_head + 2 * piece,
        "a locked file here has several pieces"
    );
    locked(
        "locked-cost-not-on-the-list",
        {
            let mut b = sealed.clone();
            b[FIRST_LINE.len() + 7] = 3;
            b
        },
        Code::Cost,
    );
    locked(
        "locked-cost-none",
        {
            let mut b = sealed.clone();
            b[FIRST_LINE.len() + 7] = 0;
            b
        },
        Code::Cost,
    );
    locked(
        "locked-pieces-swapped",
        {
            let mut b = sealed.clone();
            let (x, y) = b[lock_head..].split_at_mut(piece);
            x.swap_with_slice(&mut y[..piece]);
            b
        },
        Code::SealBroken,
    );
    locked(
        "locked-piece-twice",
        {
            let mut b = sealed.clone();
            let first = b[lock_head..lock_head + piece].to_vec();
            b.splice(lock_head..lock_head, first);
            b
        },
        Code::SealBroken,
    );
    locked(
        "locked-cut-at-a-seam",
        sealed[..lock_head + piece].to_vec(),
        Code::CutOff,
    );
    locked(
        "locked-cut-inside-a-piece",
        sealed[..lock_head + piece + 100].to_vec(),
        Code::SealBroken,
    );
    locked(
        "locked-one-bit-changed",
        {
            let mut b = sealed.clone();
            let n = b.len();
            b[n - 40] ^= 1;
            b
        },
        Code::SealBroken,
    );
    {
        // A piece from another Space file that is locked with the same password. It has another
        // salt, and so another key, and it is bound to another head.
        let other_salt = *b"TEST salt: other";
        let other_keys = Keys::derive(PASSWORD, &other_salt, Cost::Standard);
        let other_head = Head::locked(FORMAT, Cost::Standard, other_salt, other_keys.check);
        let mut s = Sealer::new(Vec::new(), &other_keys, &other_head.bytes);
        s.write_all(&big.body()).expect("memory");
        let theirs = s.finish().expect("memory");
        let mut b = sealed.clone();
        b[lock_head..lock_head + piece].copy_from_slice(&theirs[..piece]);
        locked("locked-piece-from-another-file", b, Code::SealBroken);
    }
}

/// Adds files whose packed content is wrong. Such a file is complete and marked, and only the VM
/// finds the mistake.
fn what_is_packed(from: &Stock, out: &mut Vec<Bad>) {
    let Stock { card, .. } = from;
    let mut packed = |name: &'static str,
                      kind: PartKind,
                      entries: &[Vec<u8>],
                      count: u64,
                      bytes: u64,
                      code: Code| {
        let part_bytes = deflated(&stream(entries));
        let mut c = base(card);
        c.parts = vec![part(kind, &part_bytes, count, bytes)];
        let byte = if kind == PartKind::Programs {
            c.programs = Some(Programs::default());
            PROGRAMS
        } else {
            FILES
        };
        out.push(Bad {
            name,
            bytes: marked(&c, vec![(byte, part_bytes)]).clear(),
            code,
            stage: Stage::Unpack,
            locked: false,
        })
    };
    let f = PartKind::Files;
    packed(
        "packed-climbs-out",
        f,
        &[file(b"../../outside", b"x")],
        1,
        1,
        Code::PathClimbs,
    );
    packed(
        "packed-from-the-root",
        f,
        &[file(b"/etc/profile.d/x.sh", b"x")],
        1,
        1,
        Code::PathClimbs,
    );
    packed(
        "packed-climbs-inside",
        f,
        &[folder(b"a"), file(b"a/../../x", b"x")],
        2,
        1,
        Code::PathClimbs,
    );
    packed(
        "packed-a-link-then-through-it",
        f,
        &[link(b"out", b"/etc"), file(b"out/planted", b"x")],
        2,
        5,
        Code::Twice,
    );
    packed(
        "packed-a-link-then-over-it",
        f,
        &[link(b"v", b"/etc/passwd"), file(b"v", b"x")],
        2,
        12,
        Code::Twice,
    );
    packed(
        "packed-the-same-path-twice",
        f,
        &[file(b"a", b"1"), file(b"a", b"2")],
        2,
        2,
        Code::Twice,
    );
    packed(
        "packed-the-same-folder-twice",
        f,
        &[folder(b"a"), folder(b"a")],
        2,
        0,
        Code::Twice,
    );
    packed(
        "packed-inside-no-folder",
        f,
        &[file(b"no/such/folder/x", b"x")],
        1,
        1,
        Code::Twice,
    );
    packed(
        "packed-more-entries-than-promised",
        f,
        &[file(b"a", b"1"), file(b"b", b"2")],
        1,
        2,
        Code::TooMany,
    );
    packed(
        "packed-fewer-entries-than-promised",
        f,
        &[file(b"a", b"1")],
        5,
        1,
        Code::TooMany,
    );
    packed(
        "packed-more-bytes-than-promised",
        f,
        &[file(b"a", b"12345678")],
        1,
        4,
        Code::TooMuch,
    );
    packed(
        "packed-a-thousand-files-past-the-promise",
        f,
        &(0..1100u32)
            .map(|i| file(format!("f{i}").as_bytes(), b""))
            .collect::<Vec<_>>(),
        100,
        0,
        Code::TooMany,
    );
    packed(
        "packed-a-name-that-is-not-text",
        f,
        &[file(b"a\xff\xfe", b"x")],
        1,
        1,
        Code::NameNotText,
    );
    packed(
        "packed-a-name-for-a-terminal",
        f,
        &[file(b"a\x1b]0;owned\x07", b"x")],
        1,
        1,
        Code::NameNotText,
    );
    packed(
        "packed-too-deep",
        f,
        &[file(["d"; 70].join("/").as_bytes(), b"x")],
        1,
        1,
        Code::TooDeep,
    );
    packed(
        "packed-a-kind-unknown",
        f,
        &[entry(7, 0o644, b"device", Some(b"x"))],
        1,
        1,
        Code::Packed,
    );
    packed(
        "packed-setuid",
        f,
        &[entry(2, 0o4755, b"su", Some(b"x"))],
        1,
        1,
        Code::Packed,
    );
    packed(
        "packed-a-link-to-nothing",
        f,
        &[link(b"l", b"")],
        1,
        0,
        Code::TooDeep,
    );
    packed(
        "packed-a-link-among-programs",
        PartKind::Programs,
        &[link(b"sh", b"/bin/sh")],
        1,
        7,
        Code::NotPlain,
    );
    {
        // A file that claims to be larger than the rest of the stream.
        let mut lying = entry(2, 0o644, b"a", None);
        lying.extend_from_slice(&4096u64.to_le_bytes());
        lying.extend_from_slice(b"short");
        packed(
            "packed-a-file-shorter-than-it-says",
            f,
            &[lying],
            1,
            4096,
            Code::Packed,
        );
        // Zeros that inflate to far more than the card promises.
        let mut zeros = entry(2, 0o644, b"zeros", None);
        zeros.extend_from_slice(&(64u64 << 20).to_le_bytes());
        zeros.extend_from_slice(&vec![0u8; 64 << 20]);
        packed(
            "packed-built-to-fill-the-disk",
            f,
            &[zeros],
            1,
            4096,
            Code::TooMuch,
        );
    }
    {
        // A stream without an end, and one with bytes after its end.
        let mut c = base(card);
        let mut no_end = stream(&[file(b"a", b"x")]);
        no_end.pop();
        let bytes = deflated(&no_end);
        c.parts = vec![part(f, &bytes, 1, 1)];
        out.push(Bad {
            name: "packed-without-an-end",
            bytes: marked(&c, vec![(FILES, bytes)]).clear(),
            code: Code::Packed,
            stage: Stage::Unpack,
            locked: false,
        });
        let mut after = stream(&[file(b"a", b"x")]);
        after.extend_from_slice(b"and more");
        let bytes = deflated(&after);
        c.parts = vec![part(f, &bytes, 1, 1)];
        out.push(Bad {
            name: "packed-bytes-after-the-end",
            bytes: marked(&c, vec![(FILES, bytes)]).clear(),
            code: Code::Packed,
            stage: Stage::Unpack,
            locked: false,
        });
        let bytes = b"not deflate at all \xff\xff\xff\xff".to_vec();
        c.parts = vec![part(f, &bytes, 1, 1)];
        out.push(Bad {
            name: "packed-not-packed",
            bytes: marked(&c, vec![(FILES, bytes)]).clear(),
            code: Code::Packed,
            stage: Stage::Unpack,
            locked: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::tests::card;
    use crate::container::{open, Session};
    use std::io::Cursor;

    /// Unpacks every part of a Space file and returns the code of the first refusal.
    fn unpack_code(bytes: &[u8]) -> Option<Code> {
        let mut parts: Vec<(PartKind, Vec<u8>)> = Vec::new();
        let session = Session::begin(&mut Cursor::new(bytes), None).ok()?;
        let opened = session
            .read(&mut Cursor::new(bytes), |kind, b| {
                match parts.last_mut() {
                    Some((k, v)) if *k == kind => v.extend_from_slice(b),
                    _ => parts.push((kind, b.to_vec())),
                }
                Ok(())
            })
            .ok()?;
        for (kind, bytes) in parts {
            let dir = tempfile::tempdir().unwrap();
            let part = opened.card.part(kind).unwrap();
            if let Err(r) = crate::archive::unpack_into(
                &bytes[..],
                part,
                dir.path(),
                crate::archive::Unpack {
                    owner: None,
                    over: false,
                },
            ) {
                return Some(r.code);
            }
        }
        None
    }

    #[test]
    fn every_good_space_file_is_added_whole() {
        for (name, bytes, locked) in good(&card()) {
            let o = open(&mut Cursor::new(&bytes), locked.then_some(PASSWORD))
                .unwrap_or_else(|r| panic!("{name}: {r}"));
            assert!(o.card.check(o.mark.is_some()).is_empty(), "{name}");
            if !locked {
                assert_eq!(unpack_code(&bytes), None, "{name}");
            }
        }
    }

    #[test]
    fn every_bad_space_file_breaks_its_own_rule_first() {
        let all = all(&card());
        let mut names = std::collections::BTreeSet::new();
        for bad in &all {
            assert!(names.insert(bad.name), "{} twice", bad.name);
            let read = open(&mut Cursor::new(&bad.bytes), bad.locked.then_some(PASSWORD));
            match bad.stage {
                Stage::Read => {
                    assert_eq!(read.err().map(|r| r.code), Some(bad.code), "{}", bad.name)
                }
                Stage::Unpack => {
                    // The Mac finds nothing wrong, since it never opens what is packed.
                    assert!(read.is_ok(), "{}: {:?}", bad.name, read.err());
                    assert_eq!(unpack_code(&bad.bytes), Some(bad.code), "{}", bad.name);
                }
            }
        }
        assert!(all.len() >= 120, "{} bad Space files", all.len());
        // Every sentence that the app can show about a file belongs to one of these bad files.
        use crate::code::Said;
        let said: std::collections::HashSet<Said> = all.iter().map(|b| b.code.said()).collect();
        for s in [
            Said::NotOne,
            Said::Incomplete,
            Said::Damaged,
            Said::Newer,
            Said::NotMadeProperly,
            Said::Asks,
            Said::Changed,
        ] {
            assert!(said.contains(&s), "{s:?}");
        }
    }

    #[test]
    fn the_test_keys_say_what_they_are() {
        assert!(std::str::from_utf8(&TEST_KEY_SEED)
            .unwrap()
            .contains("TEST"));
        assert!(std::str::from_utf8(&OTHER_TEST_KEY_SEED)
            .unwrap()
            .contains("TEST"));
        assert!(TEST_WEBSITE.ends_with(".test"));
    }
}
