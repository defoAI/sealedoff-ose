// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds the code of every refusal an assistant can get, with what it means and what to do next.
//!
//! A code never changes its meaning, so an assistant can rely on it and look it up with
//! `sealedoff-ask explain`. The sentences are fixed. They never repeat what was sent or what the
//! engine reported, so nothing private leaves the app in them.
//!
//! How it works:
//! 1. The list below makes the enum [`Code`] with its number, its two sentences and whether trying
//!    again helps.
//! 2. A [`Refusal`] is made from a code, and says further where in the request the mistake is and
//!    what was probably meant.
//!
//! Where it fits:
//! - Made by `parse.rs` for mistakes in a request, by `crates/ask` for the connection, and by
//!   `crates/host/src/control/` for everything the app refuses.
//! - `say.rs` prints all codes as a table in the guide.

use serde::{Deserialize, Serialize};

// Makes the enum and its functions from one list, so that a code can't be without its sentences.
macro_rules! codes {
    ($( $name:ident = $code:literal, $again:literal, $says:literal, $next:literal; )*) => {
        /// The reason for one refusal.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Code { $( $name, )* }

        impl Code {
            /// Every code, in the order of the numbers.
            pub const ALL: &'static [Code] = &[ $( Code::$name, )* ];
            /// Returns the code as it is written, such as `AS-101`.
            pub fn as_str(self) -> &'static str { match self { $( Code::$name => $code, )* } }
            /// Returns whether the same request may succeed later by itself, without the user doing
            /// something and without a change to the request.
            pub fn again(self) -> bool { match self { $( Code::$name => $again, )* } }
            /// Returns the sentence that tells the assistant what the code means.
            pub fn says(self) -> &'static str { match self { $( Code::$name => $says, )* } }
            /// Returns the sentence that tells the assistant what to do next.
            pub fn next(self) -> &'static str { match self { $( Code::$name => $next, )* } }
            /// Finds a code by how it is written, in capitals or not.
            pub fn parse(s: &str) -> Option<Code> {
                let s = s.trim().to_ascii_uppercase();
                Code::ALL.iter().copied().find(|c| c.as_str() == s)
            }
        }
    };
}

