// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! The reasons to refuse a Space file: a code for each rule, the same in the app and in every tool.
//!
//! A code never changes its meaning. Several codes share one sentence, a [`Said`]: a user needs to
//! know what to do next, and a maker needs to know which rule was broken.
//!
//! Where it fits:
//! - Every other file here returns a [`Refusal`]. The app shows the sentence of its code in the
//!   user's language; the maker's tool prints the code, the part and the place, and explains a code
//!   with `sealedoff explain`.
//! - docs/space-file-format.md lists the codes.

use serde::Serialize;

/// The sentence that the user reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Said {
    /// The file is not a Space file.
    NotOne,
    /// A part of the Space file is missing.
    Incomplete,
    /// The Space file was damaged on its way.
    Damaged,
    /// The Space file needs a newer SealedOff.
    Newer,
    /// The Space file breaks a rule of the format.
    NotMadeProperly,
    /// The Space file asks for something that none may ask for.
    Asks,
    /// The Space file was changed after its maker marked it.
    Changed,
    /// The Space file is locked, and no password was given.
    Password,
    /// The password is wrong.
    WrongPassword,
    /// The Space file names an app or a kit that is not available.
    NeedsApp,
    /// The disk has too little room.
    NoRoom,
    /// SealedOff's own records have to be checked first.
    NotTrusted,
    /// The Space file could not be read to its end.
    Ended,
    /// SealedOff's terms have to be agreed first.
    Terms,
    /// This Space can't be saved as a Space file.
    NotThisSpace,
}

impl Said {
    /// Returns the key of the sentence in `words/en.js`.
    pub fn key(self) -> &'static str {
        match self {
            Said::NotOne => "file.refused.notOne",
            Said::Incomplete => "file.refused.incomplete",
            Said::Damaged => "file.refused.damaged",
            Said::Newer => "file.refused.newer",
            Said::NotMadeProperly => "file.refused.notMadeProperly",
            Said::Asks => "file.refused.asks",
            Said::Changed => "file.refused.changed",
            Said::Password => "file.refused.password",
            Said::WrongPassword => "file.refused.wrongPassword",
            Said::NeedsApp => "file.refused.needsApp",
            Said::NoRoom => "file.refused.noRoom",
            Said::NotTrusted => "file.refused.notTrusted",
            Said::Ended => "file.refused.ended",
            Said::Terms => "file.refused.terms",
            Said::NotThisSpace => "file.refused.notThisSpace",
        }
    }

    /// Returns the sentence in English, as in `words/en.js`; a test checks that the two
    /// agree.
    pub fn english(self) -> &'static str {
        match self {
            Said::NotOne => "This is not a Space file.",
            Said::Incomplete => "This Space file is incomplete. Download it or ask for it again.",
            Said::Damaged => "This Space file is damaged. Download it or ask for it again.",
            Said::Newer => "This Space file was made for a newer SealedOff. Get the newest SealedOff, then open it again.",
            Said::NotMadeProperly => "This Space file was not made properly. Ask whoever made it for a new one.",
            Said::Asks => "This Space file asks for something a Space file may not. Ask whoever made it for a new one.",
            Said::Changed => "This Space file was changed after its maker made it. Don’t use it; ask its maker for it again.",
            Said::Password => "This Space file is locked with a password. Type the Space file’s own password.",
            Said::WrongPassword => "That is not this Space file’s password. Ask whoever sent it.",
            Said::NeedsApp => "This Space file needs an app this SealedOff cannot get. Ask whoever made it for a newer Space file.",
            Said::NoRoom => "Your Mac’s disk has too little room for this Space file. Make room, then open it again.",
            Said::NotTrusted => "SealedOff’s records need checking first. Open SealedOff, then open the Space file again.",
            Said::Ended => "SealedOff could not finish reading this Space file. Open it again.",
            Said::Terms => "Agree to SealedOff’s terms first, then open the Space file again.",
            Said::NotThisSpace => "This Space can’t be saved as a Space file that way.",
        }
    }
}

