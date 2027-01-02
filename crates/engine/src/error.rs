// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lists every reason why the engine refuses to do what it was asked.
//!
//! The app matches on the variants and shows each in the user's language. The text here is for the
//! developer's command line and the logs. A new variant goes at the end and is named for what is
//! the case (`HoldsData`), not for what failed. What the engine itself refuses has a variant of its
//! own: [`EngineError::Build`] is only for the words of a template build, and
//! [`EngineError::Protocol`] for a guest that broke the protocol.
//!
//! Where it fits:
//! - Every module of the engine returns [`EngineError`]; `crates/host/src/engine/errors.rs` puts
//!   it into words for the screen.
//! - `say` and `said` print a problem that stops nothing and that is shown nowhere else.

use crate::{jobs, keeprunning, opening};
use sealedoff_hypervisor::PlatformError;
use sealedoff_storage::StorageError;

/// Why the engine did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no Space called {0}")]
    NoSuchSpace(String),
    /// An airgapped Space never gets a network.
    #[error("{0} is airgapped: make a new Space to use the internet")]
    Airgapped(String),
    /// The key file of this Space holds another key, for example because it was swapped with
    /// another Space's.
    #[error("the key stored for {0} is not {0}'s: it was not opened")]
    KeyNotThisSpace(String),
    /// This Space cannot use the microphone, whatever is set: it is airgapped, a Mac Space or a
    /// throwaway.
    #[error("{0} never has a microphone")]
    NoMicrophone(String),
    /// An assistant made this Space, and the user has not been shown yet what it is.
    #[error("{0} was made by an assistant and not looked at yet")]
    NotShown(String),
    #[error("a Space is airgapped from the moment it is made, never later")]
    AirgappedAtCreation,
    #[error("{0} is running; lock it first")]
    Running(String),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Platform(#[from] PlatformError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0} does not exist: run `sealedoff-helper create-user` for this Space")]
    NoAccount(String),
    #[error("boot image refused: {0}")]
    Image(#[from] sealedoff_image::ImageError),
    #[error("no master password is set up yet")]
    NoKeyring,
    #[error("a master password is already set up")]
    KeyringExists,
    #[error("{0} was made before the master password was set up and hasn't been opened since: open it once with Touch ID")]
    NoFallback(String),
    /// The state folder comes from another computer, so the master password or the recovery key
    /// must be given first.
    #[error("this folder was made by another computer: open it with the master password or recovery key first")]
    Away,
    /// The user refused Touch ID, so the key of the records is missing. Nothing is read, used or
    /// changed until it is given ([`crate::SpaceManager::ask`]).
    #[error("SealedOff's records are not open: Touch ID was not given")]
    NotAsked,
    /// A keyring exists that could not be checked. It must not be overwritten.
    #[error("a keyring that couldn't be checked is there: open it, or replace it with Touch ID")]
    KeyringHeld,
    #[error(transparent)]
    Keyring(#[from] sealedoff_keyring::KeyringError),
    #[error("control channel: {0}")]
    Protocol(String),
    /// A device could not go to a Space.
    #[error("device: {0}")]
    Device(String),
    #[error("state file: {0}")]
    State(#[from] serde_json::Error),
    #[error("no template called {0}")]
    NoSuchTemplate(String),
    #[error("{0} is a stock template: duplicate it to rename or delete")]
    Stock(String),
    #[error("a template needs a name of up to 40 characters")]
    TemplateName,
    #[error("there is already a template called {0}")]
    TemplateNameTaken(String),
    /// The Mac's disk has too little room for a build (or filled up during one).
    #[error("the Mac's disk is too full: {free_mb} MB free, {need_mb} MB needed")]
    DiskFull { free_mb: u64, need_mb: u64 },
    /// The Mac's disk is so full that the Space `space` would only wait for room.
    #[error("the Mac's disk is full: {space} does not start")]
    MacFull { space: String },
    #[error("{0} is already changing; wait for it to finish")]
    Building(String),
    #[error("{0}")]
    Build(String),
    /// A build was ended from outside: cancelled, started over, offline, or stuck.
    #[error("the build was stopped: {0:?}")]
    Stopped(jobs::Stop),
    #[error("{0} forgets everything when it closes: it keeps no snapshots")]
    Throwaway(String),
    /// Only a Space that opens with SealedOff and keeps its files can keep running.
    #[error("{0} can't keep running: {1:?}")]
    CannotKeepRunning(String, keeprunning::NotAllowed),
    /// A Space can have only a few throwaways open at once.
    #[error("{0} already has {1} throwaways open: close one first")]
    TooManyThrowaways(String, usize),
    /// The Mac has too little free memory for one more Space.
    #[error("the Mac has {free_mb} MB of memory free; one more Space needs {need_mb} MB")]
    NoMemory { free_mb: u64, need_mb: u64 },
    /// The size is more than this Mac gives one Space, or this Space's size cannot be chosen.
    #[error("{0} can't have that size on this Mac")]
    SizeNotHere(String),
    #[error("no snapshot {0}")]
    NoSuchSnapshot(String),
    #[error("a Space needs a name of up to 40 characters")]
    SpaceName,
    /// The rule would let a paste between two personas pass without a question.
    #[error("a paste between two personas asks every time")]
    BetweenPersonas,
    /// Copies from some Spaces to the Mac ask every time, so they cannot have a rule.
    #[error("copies from this Space ask every time on their way to the Mac")]
    AsksEveryTime,
    #[error("{0} is not a persona")]
    NotAPersona(String),
    #[error("that is not a website's address")]
    SiteAddress,
    #[error("a persona goes online: the normal internet, a VPN or Tor")]
    PersonaInternet,
    #[error("there is already a Space called {0}")]
    SpaceNameTaken(String),
    #[error("{0} was made before templates: delete it and make a new one")]
    Legacy(String),
    #[error("{app} is not installed in {template}")]
    NotInstalled { app: String, template: String },
    /// The VPN file cannot be used, or one is needed and none was chosen.
    #[error("{0}")]
    Vpn(String),
    /// The template of an appliance is not built yet. The caller must build it and try again.
    #[error("{0} is getting ready: its template is being built")]
    NotReady(String),
    #[error("{app} is turned off in {space}")]
    AppOff { app: String, space: String },
    /// The app was installed after the Space opened, and the Space still runs the template version
    /// it booted.
    #[error("{app} was added after {space} opened: lock {space} and open it again")]
    AfterRestart { app: String, space: String },
    /// The Space opens only with its own password, which was not given.
    #[error("{name} needs its own password")]
    NeedsOwnPassword {
        id: String,
        name: String,
        why: opening::Why,
    },
    #[error("that isn't {name}'s password")]
    WrongOwnPassword { name: String, tries: u32, wait: u64 },
    #[error("wait {secs} s before trying {name}'s password again")]
    OwnPasswordWait { name: String, secs: u64 },
    #[error(
        "{0} opens only with its own password: the master password and recovery key don't open it"
    )]
    OwnPasswordOnly(String),
    #[error("{0}'s password is missing or damaged")]
    OwnPasswordGone(String),
    #[error("{0} has its own password: take it off first")]
    OwnPasswordFirst(String),
    #[error("{0} forgets everything when closed: there is nothing to protect between uses")]
    OwnNotForForgetting(String),
    #[error("the build disk was still in use")]
    BuildDiskBusy,
    #[error("the catalog fetch stopped answering for {0} minutes")]
    CatalogSilent(u64),
    /// No terms were handed to this engine.
    #[error("no terms to agree to")]
    NoTerms,
    /// The key that a Space that forgets runs with must not be written to a file.
    #[error("{0} forgets everything when closed: its key is not written down")]
    InMemoryOnly(String),
    #[error("that password is found in one guess")]
    Guessable,
    #[error("{0} isn't open")]
    NotRunning(String),
    /// This computer cannot run macOS in a VM.
    #[error("this computer runs no Mac Spaces")]
    NoMacs,
    #[error("{0} is not a Mac")]
    NotAMac(String),
    #[error("{0} is not set up yet: set it up first")]
    MacNotSetUp(String),
    #[error("your Mac can run 2 Mac Spaces at a time: stop {} first", .0.join(" or "))]
    TwoMacs(Vec<String>),
    #[error("{0}'s NVRAM changed while it was stopped: it was not opened")]
    MacChanged(String),
    #[error("{0} is a Mac: Tor and a VPN need the checks from inside a Space, which a Mac doesn't have yet")]
    MacNoAppliances(String),
    #[error("{0} is a Mac: it has no template, apps or throwaways of SealedOff's")]
    MacOnly(String),
    /// The data of the template has changed since it was saved.
    #[error("the data of template {0} is not what was saved: nothing was started from it")]
    DataChanged(String),
    /// The Mac's disk has too little room for a copy of a template's data.
    #[error("the Mac's disk is too full for a copy: {free_mb} MB free, {need_mb} MB needed")]
    NoRoom { free_mb: u64, need_mb: u64 },
    #[error("{0} is being copied: wait for it to finish")]
    Copying(String),
    #[error("not a GitHub project: {0}")]
    NotAProject(String),
    /// The user has not agreed to SealedOff's terms, and nothing can be used before.
    #[error("SealedOff's terms have not been agreed to yet")]
    TermsRequired,
    /// A stored key was unwrapped but is no valid key: its file was only half written, or changed.
    #[error("a stored key is damaged")]
    KeyDamaged,
    /// The Space has no password of its own to change or remove.
    #[error("{0} has no password of its own")]
    NoOwnPassword(String),
    #[error("{0} has a password of its own already: change it")]
    HasOwnPassword(String),
    /// This way of opening cannot be chosen here. A Space's own password is set and removed by
    /// other calls, and how a throwaway opens cannot be chosen.
    #[error("{0} is not made to open that way here")]
    NotThisWay(String),
    /// The hint for a password is too long or has characters that cannot be shown. Anyone can read
    /// it on the lock screen.
    #[error("a hint is up to 100 plain characters")]
    Hint,
    #[error("too many websites: at most {0}")]
    TooManyWebsites(usize),
    #[error("too many templates: at most {0}")]
    TooManyTemplates(usize),
    #[error("{0} has no last change to undo")]
    NothingToUndo(String),
    #[error("{0} is not a stock template: there is nothing to reset it to")]
    NotStock(String),
    #[error("the Spaces of {0} cannot move to {0}")]
    MovesToItself(String),
    /// The template's record does not say which image it boots.
    #[error("the version of template {0} is damaged: build it again")]
    VersionDamaged(String),
    /// The template holds data, and a Space from it must begin with a copy of that data.
    #[error("template {0} holds data: a Space from it begins with a copy")]
    HoldsData(String),
    #[error("template {0} holds no data")]
    HoldsNoData(String),
    #[error("template {0} is being set up already")]
    BeingSetUp(String),
    #[error("{0} cannot be saved as a template: {1:?}")]
    CannotBeTemplate(String, crate::templates::data::NotATemplate),
    #[error("{0} cannot be cloned: {1:?}")]
    CannotClone(String, crate::templates::data::NotCloned),
    #[error("a {0:?} Space takes no template's data")]
    TakesNoData(crate::kinds::Kind),
    #[error("not a package's name: {0}")]
    NotAPackage(String),
    #[error("not a kit: {0}")]
    NotAKit(String),
    /// The operating system gave no random bytes, and no key is made without them.
    #[error("no random numbers to be had: {0}")]
    Random(getrandom::Error),
    #[error("the key store gave back something else than it was given")]
    KeyStoreWrong,
    /// There is more of something than a Space, a list or a send can hold.
    #[error("too many {0}")]
    TooMany(&'static str),
    #[error("{0:?} is not a website's name")]
    NotASite(String),
    /// The name of this file on the Mac cannot be written in a Space.
    #[error("{0:?} cannot be sent")]
    NotSendable(String),
    /// The value is not one of those that can be chosen.
    #[error("{0} is not a choice")]
    NotAChoice(String),
    #[error("no such language")]
    UnknownLanguage,
    /// What is wrong with a Space's sealed VPN file.
    #[error("the VPN file {0}")]
    SealedVpn(&'static str),
    /// The appliances cannot stand in a chain this way.
    #[error(transparent)]
    Chain(#[from] crate::appliances::BadChain),
    /// There is no capture of this Space.
    #[error("there is no capture of this Space")]
    NoCapture,
    /// A firewall, a rule or what was typed for one cannot be used.
    #[error(transparent)]
    Firewall(#[from] crate::firewall::Wrong),
    /// The network of a throwaway cannot be recorded, because nothing about a throwaway is written
    /// down.
    #[error("nothing of a throwaway is ever recorded")]
    NeverRecorded,
    #[error("{0} has no network to record")]
    NoNetwork(String),
    #[error("a record is running already")]
    Recording,
    /// Getting macOS, or setting up a Mac Space with it, went wrong.
    #[error(transparent)]
    Mac(#[from] crate::macs::MacError),
    /// The kit cannot be added to the Space.
    #[error(transparent)]
    Kit(#[from] crate::kits::KitError),
    #[error(transparent)]
    Startup(#[from] crate::startup::StartupError),
    /// A device was promised to a Space that can no longer have it.
    #[error("device: {0:?}")]
    CannotTake(crate::devices::Cannot),
    /// An assistant asked for something that this Space cannot have, or that only the user may do.
    #[error("{0}")]
    NotForThisSpace(&'static str),
    /// The Space is of a kind that can't be paused.
    #[error("this Space has no Pause: {0:?}")]
    NoPause(crate::pause::NoPause),
    /// The Space is being paused or resumed.
    #[error("{0} is being paused or resumed: wait for it to finish, or stop it")]
    Turning(String),
    /// The Space is paused, and this would change what the pause depends on.
    #[error("{0} is paused: resume it or stop it first")]
    Paused(String),
    /// A stop came while the Space was starting, being paused or being resumed.
    #[error("{0} was stopped on its way")]
    StoppedMeanwhile(String),
    /// macOS restores a VM's memory only while the Mac is unlocked. The pause is kept.
    #[error("{0} can be resumed once the Mac is unlocked")]
    MacLocked(String),
    /// The pause, or a disk it belongs to, is not as it was left.
    #[error("{0}'s pause does not fit it any more")]
    PauseChanged(String),
    /// There is not enough room on the disk. Nothing was changed.
    #[error("not enough room to pause {name}: {need} bytes needed, {free} free")]
    NoRoomToPause { name: String, need: u64, free: u64 },
    /// A disk was still in use when its VM had ended, so the pause can't be trusted.
    #[error("a disk of {0} did not close")]
    DiskNotClosed(String),
}

impl EngineError {
    /// Returns the text of this error for a log. Most refusals name a Space, a template or a
    /// website, which a log must not hold, so of those it is only which one it is
    /// (`OwnPasswordOnly`).
    pub fn for_log(&self) -> String {
        match self {
            Self::Storage(_)
            | Self::Platform(_)
            | Self::Io(_)
            | Self::State(_)
            | Self::Image(_)
            | Self::Keyring(_)
            | Self::Build(_)
            | Self::Stopped(_)
            | Self::DiskFull { .. }
            | Self::NoRoom { .. }
            | Self::NoMemory { .. }
            | Self::Random(_) => self.to_string(),
            _ => {
                let all = format!("{self:?}");
                let end = all.find(|c: char| !c.is_ascii_alphanumeric());
                all[..end.unwrap_or(all.len())].to_string()
            }
        }
    }
}

/// Prints `what` on the app's standard error. This is for a problem that stops nothing and that the
/// user is not told in any other way. The text must not hold a name, a website or a path of the
/// user's; a Space is named by its id.
pub(crate) fn say(what: impl std::fmt::Display) {
    eprintln!("SealedOff: {what}");
}

/// Prints that `what` failed, if `done` is an error. For a failure that must not stop the larger
/// step it is part of. A refusal that names something is printed without the name
/// ([`EngineError::for_log`]).
pub(crate) fn said<E: Into<EngineError>>(what: impl std::fmt::Display, done: Result<(), E>) {
    if let Err(e) = done {
        say(format_args!("{what}: {}", e.into().for_log()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A log line says what went wrong, and never which Space, by its name, it was.
    #[test]
    fn a_log_holds_no_name() {
        let space = || "Divorce papers".to_string();
        for (e, said) in [
            (EngineError::OwnPasswordOnly(space()), "OwnPasswordOnly"),
            (EngineError::MacFull { space: space() }, "MacFull"),
            (EngineError::NoKeyring, "NoKeyring"),
        ] {
            assert_eq!(e.for_log(), said);
        }
        let io = EngineError::Io(std::io::Error::other("no such device"));
        assert_eq!(io.for_log(), "no such device");
    }
}