codes! {
    // The codes are in the order of their numbers, and the first digit says what a code is about.
    // 2, 7 and 8 are free.
    NotOpen = "AS-101", false, "SealedOff is not open on this Mac.",
        "Tell the person to open SealedOff. You cannot open it for them. Try again \
        when they say it is open.";
    Off = "AS-102", false, "Assistants are turned off in SealedOff.",
        "Tell the person: Settings › Assistants in SealedOff turns them on, with \
        Touch ID. Do not try again until they say so.";
    Terms = "AS-103", false, "SealedOff's terms have not been agreed to.",
        "Tell the person to open SealedOff and read them. Only they can agree.";
    FirstRun = "AS-104", false, "SealedOff is not set up yet.",
        "Tell the person to finish setting up in SealedOff's own window.";
    NoTouchId = "AS-105", false, "This Mac has no Touch ID ready, and assistants connect with nothing else.",
        "Tell the person. They can change everything in SealedOff's own window.";
    NotConnected = "AS-106", false, "The person did not let you connect.",
        "Nothing was read or changed. Do not try again unless they tell you to.";
    NoFinger = "AS-107", false, "Nobody answered the Touch ID question for connecting.",
        "Nothing was read or changed. Ask the person whether they are at the Mac, \
        then try again.";
    TwoAtOnce = "AS-108", false, "Two programs asked to connect at the same moment, so neither was let in.",
        "Tell the person. If they started only one assistant, another program on \
        the Mac asked too. Try again only when they say so.";
    Ended = "AS-109", true, "The connection to SealedOff ended: the Mac locked or slept, nothing was \
        asked for a while, eight hours had passed, or SealedOff or the person ended it.",
        "The next call connects again and asks for Touch ID, so tell the person \
        first. If they pressed Disconnect, wait until they tell you to go on.";
    TooMany = "AS-110", false, "Too many assistants are connected.",
        "Tell the person to disconnect one in SealedOff's menu bar panel.";
    OtherBuild = "AS-111", false, "This program and the SealedOff that is open are not the same version.",
        "Tell the person to start their assistant again, and SealedOff too if it \
        was just updated.";
    NotSealedOff = "AS-112", false, "What answers as SealedOff on this Mac is not SealedOff.",
        "Stop, and tell the person. Nothing was sent to it.";
    Resting = "AS-113", false, "SealedOff is not listening to assistants for some minutes: a question was \
        refused or not answered.",
        "Stop asking. Tell the person what you wanted to do, and wait for them.";

    // ---- 3: the request
    NotUnderstood = "AS-301", false, "The request could not be read.",
        "Give {\"changes\": [{\"change\": \"…\", …}]} to plan, do and ask, and \
        {\"what\": \"…\"} to show. The guide has examples.";
    NoSuchChange = "AS-302", false, "There is no change of that name.",
        "Use a name from the guide's table of changes.";
    NoSuchField = "AS-303", false, "There is no such field here.",
        "Leave `field` out, or use the one in `meant` or `choose`. In a shell, a \
        list is one word with commas: a.example,b.example.";
    WrongValue = "AS-304", false, "That value is not one this field takes.",
        "Use one of the values in `choose`. Where there are none, the guide says \
        what the field takes.";
    Missing = "AS-305", false, "Something that is needed here is missing or empty.",
        "Give what `field` names, or one of `choose`, and send it again.";
    Alone = "AS-306", false, "This change is always asked about by itself.",
        "Hand it in as the only change in its list, and the others in another.";
    TooMuch = "AS-307", false, "This is more than one question can show a person.",
        "Hand in at most 8 changes and 20 websites at a time.";
    WindowOnly = "AS-308", false, "An assistant cannot do this. The person can, in SealedOff's window.",
        "Tell them where: the field `where` says it.";
    NothingToShow = "AS-309", false, "There is nothing of that name to show.",
        "Use one of the names the guide lists for `show`.";
    Twice = "AS-310", false, "Two changes in the list are to the same Space or template.",
        "Put what set-space can do into one change, and hand the rest in as a list \
        of its own afterwards.";
    NoFile = "AS-311", false, "There is no file at that path that can be read.",
        "Give the whole path of an ordinary file, beginning with /. If macOS asks \
        the person to allow it, tell them why.";
    NotTogether = "AS-312", false, "Two fields of this change do not go together.",
        "Leave `field` out, or the other. `airgapped` goes with no internet, \
        websites, connection, copying_out or files; `websites` only with \
        `internet` listed; `erase_each_time` with no other setting.";
    NotAWebsite = "AS-313", false, "That is not a website's name as it is written here.",
        "Give the name alone, such as example.org: no https://, path, port or *, \
        and letters outside English in their xn-- form. An address in numbers, a \
        name on the local network and an ending such as co.uk cannot be used. \
        `item` says which of the list it is.";

    // ---- 4: how things stand
    NoSuchSpace = "AS-401", false, "No Space you may see has that name.",
        "Use an id from show spaces. Some Spaces are never shown to assistants, so \
        do not tell the person it does not exist.";
    Busy = "AS-402", true, "SealedOff is busy with that.",
        "Wait a few seconds, then hand it in again. show jobs says what is going \
        on.";
    NotNow = "AS-403", false, "That Space cannot do this as it is now.",
        "See with show space whether it is running or stopped, then start or stop \
        it first.";
    ChangedMeanwhile = "AS-404", true, "Things changed after this was planned or asked, so it was not done.",
        "Look again with show, plan again, and tell the person if they had said \
        yes.";
    NameNotUsable = "AS-405", false, "That name cannot be used for a Space.",
        "Choose another: up to 40 letters, digits and spaces, not SealedOff's own \
        words, and not like the name of a Space that is there.";
    NoSuchThing = "AS-406", false, "What `field` names is not there.",
        "Use an id from show templates, show apps, show kits, show snapshots or \
        show jobs. A job that is done or failed is no longer there to cancel.";
    NotReady = "AS-407", true, "Its apps are still being made ready.",
        "This takes minutes. Look at show jobs now and then, and hand it in again \
        when the job is gone.";
    LookTaken = "AS-408", false, "That colour and symbol cannot be used together here.",
        "Choose another colour or symbol, or leave both out.";
    TooManyNames = "AS-409", true, "Many names for Spaces were tried within the last hour, so no new one is \
        looked at for now.",
        "Use a name you already tried that was free, or wait up to an hour. The \
        person can name a Space themselves at any time.";
    NotMade = "AS-410", false, "Its apps are not ready, and nothing is making them ready now.",
        "Tell the person: Activity in SealedOff says why, and they can try again \
        there. It needs the internet.";

    // ---- 5: the user's answer
    NeedsAYes = "AS-501", false, "This needs the person's yes, so nothing in the list was done.",
        "Tell them what you want to do and why, then hand the same list to ask. To \
        make the changes that need no yes now, hand only those to do.";
    SaidNo = "AS-502", false, "The person said no.",
        "Nothing was changed. Tell them so, and do not ask for it again unless \
        they bring it up.";
    NoAnswer = "AS-503", false, "Nobody answered the question on the Mac.",
        "Nothing was changed. Ask again only when the person says they are at the \
        Mac.";
    OtherQuestion = "AS-504", true, "Another question is on the Mac's screen.",
        "Wait until the person has answered it, then ask again.";
    SaidNoBefore = "AS-505", false, "The person said no to this within the last hour.",
        "They were not asked again. If they changed their mind, they can do it in \
        SealedOff's window.";

    // ---- 6: a rule that refuses
    Fixed = "AS-601", false, "This Space was made never to go online, and that cannot be changed.",
        "Tell the person. A Space that goes online is a new one.";
    OwnPassword = "AS-602", false, "This Space has a password of its own, which only its person types.",
        "Tell them to open it in SealedOff. Never ask them for the password.";
    NotForThis = "AS-603", false, "This kind of Space cannot have that.",
        "See its kind with show space, and leave that field out.";

    // ---- 9: something failed
    Failed = "AS-901", false, "It did not work, and nothing more is known here.",
        "Tell the person. SealedOff's window may say more.";
    NoRoom = "AS-902", false, "The Mac's disk or memory has too little room.",
        "Tell the person to make room, or to stop a Space they are not using.";
}