/// Makes [`Code`] and its functions from the table below. Each row has a name, the code, the
/// sentence, the rule, and what a maker can do about it.
macro_rules! codes {
    ($( $name:ident = $code:literal, $said:ident, $rule:literal, $todo:literal; )*) => {
        /// Every rule a Space file can break.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Code { $( #[doc = $rule] $name, )* }

        impl Code {
            /// Every code, in the order of the table.
            pub const ALL: &'static [Code] = &[ $( Code::$name, )* ];

            /// Returns the code as a maker looks it up, such as `SF-104`.
            pub fn as_str(self) -> &'static str {
                match self { $( Code::$name => $code, )* }
            }

            /// Returns the sentence that the app shows.
            pub fn said(self) -> Said {
                match self { $( Code::$name => Said::$said, )* }
            }

            /// Returns the rule in one sentence.
            pub fn rule(self) -> &'static str {
                match self { $( Code::$name => $rule, )* }
            }

            /// Returns what a maker can do about it.
            pub fn to_do(self) -> &'static str {
                match self { $( Code::$name => $todo, )* }
            }

            /// Reads a code in upper or lower case.
            pub fn parse(s: &str) -> Option<Code> {
                let s = s.trim().to_ascii_uppercase();
                Code::ALL.iter().copied().find(|c| c.as_str() == s)
            }
        }
    };
}

