// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Turns what went wrong into something the page can put into words.
//!
//! A command that fails returns a [`Refused`]: the key of a line in the strings table and the
//! values for its gaps, never a finished sentence. So the same failure reads the same everywhere
//! and in every language. An error that only a developer could act on becomes a general line, with
//! the engine's own words beside it for Advanced.
//!
//! Where it fits:
//! - Every command returns [`Res`]. [`explain`] is where an engine error gets its key.
//! - `errorText` in `app.js` makes the sentence for the page, and [`Refused::said`] for windows the
//!   Mac draws.
//! - `control/acts/mod.rs` turns the same keys into codes for assistants.

use sealedoff_desktop_macos::Strings;
use sealedoff_engine::EngineError;

/// The result of a command.
pub(crate) type Res<T> = Result<T, Refused>;

/// Why a command did nothing.
///
/// The page gets it as one string ([`std::fmt::Display`]). Code in the app tells refusals apart by
/// their variant or key, never by their words.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Refused {
    /// Something else is being done to the Space. No message is needed: the Space's card shows what
    /// is going on.
    Busy,
    /// A line of the strings table: its key, and the values that go into it.
    Line(serde_json::Value),
    /// A finished sentence, for a window that the Mac draws.
    Said(String),
    /// An error that only a developer could act on, in English.
    Other(String),
}

impl Refused {
    /// Returns an error that has no line in the strings table.
    pub(crate) fn other(why: impl std::fmt::Display) -> Refused {
        Refused::Other(why.to_string())
    }

    /// Returns the line with the key `fields["key"]`. The other fields fill its gaps.
    pub(crate) fn line(fields: serde_json::Value) -> Refused {
        debug_assert!(fields["key"].is_string());
        Refused::Line(fields)
    }

    /// Returns the line's key, or an empty string if it has none.
    pub(crate) fn key(&self) -> &str {
        self.field("key")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
    }

    /// Returns the refusal for a log, which must not hold a name: a line is only its key.
    pub(crate) fn for_log(&self) -> &str {
        match self {
            Refused::Busy => "busy",
            Refused::Line(_) => self.key(),
            Refused::Said(_) => "refused",
            Refused::Other(why) => why,
        }
    }

    /// Returns one of the line's fields.
    pub(crate) fn field(&self, name: &str) -> Option<&serde_json::Value> {
        match self {
            Refused::Line(fields) => fields.get(name),
            _ => None,
        }
    }

    /// Returns the refusal as a sentence, for windows the Mac draws. The page makes its own
    /// sentence from the key.
    pub(crate) fn said(&self, t: &Strings) -> String {
        if let Refused::Said(s) = self {
            return s.clone();
        }
        // An unknown key gets the general sentence: the user never sees the key itself.
        if !t.has(self.key()) {
            return t.t("error.other", &[]);
        }
        let of = |k: &str| {
            let said = self.field(k).and_then(|v| v.as_str());
            said.unwrap_or_default().to_string()
        };
        let gb = self.field("gb").and_then(|v| v.as_u64());
        t.t(
            self.key(),
            &[
                ("space", &of("space")),
                ("app", &of("app")),
                ("gb", &t.number(gb.unwrap_or_default())),
            ],
        )
    }

    /// Returns whether the user has to go on in SealedOff's own window, to type a password or to
    /// stop another Mac Space.
    pub(crate) fn asks_on_the_screen(&self) -> bool {
        matches!(self.key(), "own.needs" | "error.twoMacs")
    }

    /// Shows the refusal in an alert of the Mac's own, for something pressed outside the window.
    /// Shows nothing if the user cancelled.
    ///
    /// Don't call it on the main thread: it waits until the alert is closed.
    pub(crate) fn tell(&self) {
        if self.key() == "error.cancelled" {
            return;
        }
        let t = Strings::load();
        let said = self.said(&t);
        if crate::journeys::enabled() {
            // In a journey nobody is there to press the alert's button.
            eprintln!("SealedOff: {said}");
            return;
        }
        sealedoff_platform_macos::apps::tell(&said, "", &t.t("close", &[]));
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Busy => f.write_str("busy"),
            Refused::Line(fields) => fields.fmt(f),
            Refused::Said(s) => f.write_str(s),
            Refused::Other(why) => f.write_str(why),
        }
    }
}