/// A refusal as the assistant gets it: a code with its sentences, and where it helps, the place of
/// the mistake and what would be right.
///
/// A Space file has codes of its own (`SF-…`). The app sends them in this form too, with a next
/// step that fits an assistant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    /// The code as it is written, such as `AS-304` or `SF-101`.
    pub code: String,
    /// The number of the change in the list, counted from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<usize>,
    /// The name of the field that is wrong or missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// The place in that field's list, counted from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<usize>,
    /// What the code means.
    pub says: String,
    /// What to do next.
    pub next: String,
    /// Whether the same request may succeed later by itself.
    pub again: bool,
    /// The names or values to choose from, if there is a fixed set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choose: Vec<String>,
    /// What the assistant probably meant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meant: Option<String>,
    /// Where in SealedOff's window the user can do what an assistant can't.
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}

impl From<Code> for Refusal {
    /// Makes a refusal with the code's own sentences and nothing else filled in.
    fn from(c: Code) -> Self {
        Refusal {
            code: c.as_str().into(),
            change: None,
            field: None,
            item: None,
            says: c.says().into(),
            next: c.next().into(),
            again: c.again(),
            choose: Vec::new(),
            meant: None,
            place: None,
        }
    }
}

impl Refusal {
    /// Adds the number of the change in the list, counted from 1.
    pub fn at(mut self, change: usize) -> Self {
        self.change = Some(change);
        self
    }
    /// Adds the name of the field.
    pub fn field(mut self, f: &str) -> Self {
        self.field = Some(f.into());
        self
    }
    /// Adds the names or values to choose from.
    pub fn choose<S: Into<String>>(mut self, from: impl IntoIterator<Item = S>) -> Self {
        self.choose = from.into_iter().map(Into::into).collect();
        self
    }
    /// Makes the refusal of a field that does not exist. `name` is repeated only if it could be the
    /// name of a field, so that no other text is sent back.
    pub fn unknown(name: &str) -> Self {
        let r = Refusal::from(Code::NoSuchField);
        let could = (1..=32).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        match could {
            true => r.field(name),
            false => r,
        }
    }
    /// Returns whether this refusal has the code `c`.
    pub fn is(&self, c: Code) -> bool {
        self.code == c.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{MAX_CHANGES, MAX_NAME, MAX_WEBSITES};

    /// The codes are listed in order, and the limits in their sentences are those of the table.
    #[test]
    fn codes_are_in_order_and_say_the_limits_there_are() {
        let all: Vec<&str> = Code::ALL.iter().map(|c| c.as_str()).collect();
        assert!(all.windows(2).all(|w| w[0] < w[1]), "{all:?}");
        let much = format!("at most {MAX_CHANGES} changes and {MAX_WEBSITES} websites");
        assert!(Code::TooMuch.next().contains(&much));
        let name = format!("up to {MAX_NAME} letters");
        assert!(Code::NameNotUsable.next().contains(&name));
    }
}