codes! {
    // ---- the container
    NotASpaceFile = "SF-101", NotOne,
        "A Space file begins with its first line of text and the letters SOSF.",
        "Make it with `sealedoff pack`. A renamed archive or disk image is not a Space file.";
    CutOff = "SF-102", Incomplete,
        "A Space file ends exactly where its last part ends.",
        "The file was cut short on its way. Copy or download it again.";
    NewerFormat = "SF-103", Newer,
        "This SealedOff reads Space files of formats 1 and 2. The head and the card name the same one.",
        "The file was made by a newer tool. Update SealedOff, or pack it with a tool of this format.";
    PartDiffers = "SF-104", Damaged,
        "Every part is as long as the card says and has the hash the card names.",
        "The file was changed or damaged after it was packed. Pack it again; never edit a packed file.";
    PartUnknown = "SF-105", Newer,
        "A Space file holds only parts this SealedOff understands; none is ever skipped.",
        "The file holds a part from a newer format. Update SealedOff.";
    TooBig = "SF-106", NotMadeProperly,
        "A card is at most 64 KiB, the maker's programs 512 MiB, a start-up script 16 MiB, a Space's files 8 GiB.",
        "Make the part smaller. Large data belongs on a server the Space reaches, not in the file.";
    NotAFile = "SF-107", NotOne,
        "A Space file is one ordinary file.",
        "A folder, a link or a pipe was given. Give the packed file.";
    PartsOutOfOrder = "SF-108", Damaged,
        "The card comes first, then the mark, the programs, the start-up script, the files: each once, in that order, and nothing after.",
        "Pack it again with `sealedoff pack`; parts cannot be added or moved by hand.";
    // ---- the card
    CardNotRead = "SF-201", NotMadeProperly,
        "The card is JSON in the one form the tool writes: no field twice, none unknown, nothing between.",
        "Write the card with `sealedoff pack`; it is not edited by hand.";
    CardField = "SF-202", NotMadeProperly,
        "Every field of the card is one this format knows, of the kind it should be.",
        "Check the field named against `sealedoff schema`.";
    CardBounds = "SF-203", NotMadeProperly,
        "Every text and every list in a card has a length it may not pass.",
        "Shorten what is named. The bounds are in `sealedoff schema`.";
    Words = "SF-204", NotMadeProperly,
        "A Space file's words are plain text: no hidden or direction-changing characters, no line breaks, no links, never SealedOff's own names.",
        "Retype the text named, without pasting it from a formatted source, and leave SealedOff's names out.";
    BadId = "SF-205", NotMadeProperly,
        "An id is 3 to 64 of a-z, 0-9, dot and hyphen, and begins and ends with a letter or a digit.",
        "Choose an id like example.acme.terminal and keep it for good.";
    BadVersion = "SF-206", NotMadeProperly,
        "A version is three numbers with dots, as 1.2.0, optionally with a pre-release as 1.2.0-rc.1.",
        "Write the version that way.";
    Look = "SF-207", NotMadeProperly,
        "A colour is one of seven (red is Incognito's) and a symbol one of sixteen (the key and the laptop are SealedOff's).",
        "Choose from the list `sealedoff schema` gives.";
    Website = "SF-208", NotMadeProperly,
        "A website's name has two parts or more, is not a whole ending such as com or co.uk, is plain lower-case ASCII without xn--, and has no port.",
        "Name the site itself, as api.acme.example.";
    AsksOutside = "SF-209", Asks,
        "A Space file asks only from the one list: internet, websites, connection, airgapped, copying-out, files, erase-each-time, unlock.",
        "Take the request out. What is not on the list is the person's to turn on afterwards.";
    AsksConflict = "SF-210", NotMadeProperly,
        "What a Space file asks for fits together: websites only with internet = \"listed\", airgapped only with no internet.",
        "Make the requests agree.";
    Package = "SF-211", NotMadeProperly,
        "An app is an Alpine package's name; a Space file names at most 24.",
        "Use the package's name as `apk search` prints it, without a version.";
    Kit = "SF-212", NotMadeProperly,
        "A kit is named by its id in SealedOff's list; a Space file names at most 8.",
        "Use an id from SealedOff's kits, such as dev.";
    Template = "SF-213", NotMadeProperly,
        "A Space file starts from one of SealedOff's stock templates: everyday, browser, developer, empty or passwords.",
        "Name one of those and list further packages under apps.";
    Question = "SF-214", NotMadeProperly,
        "A question has an id of its own, a kind (text, choice, yes-no, website, secret) and a label; a choice has 2 to 12 choices; a Space file asks at most 12.",
        "Fix the question named.";
    Entry = "SF-215", NotMadeProperly,
        "What opens names an app and, if it has an address, one that begins https:// and is made of fixed text and website answers.",
        "Fix the entry named.";
    Programs = "SF-216", NotMadeProperly,
        "A card that names programs comes with the programs, and every program it names is a file among them.",
        "Check the paths under [programs] against the folder programs/.";
    NeedsMark = "SF-217", NotMadeProperly,
        "Only a marked Space file brings programs or asks a secret.",
        "Sign it: `sealedoff key new`, then `sealedoff sign`.";
    Contract = "SF-218", Newer,
        "This SealedOff runs programs under contract 1, on the base alpine-3.24.",
        "Update SealedOff, or build for this contract.";
    Language = "SF-219", NotMadeProperly,
        "Words in another language are under a language tag such as de or pt-BR, and follow the rules of the words they stand for.",
        "Fix the language section named.";
    PartsList = "SF-220", NotMadeProperly,
        "The card lists its parts: programs, the start-up script, files, each once and in that order, with its size, hash, entries and bytes.",
        "Pack it again with `sealedoff pack`.";
    Project = "SF-221", NotMadeProperly,
        "A GitHub project is owner/name in GitHub's own characters.",
        "Write it as owner/name.";
    // No longer used: a card that needs a newer SealedOff is refused as SF-103. The code is kept so
    // that it never gets another meaning.
    Needs = "SF-222", Newer,
        "A Space file says the oldest SealedOff that can add it; this SealedOff is older.",
        "Update SealedOff, which says SF-103 for this itself.";
    Startup = "SF-223", NotMadeProperly,
        "A start-up script comes with what the card says of it: at most 16 websites' names, each once, none that the Space file asks to reach. It has a file `run` that can be run.",
        "Look at startup/names and startup/run, then `sealedoff check`.";
    // ---- the seal and the mark
    PasswordNeeded = "SF-301", Password,
        "A locked Space file opens only with its own password.",
        "Give the password (a prompt, standard input or --password-fd; never an argument).";
    WrongPassword = "SF-302", WrongPassword,
        "The password must be the one the Space file was locked with.",
        "Ask whoever locked it. A forgotten password cannot be recovered.";
    Cost = "SF-303", NotMadeProperly,
        "A password's cost is one of a short list of named costs.",
        "Lock it with `sealedoff pack --password`; other costs are refused so that no file can make a Mac work for an hour.";
    SealBroken = "SF-304", Damaged,
        "Every piece of a locked Space file is whole, in its place, and from this file.",
        "The file was changed or damaged after it was locked. Get it again.";
    MarkBroken = "SF-311", Changed,
        "A mark fits the card it was made over and the key it names.",
        "The card was changed after signing, or signed with another key. Sign the packed file again.";
    MarkNotRead = "SF-312", Damaged,
        "A mark is a key, a signature and at most 8 hand-overs, in the form the tool writes.",
        "Sign it with `sealedoff sign`.";
    HandOver = "SF-313", Changed,
        "A key that takes over from another carries the old key's own statement saying so.",
        "Make the hand-over with `sealedoff key rotate` using the old key.";
    // ---- what is packed
    Packed = "SF-401", Damaged,
        "Packed files are a stream the tool writes: a known beginning, whole entries, an end.",
        "Pack it again with `sealedoff pack`.";
    PathClimbs = "SF-402", NotMadeProperly,
        "A packed path stays inside its folder: not absolute, no `..`, no empty part.",
        "Take the entry out.";
    NotPlain = "SF-403", NotMadeProperly,
        "Packed files are plain files and folders (and links, among a Space's files): no devices, no pipes, no sockets. A maker's programs and a start-up script have no links either.",
        "Take what is named out of the folder, or put a plain file in its place.";
    TooMany = "SF-404", NotMadeProperly,
        "Packed files are as many as the card says, and no more than the format allows.",
        "Pack fewer files, or pack again so the card and the files agree.";
    TooMuch = "SF-405", NotMadeProperly,
        "Packed files are as large as each entry says and as the card says in all.",
        "Pack it again; a packed file is never edited.";
    TooDeep = "SF-406", NotMadeProperly,
        "A packed path is at most 1024 bytes, each part at most 255, 64 folders deep.",
        "Shorten the path named.";
    Twice = "SF-407", NotMadeProperly,
        "Each packed path is there once, inside folders that came before it, and never through a link.",
        "Pack it again with `sealedoff pack`.";
    NameNotText = "SF-408", NotMadeProperly,
        "A packed file's name is text (UTF-8) without control characters.",
        "Rename the file.";
    // ---- on this Mac
    NoSuchApp = "SF-501", NeedsApp,
        "Every app a Space file names is one this SealedOff can get.",
        "A package was renamed or removed in Alpine. Name the package of the base this SealedOff builds.";
    NoSuchKit = "SF-502", NeedsApp,
        "Every kit a Space file names is in this SealedOff's list.",
        "Update SealedOff, or name a kit it has.";
    NoRoomHere = "SF-503", NoRoom,
        "Adding a Space file needs room for the file's size, its files unpacked and a build.",
        "Free the room named.";
    RecordsNotTrusted = "SF-504", NotTrusted,
        "No Space file is added while SealedOff's own records are not trusted.",
        "Open SealedOff and let it check its records.";
    ReaderEnded = "SF-505", Ended,
        "A Space file is read to its end, and what is made of it is written to its end.",
        "The disk or the connection gave an error, not the file. Try again; if it happens again, copy the file to another disk.";
    FileChanged = "SF-506", Ended,
        "A Space file stays the same from its first check to the end of adding it.",
        "Something replaced the file while it was being added. Open it again.";
    TermsFirst = "SF-507", Terms,
        "Nothing is added before SealedOff's terms are agreed.",
        "Agree to the terms in SealedOff.";
    TooManyTemplates = "SF-508", NoRoom,
        "A Mac keeps at most 64 templates.",
        "Delete a template that no Space uses.";
    NotSaved = "SF-509", NotThisSpace,
        "A Mac, a throwaway, a persona, the Vault, a template being set up and a Space whose template holds data are not saved as a Space file.",
        "Save a Space of another kind. One that erases its files each time is saved without them.";
}