impl serde::Serialize for Refused {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Refused::Other(why)
    }
}

impl From<&str> for Refused {
    fn from(why: &str) -> Self {
        Refused::Other(why.into())
    }
}

/// Returns a line that names an app, a Space, both or neither.
pub(crate) fn keyed(key: &str, app: &str, space: &str) -> Refused {
    Refused::line(serde_json::json!({ "key": key, "app": app, "space": space }))
}

/// Turns an engine error into a refusal in the app's words.
pub(crate) fn explain(e: sealedoff_desktop_macos::Error) -> Refused {
    use sealedoff_keyring::KeyringError;
    let plain = |key: &str| {
        Refused::line(
            serde_json::json!({ "key": key, "app": "", "space": "", "tech": e.to_string() }),
        )
    };
    // Each arm gives one kind of error its key and values. The last one is for errors without a
    // line of their own.
    match e.downcast_ref::<EngineError>() {
        Some(EngineError::Keyring(KeyringError::WrongSecret)) => keyed("error.wrongSecret", "", ""),
        Some(EngineError::Keyring(KeyringError::RecoveryTypo)) => {
            keyed("error.recoveryTypo", "", "")
        }
        Some(EngineError::Keyring(KeyringError::RecoveryLetters)) => {
            keyed("error.recoveryLetters", "", "")
        }
        Some(EngineError::Keyring(KeyringError::WeakPassphrase)) => {
            keyed("error.passphraseShort", "", "")
        }
        Some(EngineError::KeyringExists) => keyed("error.recoveryExists", "", ""),
        Some(EngineError::Away) => keyed("error.away", "", ""),
        Some(EngineError::KeyringHeld) => keyed("error.keyringHeld", "", ""),
        Some(EngineError::NoKeyring) => keyed("error.noRecovery", "", ""),
        Some(EngineError::TooManyThrowaways(space, _)) => {
            keyed("error.tooManyThrowaways", "", space)
        }
        Some(EngineError::NoFallback(space)) => keyed("error.noFallback", "", space),
        Some(EngineError::AfterRestart { app, space }) => keyed("error.afterRestart", app, space),
        Some(EngineError::AppOff { app, space }) => keyed("error.appOff", app, space),
        Some(EngineError::Legacy(space)) => keyed("error.legacy", "", space),
        Some(EngineError::TemplateName) => keyed("error.templateName", "", ""),
        Some(EngineError::TemplateNameTaken(name)) => keyed("error.templateNameTaken", "", name),
        Some(EngineError::SpaceName) => keyed("error.spaceName", "", ""),
        Some(EngineError::SiteAddress) => keyed("error.siteAddress", "", ""),
        Some(EngineError::AsksEveryTime) => keyed("error.asksEveryTime", "", ""),
        Some(EngineError::BetweenPersonas) => keyed("error.betweenPersonas", "", ""),
        Some(EngineError::Airgapped(space)) => keyed("error.airgapped", "", space),
        Some(EngineError::AirgappedAtCreation) => keyed("error.airgappedLater", "", ""),
        Some(EngineError::MacFull { space }) => keyed("error.macFull", "", space),
        Some(EngineError::DiskFull { .. }) => keyed("error.diskFull", "", ""),
        Some(EngineError::Throwaway(name)) => keyed("error.throwaway", "", name),
        Some(EngineError::SizeNotHere(name)) => keyed("error.sizeNotHere", "", name),
        Some(EngineError::NoMemory { .. }) => keyed("error.noMemory", "", ""),
        Some(EngineError::SpaceNameTaken(name)) => keyed("error.spaceNameTaken", "", name),
        // The page asks for the Space's own password, says why it is needed, or how long to wait.
        Some(EngineError::NeedsOwnPassword { id, name, why }) => Refused::line(serde_json::json!({
            "key": "own.needs", "app": "", "id": id, "space": name, "why": why,
        })),
        Some(EngineError::WrongOwnPassword { name, tries, wait }) => {
            Refused::line(serde_json::json!({
                "key": "own.wrong", "app": "", "space": name, "tries": tries, "wait": wait,
            }))
        }
        Some(EngineError::OwnPasswordWait { name, secs }) => Refused::line(serde_json::json!({
            "key": "own.wait", "app": "", "space": name, "wait": secs,
        })),
        Some(EngineError::OwnPasswordOnly(name)) => keyed("error.ownOnly", "", name),
        Some(EngineError::OwnPasswordFirst(name)) => keyed("error.ownFirst", "", name),
        // Only a Space that opens with SealedOff and keeps its files can keep running.
        Some(EngineError::CannotKeepRunning(name, why)) => {
            use sealedoff_engine::keeprunning::NotAllowed;
            let key = match why {
                NotAllowed::Asks => "error.keep.asks",
                NotAllowed::Forgets => "error.keep.forgets",
                NotAllowed::Throwaway => "error.keep.throwaway",
            };
            keyed(key, "", name)
        }
        Some(EngineError::OwnNotForForgetting(name)) => keyed("error.ownForgets", "", name),
        Some(EngineError::Guessable) => keyed("error.guessable", "", ""),
        // These are about Mac Spaces.
        Some(EngineError::TwoMacs(names)) => Refused::line(serde_json::json!({
            "key": "error.twoMacs", "app": "", "space": sealedoff_desktop_macos::Strings::load()
                .either(&names.iter().map(String::as_str).collect::<Vec<_>>()),
        })),
        Some(EngineError::NoMacs) => keyed("error.noMacs", "", ""),
        Some(EngineError::MacNotSetUp(name)) => keyed("error.macNotSetUp", "", name),
        Some(EngineError::MacChanged(name)) => keyed("error.macChanged", "", name),
        Some(EngineError::MacNoAppliances(name)) => keyed("error.macNoAppliances", "", name),
        Some(EngineError::MacOnly(name)) => keyed("error.macOnly", "", name),
        // These are about a template's data and the copies of it.
        Some(EngineError::DataChanged(t)) => keyed("error.dataChanged", "", t),
        Some(EngineError::NoRoom { need_mb, .. }) => Refused::line(serde_json::json!({
            "key": "error.noRoom", "app": "", "space": "", "gb": need_mb.div_ceil(1024),
        })),
        Some(EngineError::CannotClone(name, _)) => keyed("error.cannotClone", "", name),
        Some(EngineError::Copying(name)) => keyed("error.copying", "", name),
        // What can go wrong with a pause, and what is refused while a Space is paused.
        Some(EngineError::NoRoomToPause { name, need, free }) => Refused::line(serde_json::json!({
            "key": "error.noRoomToPause", "app": "", "space": name, "need": need, "free": free,
        })),
        Some(EngineError::NoPause(why)) => {
            use sealedoff_engine::pause::NoPause;
            plain(match why {
                NoPause::Forgets => "pause.none.forgets",
                NoPause::Mac => "pause.none.mac",
                NoPause::NotHere => "pause.none.notHere",
            })
        }
        Some(EngineError::Paused(name)) => keyed("error.paused", "", name),
        Some(EngineError::MacLocked(name)) => keyed("error.macLocked", "", name),
        Some(EngineError::Turning(name)) => keyed("error.turning", "", name),
        Some(EngineError::StoppedMeanwhile(_)) => keyed("error.cancelled", "", ""),
        Some(EngineError::NotAProject(p)) => keyed("error.notAProject", "", p),
        Some(EngineError::Stopped(sealedoff_engine::jobs::Stop::Cancelled)) => {
            keyed("error.cancelled", "", "")
        }
        Some(EngineError::TermsRequired) => keyed("error.termsRequired", "", ""),
        Some(EngineError::Platform(sealedoff_hypervisor::PlatformError::Cancelled)) => {
            keyed("error.cancelled", "", "")
        }
        Some(EngineError::Platform(sealedoff_hypervisor::PlatformError::BiometryLockout)) => {
            keyed("error.touchLockout", "", "")
        }
        Some(EngineError::NotAsked) => keyed("error.notAsked", "", ""),
        // What was typed fills the line's place for a name.
        Some(EngineError::Firewall(w)) => {
            let (why, what) = w.key();
            keyed(&format!("error.fw.{why}"), "", &what)
        }
        Some(EngineError::Recording) => keyed("error.recording", "", ""),
        Some(EngineError::Startup(why)) => {
            use sealedoff_engine::startup::StartupError as E;
            match why {
                E::NotThisSpace(name, _) => keyed("error.startup.notHere", "", name),
                E::None(name) => keyed("error.startup.none", "", name),
                E::NoRun => plain("error.startup.noRun"),
                E::TooLarge => plain("error.startup.tooLarge"),
                E::File(path) => keyed("error.startup.file", "", path),
                E::Name(name) => keyed("error.startup.name", "", name),
                E::Names => plain("error.startup.names"),
                E::NameInUse(_, site) => keyed("error.startup.inUse", "", site),
                E::Changed(name) => keyed("error.startup.changed", "", name),
            }
        }
        Some(EngineError::NoNetwork(name)) => keyed("error.noNetwork", "", name),
        Some(EngineError::NoSuchSpace(_)) => plain("error.gone"),
        Some(EngineError::NotShown(name)) => keyed("error.notShown", "", name),
        Some(EngineError::Running(name)) => keyed("error.running", "", name),
        Some(EngineError::NotRunning(name)) => keyed("error.notRunning", "", name),
        Some(EngineError::KeyNotThisSpace(name)) => keyed("error.keyNotThisSpace", "", name),
        Some(EngineError::NoMicrophone(name)) => keyed("error.noMicrophone", "", name),
        Some(EngineError::OwnPasswordGone(name)) => keyed("error.ownGone", "", name),
        Some(EngineError::Building(_)) => plain("error.building"),
        Some(EngineError::NotReady(_)) => plain("error.gettingReady"),
        Some(EngineError::Stock(_)) => plain("error.stock"),
        Some(EngineError::Vpn(why)) => plain(sealedoff_engine::vpnfile::refusal(why)),
        _ if e.is::<sealedoff_desktop_macos::OpeningAnother>() => plain("error.opening"),
        _ => {
            eprintln!("SealedOff: {}", sealedoff_desktop_macos::for_log(&e));
            plain("error.other")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page gets one string, in the form that `errorText` in app.js takes apart.
    #[test]
    fn the_page_gets_one_string() {
        let said = |r: Refused| serde_json::to_value(r).unwrap();
        assert_eq!(said(Refused::Busy), "busy");
        assert_eq!(said("no such text".into()), "no such text");
        assert_eq!(
            said(explain(Box::new(EngineError::NotShown("Work".into())))),
            r#"{"app":"","key":"error.notShown","space":"Work"}"#
        );
        let gone = explain(Box::new(EngineError::NoSuchSpace("x".into())));
        assert_eq!(gone.key(), "error.gone");
        assert!(gone.field("tech").is_some());
    }

    /// A sentence the Mac draws never shows a key, an unfilled gap or a developer's words.
    #[test]
    fn a_refusal_the_mac_draws_is_a_whole_sentence() {
        let t = Strings::of("en", None);
        let no_room = explain(Box::new(EngineError::NoRoom {
            need_mb: 3000,
            free_mb: 0,
        }));
        for e in [
            keyed("error.notShown", "", "Work"),
            no_room,
            "disk 3 is on fire".into(),
            keyed("own.wait", "", "Work"),
        ] {
            let said = e.said(&t);
            assert!(
                !said.contains('{') && !said.contains("error.") && !said.contains("own."),
                "{said}"
            );
            assert!(!said.contains("fire"), "{said}");
        }
    }
}