/// The part of a Space file that a refusal is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Where {
    /// The file as a whole.
    File,
    /// The head, which comes before the parts.
    Head,
    /// The card.
    Card,
    /// The maker's mark.
    Mark,
    /// The maker's programs.
    Programs,
    /// The start-up script.
    Startup,
    /// The Space's files.
    Files,
}

impl Where {
    /// Returns the name as a tool prints it.
    pub fn name(self) -> &'static str {
        match self {
            Where::File => "file",
            Where::Head => "head",
            Where::Card => "card",
            Where::Mark => "mark",
            Where::Programs => "programs",
            Where::Startup => "startup",
            Where::Files => "files",
        }
    }
}

/// The longest text for a place, in characters.
const MOST_PLACE: usize = 200;

/// Makes text from a stranger safe to print.
///
/// Control characters, and characters that are invisible or change the direction of the text, are
/// replaced by their numbers. The text is cut after `most` characters.
pub fn shown(s: &str, most: usize) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i == most {
            out.push('…');
            break;
        }
        match c.is_control() || crate::words::sneaky(c) {
            true => out.extend(c.escape_unicode()),
            false => out.push(c),
        }
    }
    out
}

/// One broken rule: its code, the part, and the place in it, such as the path of a field or the
/// number of an entry.
///
/// The place is for a maker and for a log, and not for the user who adds the file. It may repeat a
/// name from the file, but only through [`shown`], and it never holds an answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The rule that was broken.
    pub code: Code,
    /// The part that broke it.
    pub part: Where,
    /// The place in the part; empty when there is nothing more to say.
    pub at: String,
}

impl Refusal {
    /// Makes a refusal of `part` at the place `at`.
    pub fn new(code: Code, part: Where, at: impl Into<String>) -> Self {
        Refusal {
            code,
            part,
            at: shown(&at.into(), MOST_PLACE),
        }
    }

    /// Makes a refusal of the file as a whole.
    pub fn file(code: Code) -> Self {
        Self::new(code, Where::File, "")
    }

    /// Returns the sentence that the app shows, in English.
    pub fn sentence(&self) -> &'static str {
        self.code.said().english()
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.code.as_str(), self.part.name())?;
        if !self.at.is_empty() {
            write!(f, " {}", self.at)?;
        }
        write!(f, ": {}", self.code.rule())
    }
}

impl std::error::Error for Refusal {}

impl Serialize for Refusal {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut o = s.serialize_struct("Refusal", 6)?;
        o.serialize_field("code", self.code.as_str())?;
        o.serialize_field("part", self.part.name())?;
        o.serialize_field("at", &self.at)?;
        o.serialize_field("rule", self.code.rule())?;
        o.serialize_field("says", self.sentence())?;
        o.serialize_field("key", self.code.said().key())?;
        o.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_its_own_and_reads_back() {
        let mut seen = std::collections::BTreeSet::new();
        for c in Code::ALL {
            assert!(seen.insert(c.as_str()), "{} twice", c.as_str());
            assert_eq!(Code::parse(c.as_str()), Some(*c));
            assert_eq!(Code::parse(&c.as_str().to_lowercase()), Some(*c));
            assert!(c.as_str().starts_with("SF-") && c.as_str().len() == 6);
            assert!(c.rule().ends_with('.') && c.to_do().ends_with('.'));
        }
        assert_eq!(Code::parse("SF-999"), None);
    }

    #[test]
    fn no_sentence_claims_more_than_the_product_does() {
        for c in Code::ALL {
            for text in [c.said().english(), c.rule(), c.to_do()] {
                let t = text.to_lowercase();
                for word in ["verified", "trusted file", "safe ", "totally", "guarantee"] {
                    assert!(!t.contains(word), "{}: {text}", c.as_str());
                }
            }
        }
    }

    /// A place may be a name from a stranger's file, so it must not be able to control the terminal
    /// that prints it.
    #[test]
    fn a_place_holds_nothing_that_a_terminal_obeys() {
        let r = Refusal::new(Code::AsksOutside, Where::Card, "asks.\u{1b}[2J\u{202e}x");
        assert_eq!(r.at, "asks.\\u{1b}[2J\\u{202e}x");
        let long = Refusal::new(Code::CardField, Where::Card, "x".repeat(100_000));
        assert_eq!(long.at.chars().count(), MOST_PLACE + 1);
    }
}
