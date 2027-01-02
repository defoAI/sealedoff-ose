// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Turns the engine's state into the plain data that the page in the app's window draws from.
//!
//! The page asks for one [`Overview`] every second. The types here hold no key and no sentence: the
//! engine's answers become short words such as `ask` or `busy.starting`, and the page puts them
//! into the user's language (the Mac app). A colour goes to the page as a name, together
//! with its two shades from the engine's one table.
//!
//! How it works:
//! 1. The types come first: the overview, a Space, and what belongs to a Space.
//! 2. Small functions turn the engine's settings into words for the page, and back.
//! 3. `space_view` describes one Space, and `overview` puts everything together.
//!
//! What only the desktop session or the app's settings know, such as a Space's windows, is left
//! empty here. The `overview` command adds it.
//!
//! A window's title is text written by a program inside a Space. It is tidied before it leaves this
//! file, and left out for a Space whose windows may not be named.
//!
//! Where it fits:
//! - The commands `overview` (`engine/lifecycle.rs`), `running` and `space_now`
//!   (`engine/watching.rs`) answer with these types.
//! - The menu bar panel and an assistant's requests read the same overview, through
//!   [`overview_now`].

use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::{crossings::FeedEntry, SpaceManager};
use sealedoff_policy::{Endpoint, Kind as Crossing, Network};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Everything the window draws from, in one answer.
#[derive(Serialize)]
pub struct Overview {
    /// Whether opening a Space asks for Touch ID. It does unless a development build uses its own
    /// key store.
    pub touch_id: bool,
    /// Every Space, but not those that a template is being set up in.
    pub spaces: Vec<Space>,
    /// The templates being set up: `setups` are the Spaces they are prepared in, `drafts` the
    /// templates themselves.
    pub setups: Vec<Space>,
    pub drafts: Vec<Template>,
    /// The copies of a Space's data that run now, and the template that the user last used or made.
    pub copies: Vec<crate::ready::CopyView>,
    pub last_template: Option<String>,
    /// Today's crossings between Spaces, or between a Space and the Mac, newest first.
    pub events: Vec<Event>,
    /// The templates Spaces are built on, with their apps.
    pub templates: Vec<Template>,
    /// When the list of apps that can be installed was last fetched, in seconds since 1970.
    pub catalog_at: Option<u64>,
    /// How a fetch of that list is going, if one runs now.
    pub catalog: sealedoff_engine::templates::CatalogStatus,
    /// Each kind of Space with the template that a new one starts on.
    pub kind_templates: Vec<(&'static str, &'static str)>,
    /// Every kind of Space, by the page's word for it.
    pub kinds: Vec<&'static str>,
    /// The Space colours with their two shades, in the order they are offered.
    pub colors: Vec<ColorShades>,
    /// The symbols a Space can have, in the order they are offered.
    pub symbols: Vec<&'static str>,
    /// What a new Space of each kind starts with, if nothing else is chosen.
    pub kind_looks: Vec<KindLook>,
    /// Installs and removals that wait for their template to be free.
    pub queued: Vec<Queued>,
    /// SealedOff's own work now, such as builds and updates.
    pub activity: crate::jobs::Activity,
    /// The settings of an airgapped Space, which cannot be changed. New Space shows them.
    pub airgapped_protection: Protection,
    /// The apps that a new throwaway would have, which are those of Incognito.
    pub throwaway_apps: Vec<String>,
    /// The Spaces that forget and that ended since the last overview. The page shows a note for
    /// each.
    pub ended: Vec<sealedoff_engine::throwaways::EndedSpace>,
    /// How many Mac Spaces may run at once on this Mac, or `None` if it can run none.
    pub mac_limit: Option<u32>,
    /// How many processor cores this Mac has. A new Mac Space is offered no more than these.
    pub host_cores: u32,
    /// The amounts of memory (in MB) and the numbers of processors that a Space may be given on
    /// this Mac, and the memory that the Mac always keeps for itself.
    pub memory_choices: Vec<u64>,
    pub cpu_choices: Vec<u32>,
    pub mac_keeps_mb: u64,
    /// The languages a Space's apps can be in, as language tags.
    pub languages: Vec<&'static str>,
    /// What New persona offers: well-known sites, and the answers to "Who is this?". Each answer
    /// comes with the way online it suggests, `normal` or `tor`.
    pub persona_sites: Vec<SiteView>,
    pub persona_whos: Vec<(&'static str, &'static str)>,
}

impl Overview {
    /// Gives SealedOff's own apps their names in the user's language.
    ///
    /// A template keeps the name that an app came with, which is English for SealedOff's own. Doing
    /// this once, here, gives every page the same name. `t` is the table of the user's language; an
    /// app without an entry in it keeps its name.
    pub fn name_own_apps(&mut self, t: &sealedoff_desktop_macos::Strings) {
        for x in self.templates.iter_mut().chain(&mut self.drafts) {
            for a in x.info.apps.iter_mut().flatten() {
                let key = format!("app.{}", a.id);
                let own = t.t(&key, &[]);
                if own != key {
                    a.name = own;
                }
            }
        }
    }
}

/// What a Space may do, in the words that its Protection page uses for the answers.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Protection {
    /// What it reaches on the internet: `any`, `list` (only its own list of websites) or `none`.
    pub access: &'static str,
    /// Copying text out of it, and moving files in and out: each `allow`, `ask` or `block`.
    pub copy_out: &'static str,
    pub files: &'static str,
    /// Pasting into it: `allow`, `ask` or `block`.
    pub paste_in: &'static str,
    /// Whether what its apps play can be heard.
    pub sound: bool,
    /// After how many seconds something copied in it is cleared from the clipboard. `None` keeps it
    /// until the next copy.
    pub clipboard_clears_after: Option<u32>,
    /// Whether the user may hand it a security key or hardware wallet, and whether a drive.
    pub device_keys: bool,
    pub device_drives: bool,
}

/// Returns the page's word for what a Space reaches on the internet.
pub fn access_key(n: Network) -> &'static str {
    match n {
        Network::Direct => "any",
        Network::Allowlist => "list",
        Network::None => "none",
    }
}

/// Reads the word that [`access_key`] gives. Returns `None` for any other.
pub fn parse_access(s: &str) -> Option<Network> {
    [Network::Direct, Network::Allowlist, Network::None]
        .into_iter()
        .find(|n| access_key(*n) == s)
}

/// Returns the page's word for what happens when something would cross.
pub fn verdict_key(v: sealedoff_policy::Verdict) -> &'static str {
    match v {
        sealedoff_policy::Verdict::Allow => "allow",
        sealedoff_policy::Verdict::Ask => "ask",
        sealedoff_policy::Verdict::Block => "block",
    }
}

/// Reads the word that [`verdict_key`] gives. Returns `None` for any other.
pub fn parse_verdict(s: &str) -> Option<sealedoff_policy::Verdict> {
    use sealedoff_policy::Verdict::*;
    [Allow, Ask, Block]
        .into_iter()
        .find(|v| verdict_key(*v) == s)
}

/// Puts a Space's settings into the page's words.
pub fn protection(x: &sealedoff_policy::Settings) -> Protection {
    Protection {
        access: access_key(x.network),
        copy_out: verdict_key(x.paste_out),
        files: verdict_key(x.files),
        paste_in: verdict_key(x.paste_in),
        sound: x.sound,
        clipboard_clears_after: x.clipboard_clears_after,
        device_keys: x.devices.keys,
        device_drives: x.devices.drives,
    }
}

/// An app that waits to be installed or removed, because its template is busy.
#[derive(Serialize, Clone, PartialEq, Eq, Debug)]
pub struct Queued {
    pub template: String,
    pub app: String,
    /// `install` or `remove`.
    pub what: &'static str,
}

/// A colour a Space can have: its name, and its shades for the light and the dark look, as
/// `#RRGGBB`.
#[derive(Serialize)]
pub struct ColorShades {
    pub key: &'static str,
    pub light: String,
    pub dark: String,
}

/// What a new Space of a kind starts with, before the user chooses anything.
#[derive(Serialize)]
pub struct KindLook {
    pub kind: &'static str,
    /// The name that a Space of this kind gets when none is typed, in the user's language.
    pub name: String,
    /// The kind's own colour, or another one if a Space already has it.
    pub color: &'static str,
    pub symbol: &'static str,
    /// The settings it starts with, whether it forgets everything when it closes, and the
    /// processors and memory of a Mac Space. For every other kind the size is chosen automatically,
    /// and these two numbers mean nothing.
    pub protection: Protection,
    pub forgets: bool,
    pub cpus: u32,
    pub memory_mb: u64,
}

/// Returns a colour as `#RRGGBB`.
fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// A template as the page shows it: what the engine knows of it, and the work on it.
#[derive(Serialize)]
pub struct Template {
    #[serde(flatten)]
    pub info: sealedoff_engine::templates::TemplateInfo,
    /// What a build of this template is doing now, such as `busy.installing`, and for which app.
    pub busy: Option<Busy>,
}

/// One Space as the page has it. It holds no key, and nothing that the page could not show.
#[derive(Serialize)]
pub struct Space {
    pub id: String,
    pub name: String,
    /// The kind of Space. The page takes the line that explains the kind from it (`promise.<kind>`
    /// in `words/en.js`).
    pub kind: &'static str,
    /// The names of its colour (such as `blue`) and of its symbol (such as `briefcase`).
    pub color: &'static str,
    pub symbol: &'static str,
    /// Whether its apps may ask for the microphone: `ask` or `block`. `None` for a Space that can
    /// never have it.
    pub microphone: Option<&'static str>,
    /// What it may do.
    pub protection: Protection,
    /// Whether it is open on this Mac now.
    pub open: bool,
    /// Whether it waits because the Mac's disk is full.
    pub waits_for_room: bool,
    /// Whether it runs an older version of its template than the current one. A restart brings the
    /// current one.
    pub behind: bool,
    /// Whether it came from a Space file that says what to open in it.
    pub from_file: bool,
    /// What the Space is busy with, such as `busy.starting`, and for which app.
    pub busy: Option<Busy>,
    /// The apps that wait to open in it, in their order. They open one at a time.
    pub waiting: Vec<String>,
    /// The apps that have windows on the Mac now, and how many each has. The Files app is
    /// `sealedoff:files`.
    pub windows: Vec<AppWindows>,
    /// What is open in it now, for its card. Empty when it is stopped.
    pub items: Vec<OpenItem>,
    /// For a card that shows what was open last time: whether this Space may do that at all
    /// ([`can_remember`]), whether the user turned it on, and what to show while it is stopped.
    pub can_remember: bool,
    pub remembers: bool,
    pub remembered: Option<Remembered>,
    /// The apps turned on in this Space, by the ids that its template lists them under.
    pub apps: Vec<String>,
    /// Its template. `None` only for a Space from before there were templates, which cannot start.
    pub template: Option<String>,
    /// The kits turned on in it, and whether its assistant may work without asking.
    pub kits: Vec<String>,
    /// The packages without a window that were added to its template.
    pub tools: Vec<String>,
    /// How its services are doing, as it says itself. Empty while it does not run.
    pub services: Vec<sealedoff_protocol::ServiceInfo>,
    pub without_asking: bool,
    /// Whether it has a start-up script: `on` if it runs at each start, `off` if it is turned off.
    pub startup: Option<&'static str>,
    /// Whether it still waits for its template's first build, which turns its apps on.
    pub fresh: bool,
    /// Whether it forgets everything when it closes. Such a Space keeps no snapshots.
    pub disposable: bool,
    /// Whether it is a throwaway: a numbered Space that is made like Incognito and is gone when its
    /// last window closes.
    pub throwaway: bool,
    /// Whether it is paused because the Mac locked. A Space that forgets is paused then, because
    /// stopping it would erase its files.
    pub paused: bool,
    /// How it is paused to the disk, or `None` if it is not.
    pub aside: Option<Aside>,
    /// Why it can't be paused, or `None` if it can.
    pub no_pause: Option<sealedoff_engine::pause::NoPause>,
    /// What happens to it when the Mac locks: `pauses` or `stops`. Only for a Space that asks
    /// before it opens.
    pub with_mac: Option<&'static str>,
    /// The apps that were open, if the Space could not come back from its pause and started fresh.
    pub started_fresh: Option<Vec<String>>,
    /// Whether links open in a new throwaway instead of in this Space (PO-3).
    pub links_to_throwaway: bool,
    /// *Keep running*: whether it is on and still allowed, why it is not allowed (`asks`, `forgets`
    /// or `throwaway`), whether the Space should be running and is not (it waits for Touch ID), and
    /// whether it was left stopped because it ended by itself too often.
    pub keep_running: bool,
    pub keep_not_allowed: Option<sealedoff_engine::keeprunning::NotAllowed>,
    pub keep_waiting: bool,
    pub left_stopped: bool,
    /// The websites it may reach when its internet is limited to a list (NW-1).
    pub allowlist: Vec<String>,
    /// The websites it blocks.
    pub blocked: Vec<String>,
    /// The websites that its Pi-hole lets through although one of its lists blocks them.
    pub pihole_allowed: Vec<String>,
    /// The apps it gets only when it starts again, because they were added since it started.
    pub next_apps: Vec<String>,
    /// Whether it would start again for those apps without a question, because nothing in it would
    /// be lost.
    pub next_by_itself: bool,
    /// What else it gets only when it starts again, such as `update`, `network` or `size`.
    pub next_start: Vec<sealedoff_engine::NextStart>,
    /// How it reaches the internet: `normal`, `off`, `airgapped`, or `through` the appliances in
    /// `chain`, the one nearest the Space first. `net` is what the checks on that path say now.
    pub internet: &'static str,
    pub chain: Vec<&'static str>,
    /// Whether a rule stops some of what it could reach by its setting.
    pub blocks: bool,
    /// Whether a virtual machine in front of it enforces its rules by the user's wish.
    pub wall: bool,
    /// Whether what it sends and gets is being captured now.
    pub captured: bool,
    pub net: sealedoff_engine::appliances::NetStatus,
    /// What the page may show of its VPN file: the kind, the servers, and whether it asks for a
    /// login. The file itself never goes to the page.
    pub vpn: Option<sealedoff_engine::vpnfile::VpnInfo>,
    /// How many snapshots it keeps.
    pub retention: sealedoff_engine::snapshots::Retention,
    /// Whether it has a password of its own. The page then shows a key beside its name.
    pub own: bool,
    /// How it opens: `withSealedOff`, `touchIdEveryOpen` or `ownPassword`.
    pub opens: sealedoff_policy::Unlock,
    /// Numbers that the page shows only with Advanced on.
    pub advanced: Advanced,
    /// Its processors and memory. `None` for a Mac Space, whose size is in `mac`.
    pub size: Option<sealedoff_engine::size::SizeView>,
    /// The language its apps are in. `None` for a Mac Space, which has a setting of its own inside.
    pub language: Option<sealedoff_engine::language::LanguageView>,
    /// What only a Mac Space has. `None` for a Linux Space.
    pub mac: Option<MacView>,
    /// What only a persona has. `None` for any other Space.
    pub persona: Option<PersonaView>,
    /// For a Space made from a template that holds data: whether it began as a copy of that data,
    /// the GitHub project it was started for, the names of the apps that a restart brings, and why
    /// it can't be saved as a template itself (`None` if it can).
    pub from_data: bool,
    pub project: Option<String>,
    pub brings: Vec<String>,
    pub not_a_template: Option<sealedoff_engine::ready::NotATemplate>,
    /// Whether it can be cloned, with its files and without them.
    pub not_cloned: crate::clone::Cloning,
}

/// What only a persona has, for Social and for the persona's own page.
#[derive(Serialize)]
pub struct PersonaView {
    /// The answer to "Who is this?": `me`, `work`, `brand` or `private`.
    pub who: &'static str,
    /// The sites this persona is for.
    pub sites: Vec<SiteView>,
    /// The other personas whose sites see the same internet address as this one's, because both go
    /// online from the Mac's own address.
    pub shares: Vec<String>,
}

/// One of a persona's sites: the id that the engine keeps, and the name that the page shows.
#[derive(Serialize)]
pub struct SiteView {
    pub id: String,
    pub name: String,
}

/// What only a Mac Space has, for its card and its Details.
#[derive(Serialize)]
pub struct MacView {
    /// Whether macOS is installed in it, so that it can open.
    pub ready: bool,
    /// The version and build of macOS, once it is installed.
    pub macos: Option<String>,
    /// The steps of its setup (download, check, install). `None` when no setup runs.
    pub steps: Option<Vec<sealedoff_engine::monitor::Step>>,
    /// Whether its last setup failed. The card then offers "Set up again".
    pub failed: bool,
    /// The free room that the setup needed, in GB, if it failed because the Mac was too full.
    pub need_gb: Option<u64>,
    pub cpus: u32,
    pub memory_mb: u64,
    /// The size of its disk, in GB, and the bytes that the disk takes on this Mac now.
    pub disk_gb: u64,
    pub used: u64,
}

/// A Space that is paused to the disk. What is open in it is never part of this.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Aside {
    /// When it was paused, in seconds since 1970.
    pub at: u64,
    /// How much room the pause takes on the disk.
    pub bytes: u64,
    /// Whether macOS was updated since, which may keep the Space from coming back.
    pub doubtful: bool,
}

/// Work under way on a Space or a template. While it runs, another action on the same Space is
/// refused.
#[derive(Serialize, Clone)]
pub struct Busy {
    /// What is being done, as the key of its sentence, such as `busy.starting`.
    pub key: &'static str,
    /// The app it is done for, if it concerns one.
    pub app: Option<String>,
    /// How far it is. An app that opens is at `unlocking`, `starting`, `opening` or `slow`. A
    /// template's build can be `waiting` for its turn, `slow`, `offline` or `disk`.
    pub stage: Option<&'static str>,
    /// Whether the app was opened in a stopped Space, so that the steps include unlocking and
    /// starting it.
    pub from_locked: bool,
    /// How long the work has been going on, in milliseconds, at the time the page asked.
    pub for_ms: u64,
    /// When the work began.
    #[serde(skip)]
    pub since: std::time::Instant,
    /// The number of this mark. Only the one who set the mark takes it away again.
    #[serde(skip)]
    pub ticket: u64,
}

/// The number of the next mark.
static TICKETS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Returns what the engine is doing with a Space that the page has not marked. When the Mac locks,
/// Spaces are paused without the page.
fn turning(m: &SpaceManager, id: &str) -> Option<Busy> {
    use sealedoff_engine::pause::Turn;
    m.turning(id).map(|t| {
        Busy::new(match t {
            Turn::Pausing => "busy.pausing",
            Turn::Resuming => "busy.resuming",
        })
    })
}

impl Busy {
    /// Begins a mark for the work with the key `key`.
    pub fn new(key: &'static str) -> Busy {
        Busy {
            key,
            app: None,
            stage: None,
            from_locked: false,
            for_ms: 0,
            since: std::time::Instant::now(),
            ticket: TICKETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        }
    }
}

/// How many windows an app has open on the Mac.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct AppWindows {
    pub app: String,
    pub count: usize,
}

/// An open Space's windows on the What's running page. The titles are empty if this Space's windows
/// may not be named; the count is always there.
#[derive(Debug, PartialEq, Serialize)]
pub struct RunningWindows {
    pub count: usize,
    pub titles: Vec<String>,
}

impl RunningWindows {
    /// Counts `titles`, and keeps them only if the Space's windows may be `named`.
    pub fn of(titles: Vec<String>, named: bool) -> Self {
        Self {
            count: titles.len(),
            titles: if named { titles } else { Vec::new() },
        }
    }
}

/// What runs now, for the What's running page.
///
/// It has the last minute of every virtual machine from the monitor, and what the desktop session
/// knows of each open Space. Names, colours and waiting work are in the overview, which the page
/// already has.
#[derive(Serialize)]
pub struct Running {
    /// The Mac's processor cores and its memory in bytes. The page shows processor use as a share
    /// of all cores.
    pub cores: u32,
    pub memory: Option<u64>,
    pub vms: Vec<sealedoff_engine::monitor::Watched>,
    /// For each open Space, by its id: its windows, and the apps that were launched in it.
    pub windows: HashMap<String, RunningWindows>,
    pub launched: HashMap<String, Vec<String>>,
}

/// One window open in a Space, as the Space's card shows it. The title is text from inside the
/// Space: [`tidy_items`] tidies it, and the page shows it only as text.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct OpenItem {
    pub app: String,
    pub title: String,
}

/// What a stopped Space's card shows from last time. It is kept only for a Space for which the user
/// turned this on.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Remembered {
    /// When the Space was last seen with these windows open, in seconds since 1970.
    pub at: u64,
    pub items: Vec<OpenItem>,
}

/// The most windows that a card names, and the longest title it shows, in characters.
pub const ITEMS_SHOWN: usize = 3;
const TITLE_CHARS: usize = 80;

/// Turns a Space's open windows, given oldest first as pairs of app and title, into its card's
/// items.
///
/// Control characters are dropped, a title is cut to 80 characters, and only the newest three
/// windows are kept. A window with neither an app nor a title is left out. If `titles` is false,
/// because the Space may never be remembered, only the apps are named.
pub fn tidy_items(raw: Vec<(String, String)>, titles: bool) -> Vec<OpenItem> {
    let mut out: Vec<OpenItem> = raw
        .into_iter()
        .map(|(app, title)| OpenItem {
            app,
            title: tidy_title(&title, titles),
        })
        .filter(|i| !i.app.is_empty() || !i.title.is_empty())
        .collect();
    if out.len() > ITEMS_SHOWN {
        out.drain(..out.len() - ITEMS_SHOWN);
    }
    out
}

/// Returns `title` without control characters, cut to its longest length. If `titles` is false, it
/// returns nothing of it.
fn tidy_title(title: &str, titles: bool) -> String {
    if !titles {
        return String::new();
    }
    title
        .chars()
        .filter(|c| !c.is_control())
        .take(TITLE_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Returns whether what is open in Space `r` may be named or pictured.
///
/// It may not for a Mac Space, a throwaway, a Space that forgets, one with no internet, or one that
/// goes online through Tor or a VPN. For any other Space, the card still shows what was open last
/// time only if the user turned that on.
pub fn can_remember(r: &sealedoff_engine::SpaceRecord) -> bool {
    !r.disposable
        && !r.throwaway
        && !r.is_mac()
        && r.internet.own_address()
        && r.settings().network != Network::None
}

/// What a Space's own page shows under Now: every window open in it, and the sites it is connected
/// to.
///
/// If `named` is false, because the user turned on Hide details or the Space may never be
/// remembered, the page gets no title, no picture and no site's name, only the numbers and the
/// apps.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Now {
    pub id: String,
    pub named: bool,
    pub windows: Vec<NowWindow>,
    pub sites: Sites,
}

/// One open window under Now.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct NowWindow {
    /// The number that the Space's compositor gave the window.
    pub id: u32,
    pub app: String,
    pub title: String,
    /// How many frames the window has drawn, or `None` if no picture of it may be asked for. The
    /// page asks for a new picture only when this number changed.
    pub frame: Option<u64>,
}

/// The sites a Space is connected to now.
#[derive(Serialize, Debug, Default, PartialEq, Eq)]
pub struct Sites {
    /// How many different sites there are.
    pub count: usize,
    /// The sites themselves, the busiest first. Empty when they may only be counted.
    pub list: Vec<Site>,
}

/// One site and port that a Space is connected to now, with all its connections there added
/// together.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct Site {
    /// The site's name as the Space asked for it, or its address if it asked for that.
    pub site: String,
    pub port: u16,
    /// The bytes received and sent.
    pub down: u64,
    pub up: u64,
    /// How many seconds ago the oldest of its connections opened.
    pub secs: u64,
}

/// Turns a Space's open windows into the rows for Now, oldest first. Titles are tidied as on a
/// card, but no window is left out. A picture is offered only for a window that may be `named` and
/// has drawn something.
pub fn now_windows(raw: Vec<sealedoff_desktop_macos::OpenWindow>, named: bool) -> Vec<NowWindow> {
    raw.into_iter()
        .map(|w| NowWindow {
            id: w.id,
            app: w.app,
            title: tidy_title(&w.title, named),
            frame: (named && w.frame > 0).then_some(w.frame),
        })
        .collect()
}

/// Returns the sites that `connections` go to now.
///
/// Connections that have closed are left out, and those to the same site and port become one row.
/// If `named` is false, the sites are counted and their rows are left out.
pub fn now_sites(connections: &[sealedoff_engine::netview::Connection], named: bool) -> Sites {
    let mut list: Vec<Site> = Vec::new();
    for c in connections.iter().filter(|c| !c.closed) {
        let site = c.name.as_ref().unwrap_or(&c.addr);
        match list
            .iter_mut()
            .find(|s| s.site == *site && s.port == c.port)
        {
            Some(s) => {
                s.down = s.down.saturating_add(c.down);
                s.up = s.up.saturating_add(c.up);
                s.secs = s.secs.max(c.secs);
            }
            None => list.push(Site {
                site: site.clone(),
                port: c.port,
                down: c.down,
                up: c.up,
                secs: c.secs,
            }),
        }
    }
    // Two ports of one site are two rows, but they count as one site.
    let count = list
        .iter()
        .map(|s| s.site.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    if !named {
        list.clear();
    }
    list.sort_by(|a, b| {
        let of = |s: &Site| s.down.saturating_add(s.up);
        of(b).cmp(&of(a)).then_with(|| a.site.cmp(&b.site))
    });
    Sites { count, list }
}

/// What the page shows of a Space with Advanced on: numbers only.
#[derive(Serialize)]
pub struct Advanced {
    /// The bytes that its disk takes on the Mac. `None` for a Space that keeps nothing.
    pub volume: Option<u64>,
    pub memory_mb: Option<u64>,
    pub cpus: Option<u32>,
}

/// One line of the activity feed: something that crossed between two Spaces, or between a Space and
/// the Mac.
#[derive(Serialize)]
pub struct Event {
    /// The Space it came from, whose colour the line has, or `mac`.
    pub space: String,
    /// The key of the line's sentence in `words/en.js`, and the names and ids of both ends.
    pub what: String,
    pub from: String,
    pub to: String,
    pub from_id: String,
    pub to_id: String,
    /// When it happened, in seconds since 1970.
    pub at: u64,
    /// Whether the line offers "Always allow", which it does if the user was asked, and whether
    /// that is already on.
    pub can_always_allow: bool,
    pub always: bool,
    /// What kind of crossing "Always allow" would let through: `paste` or `file`.
    pub crossing: &'static str,
    /// For files: how many there were and their total size in bytes. Their names are not kept.
    pub count: Option<u32>,
    pub bytes: Option<u64>,
}

/// Returns the page's word for a kind of Space. A test of the page
/// (the Mac app) reads these words from here.
pub fn kind_key(k: sealedoff_engine::kinds::Kind) -> &'static str {
    use sealedoff_engine::kinds::Kind::*;
    match k {
        Money => "money",
        Work => "work",
        Personal => "personal",
        Coding => "code",
        Incognito => "incognito",
        Other => "other",
        Vault => "vault",
        Mac => "mac",
        Social => "social",
    }
}

/// Returns the page's word for one end of a crossing: `mac`, or the Space's id.
pub(crate) fn endpoint_id(e: &Endpoint) -> String {
    match e {
        Endpoint::Mac => "mac".into(),
        Endpoint::Space(id) => id.clone(),
    }
}

/// Reads what [`endpoint_id`] gives. An id that no Space has is not noticed here; the engine
/// refuses it.
pub(crate) fn endpoint(id: String) -> Endpoint {
    match id.as_str() {
        "mac" => Endpoint::Mac,
        _ => Endpoint::Space(id),
    }
}

/// Reads the page's word for a kind of crossing. Returns `None` for any other.
pub(crate) fn parse_crossing(kind: &str) -> Option<Crossing> {
    match kind {
        "paste" => Some(Crossing::Paste),
        "file" => Some(Crossing::File),
        _ => None,
    }
}

/// Describes Space `r` for the page.
///
/// `open` tells whether a Space is open in the desktop session, and `busy` holds the work under way
/// for each Space. What only the desktop session or the app's settings know (its windows, what
/// waits, what its card remembers) is left empty, for the caller to fill in.
fn space_view(
    m: &SpaceManager,
    r: &sealedoff_engine::SpaceRecord,
    open: &dyn Fn(&str) -> bool,
    busy: &HashMap<String, Busy>,
) -> Space {
    use sealedoff_engine::appliances::Internet;
    // The way to the internet, in the page's words.
    let chain: Vec<&'static str> = r.internet.appliances().iter().map(|k| k.key()).collect();
    let internet = match &r.internet {
        Internet::Normal => "normal",
        Internet::Off => "off",
        Internet::Airgapped => "airgapped",
        Internet::Through(_) => "through",
    };
    // What a restart would bring, and the size and language that Linux Spaces have.
    let size = m.size_view(&r.id);
    let language = m.language_view(&r.id);
    let (next_apps, next_start) = m.at_next_start(&r.id);
    Space {
        id: r.id.clone(),
        name: r.name.clone(),
        kind: kind_key(r.kind),
        color: r.color.key(),
        symbol: r.symbol.unwrap_or(r.kind.defaults().symbol).key(),
        microphone: sealedoff_engine::microphone::may_listen(r).map(|x| match x {
            sealedoff_engine::microphone::Microphone::Ask => "ask",
            sealedoff_engine::microphone::Microphone::Block => "block",
        }),
        protection: protection(&r.settings()),
        // A Mac Space has its one window in its VM's own process, so the desktop session does not
        // list it.
        open: open(&r.id) || (r.is_mac() && m.is_running(&r.id)),
        waits_for_room: m.waits_for_room(&r.id),
        behind: m.is_behind(&r.id),
        from_file: !m.file_opens(&r.id).is_empty(),
        busy: busy
            .get(&r.id)
            .cloned()
            .or_else(|| turning(m, &r.id))
            .map(|b| Busy {
                for_ms: b.since.elapsed().as_millis() as u64,
                ..b
            }),
        aside: m.paused(&r.id).map(|p| Aside {
            at: p.at,
            bytes: p.bytes,
            doubtful: m.pause_is_doubtful(&r.id),
        }),
        no_pause: m.no_pause(&r.id).ok().flatten(),
        with_mac: (r.own.is_some()
            || r.opens.unwrap_or(r.settings().unlock)
                == sealedoff_policy::Unlock::TouchIdEveryOpen)
            .then(|| match m.pauses_with_mac(&r.id) {
                true => "pauses",
                false => "stops",
            }),
        started_fresh: None,
        waiting: Vec::new(),
        windows: Vec::new(),
        items: Vec::new(),
        can_remember: can_remember(r),
        remembers: false,
        remembered: None,
        apps: r.apps_shown(),
        template: r.template.clone(),
        kits: r.kits.clone(),
        tools: m.tools_of(&r.id),
        services: m.services(&r.id).to_vec(),
        without_asking: r.without_asking,
        startup: r
            .startup
            .as_ref()
            .map(|s| if s.may_run() { "on" } else { "off" }),
        fresh: r.fresh,
        disposable: r.disposable,
        throwaway: r.throwaway,
        paused: m.is_paused(&r.id),
        links_to_throwaway: r.links_to_throwaway,
        keep_running: m.keeps_running(&r.id),
        keep_not_allowed: m.may_keep_running(&r.id).ok().flatten(),
        keep_waiting: m.keeps_running(&r.id) && !m.is_running(&r.id) && !m.left_stopped(&r.id),
        left_stopped: m.left_stopped(&r.id),
        allowlist: r.allowlist.clone(),
        blocked: r.blocked.clone(),
        pihole_allowed: r.pihole_allowed.clone(),
        next_apps,
        next_by_itself: false,
        next_start,
        internet,
        chain,
        blocks: m.rules_of(r).stops_some(),
        wall: r.wall,
        captured: m.captured(&r.id),
        net: m.network_status(&r.id),
        vpn: r.vpn.clone(),
        retention: r.retention.unwrap_or_default(),
        own: r.own.is_some(),
        opens: if r.own.is_some() {
            sealedoff_policy::Unlock::OwnPassword
        } else {
            r.opens.unwrap_or(r.settings().unlock)
        },
        advanced: Advanced {
            volume: (!r.disposable).then(|| m.volume_bytes(&r.id)),
            memory_mb: match &r.mac {
                Some(mac) => Some(mac.memory_mb),
                None => size.as_ref().map(|z| z.memory_mb),
            },
            cpus: match &r.mac {
                Some(mac) => Some(mac.cpus),
                None => size.as_ref().map(|z| z.cpus),
            },
        },
        // A persona whose record is damaged is shown as a private name with no sites.
        persona: r.is_persona().then(|| {
            let part = m.persona_part(&r.id).ok();
            PersonaView {
                who: part
                    .as_ref()
                    .map_or(sealedoff_engine::personas::Who::Private, |p| p.who)
                    .key(),
                sites: part
                    .map(|p| p.sites)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|id| SiteView {
                        name: sealedoff_engine::personas::site_name(&id),
                        id,
                    })
                    .collect(),
                shares: m.shares_address_with(&r.id),
            }
        }),
        size,
        language,
        // A Mac Space's own part, with how its setup is going.
        mac: r.mac.as_ref().map(|mac| {
            let up = m.mac_setting_up(&r.id);
            MacView {
                ready: mac.ready(),
                macos: mac.macos.clone(),
                steps: up.steps.map(|s| s.list()),
                failed: up.failed.is_some(),
                need_gb: up.need_mb.map(|mb| mb.div_ceil(1024)),
                cpus: mac.cpus,
                memory_mb: mac.memory_mb,
                disk_gb: mac.disk_bytes >> 30,
                used: m.volume_bytes(&r.id),
            }
        }),
        from_data: r.from_data,
        project: r.project.clone(),
        brings: m.restart_brings(&r.id),
        not_a_template: m.not_a_template(&r.id).ok().flatten(),
        not_cloned: crate::clone::Cloning::of(m, &r.id),
    }
}

/// Returns today's crossings for the activity feed, newest first, twenty at most.
fn events(m: &SpaceManager) -> Vec<Event> {
    let name = |e: &Endpoint| match e {
        Endpoint::Mac => "mac".to_string(),
        Endpoint::Space(id) => m
            .space(id)
            .map(|r| r.name.clone())
            .unwrap_or_else(|| id.clone()),
    };
    m.activity(crate::util::day_start(crate::util::unix_now()))
        .into_iter()
        .rev()
        .take(20)
        .map(|e: FeedEntry| {
            // The entry's key tells whether files crossed or text, and whether the user was asked.
            let files = e.key.starts_with("feed.files.") || e.key.starts_with("feed.project");
            let asked = e.key == "feed.paste.askedAllowed"
                || e.key == "feed.paste.asked"
                || e.key == "feed.paste.macAsked"
                || e.key == "feed.files.copiedAsked"
                || e.key == "feed.files.movedAsked";
            let kind = if files {
                Crossing::File
            } else {
                Crossing::Paste
            };
            Event {
                crossing: if files { "file" } else { "paste" },
                count: e.count,
                bytes: e.bytes,
                space: endpoint_id(&e.from),
                what: e.key.clone(),
                from: name(&e.from),
                to: name(&e.to),
                from_id: endpoint_id(&e.from),
                to_id: endpoint_id(&e.to),
                at: e.at,
                // Some answers can't be given for good. A paste between two personas asks every
                // time, and so do the copies of some Spaces on their way to the Mac.
                can_always_allow: asked
                    && (files
                        || !(m.between_personas(&e.from, &e.to)
                            || m.asks_every_time(&e.from, &e.to))),
                always: asked && m.always_allowed(kind, &e.from, &e.to),
            }
        })
        .collect()
}

/// Gathers everything the page draws, from one look at the engine.
///
/// `open` tells whether a Space is open in the desktop session, `busy` holds the work under way for
/// each Space, `work` is the line of jobs, and `touch_id` is whether opening asks for Touch ID. The
/// fields that need the app's settings or the desktop session stay empty; the `overview` command
/// fills them.
pub fn overview(
    m: &SpaceManager,
    open: &dyn Fn(&str) -> bool,
    busy: &HashMap<String, Busy>,
    work: &sealedoff_engine::jobs::Snapshot,
    touch_id: bool,
) -> Overview {
    let space = |r: &sealedoff_engine::SpaceRecord| space_view(m, r, open, busy);
    let spaces: Vec<Space> = m.spaces().map(space).collect();
    let setups: Vec<Space> = m.set_ups().map(space).collect();
    Overview {
        throwaway_apps: m.throwaway_apps(),
        ended: Vec::new(),
        mac_limit: m.mac_limit(),
        host_cores: m.host().cores,
        memory_choices: sealedoff_engine::size::memory_choices(m.host()),
        cpu_choices: sealedoff_engine::size::cpu_choices(m.host()),
        languages: sealedoff_protocol::languages::LANGUAGES
            .iter()
            .map(|l| l.tag)
            .collect(),
        mac_keeps_mb: m.host().memory_mb.saturating_sub(m.host().most_mb()),
        persona_sites: sealedoff_engine::personas::SITES
            .iter()
            .map(|s| SiteView {
                id: s.id.into(),
                name: s.name.into(),
            })
            .collect(),
        persona_whos: sealedoff_engine::personas::Who::ALL
            .into_iter()
            .map(|w| {
                let how = match w.internet() {
                    sealedoff_engine::appliances::Internet::Normal => "normal",
                    _ => "tor",
                };
                (w.key(), how)
            })
            .collect(),
        touch_id,
        spaces,
        setups,
        drafts: crate::ready::templates_of(m.drafts(), work),
        copies: Vec::new(),
        last_template: None,
        events: events(m),
        templates: crate::ready::templates_of(m.templates(), work),
        catalog_at: m.catalog_at(),
        catalog: m.catalog_status(),
        kind_templates: sealedoff_engine::kinds::Kind::ALL
            .into_iter()
            .map(|k| (kind_key(k), SpaceManager::default_template(k)))
            .collect(),
        kinds: sealedoff_engine::kinds::Kind::ALL
            .into_iter()
            .map(kind_key)
            .collect(),
        colors: Color::ALL
            .into_iter()
            .map(|c| ColorShades {
                key: c.key(),
                light: hex(c.light()),
                dark: hex(c.dark()),
            })
            .collect(),
        symbols: Symbol::ALL.into_iter().map(Symbol::key).collect(),
        kind_looks: sealedoff_engine::kinds::Kind::ALL
            .into_iter()
            .map(|k| KindLook {
                kind: kind_key(k),
                name: k.its_name(),
                color: m.suggested_color(k).key(),
                symbol: k.defaults().symbol.key(),
                protection: protection(&k.defaults().level.settings()),
                forgets: k.defaults().disposable,
                cpus: sealedoff_engine::kinds::MAC_CPUS,
                memory_mb: sealedoff_engine::kinds::MAC_MEMORY_MB,
            })
            .collect(),
        queued: Vec::new(),
        activity: Default::default(),
        airgapped_protection: protection(&sealedoff_policy::Settings::airgapped()),
    }
}

/// Reads the page's word for a kind of Space. Returns `None` for any other.
pub fn parse_kind(s: &str) -> Option<sealedoff_engine::kinds::Kind> {
    sealedoff_engine::kinds::Kind::ALL
        .into_iter()
        .find(|k| kind_key(*k) == s)
}

/// Returns [`overview`] as the app has it now. The menu bar panel and an assistant's requests use
/// it, so that they say what the page says. The caller holds the engine's lock and passes the
/// engine in.
pub(crate) fn overview_now(app: &crate::engine::App, m: &SpaceManager) -> Overview {
    let busy = app.busy.lock().unwrap().clone();
    let open = |id: &str| app.desktop.space(id).is_some();
    overview(m, &open, &busy, &app.jobs.snapshot(), app.touch_id)
}

/// Returns whether Space `s` can't be opened yet: its template was never built, or macOS is not
/// installed in it.
pub(crate) fn not_ready(o: &Overview, s: &Space) -> bool {
    match &s.mac {
        Some(mac) => !mac.ready,
        None => {
            s.fresh
                && o.templates
                    .iter()
                    .any(|x| Some(&x.info.id) == s.template.as_ref() && x.info.apps.is_none())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each word sent to the page is read back as the same answer, and the presets give the words
    /// expected.
    #[test]
    fn every_answer_has_a_key_and_parses_back() {
        // The page sends its answers back in these words.
        use sealedoff_policy::Verdict;
        for n in [Network::Direct, Network::Allowlist, Network::None] {
            assert_eq!(parse_access(access_key(n)), Some(n));
        }
        for v in [Verdict::Allow, Verdict::Ask, Verdict::Block] {
            assert_eq!(parse_verdict(verdict_key(v)), Some(v));
        }
        assert_eq!(
            (parse_access("loose"), parse_verdict("maybe")),
            (None, None)
        );
        let p = protection(&sealedoff_policy::Level::LockedDown.settings());
        assert_eq!(
            (p.access, p.copy_out, p.files, p.paste_in, p.sound),
            ("list", "block", "ask", "allow", true)
        );
        let a = protection(&sealedoff_policy::Settings::airgapped());
        assert_eq!(
            (a.access, a.paste_in, a.clipboard_clears_after),
            ("none", "ask", Some(30))
        );
        assert!(!a.sound, "an airgapped Space has no sound card");
    }

    /// The page has a line `promise.<kind>` in `words/en.js` for each of these words.
    #[test]
    fn kinds_match_the_promise_keys() {
        // The page's own tests check its table against the words here.
        let keys: Vec<_> = sealedoff_engine::kinds::Kind::ALL
            .into_iter()
            .map(kind_key)
            .collect();
        assert_eq!(
            keys,
            [
                "money",
                "work",
                "personal",
                "code",
                "incognito",
                "other",
                "vault",
                "mac",
                "social"
            ]
        );
    }

    /// A card shows at most three windows with titles cut to 80 characters and no control
    /// characters. A Space that may not be remembered shows its apps only.
    #[test]
    fn a_cards_items_are_tidied() {
        let raw = |n: usize| -> Vec<(String, String)> {
            (0..n)
                .map(|i| ("app".to_string(), format!("t{i}\u{7}\n{}", "x".repeat(200))))
                .collect()
        };
        let items = tidy_items(raw(5), true);
        assert_eq!(items.len(), ITEMS_SHOWN);
        assert!(
            items[0].title.starts_with("t2x") && items[2].title.starts_with("t4x"),
            "the newest three"
        );
        assert!(items
            .iter()
            .all(|i| i.title.chars().count() == 80 && !i.title.chars().any(char::is_control)));
        let apps = tidy_items(raw(2), false);
        assert!(apps.iter().all(|i| i.title.is_empty() && i.app == "app"));
        assert!(tidy_items(vec![(String::new(), " \n".into())], true).is_empty());
    }

    /// Only a Space that keeps its files and goes online from the Mac's own address may be named
    /// and pictured.
    #[test]
    fn a_space_that_shows_names_only_is_never_named_or_pictured() {
        let r = |more: serde_json::Value| -> sealedoff_engine::SpaceRecord {
            let mut v = serde_json::json!({
                "id": "work", "name": "Work", "kind": "Work", "level": "Standard",
                "color": "blue", "disposable": false,
            });
            v.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            serde_json::from_value(v).unwrap()
        };
        let plain = r(serde_json::json!({}));
        assert!(can_remember(&plain));
        assert!(!can_remember(&r(serde_json::json!({ "disposable": true }))));
        assert!(!can_remember(&sealedoff_engine::SpaceRecord {
            throwaway: true,
            ..plain.clone()
        }));
        assert!(!can_remember(&sealedoff_engine::SpaceRecord {
            protection: sealedoff_policy::Level::NoInternet.settings(),
            ..plain.clone()
        }));
        use sealedoff_engine::appliances::{ApplianceKind, Internet};
        for internet in [
            Internet::Off,
            Internet::Airgapped,
            Internet::Through(vec![ApplianceKind::Tor]),
            Internet::Through(vec![ApplianceKind::Vpn]),
        ] {
            assert!(!can_remember(&sealedoff_engine::SpaceRecord {
                internet,
                ..plain.clone()
            }));
        }
    }

    /// What's running counts every window, also when the titles are withheld.
    #[test]
    fn whats_running_withholds_titles_and_still_counts() {
        let titles = || vec!["Bank".to_string(), "Mail".to_string()];
        assert_eq!(RunningWindows::of(titles(), true).titles, titles());
        let withheld = RunningWindows::of(titles(), false);
        assert_eq!((withheld.count, withheld.titles.len()), (2, 0));
    }

    /// Now lists every window, and offers a picture only of a window that may be named and has
    /// drawn something.
    #[test]
    fn now_lists_every_window_and_withholds_titles_and_pictures_together() {
        let raw = || -> Vec<sealedoff_desktop_macos::OpenWindow> {
            (0..5)
                .map(|i| sealedoff_desktop_macos::OpenWindow {
                    id: i,
                    app: "app".into(),
                    title: format!("t{i}\u{7}"),
                    frame: i as u64,
                })
                .collect()
        };
        let named = now_windows(raw(), true);
        assert_eq!(named.len(), 5, "no limit of three");
        assert_eq!(named[4].title, "t4");
        assert_eq!((named[0].frame, named[4].frame), (None, Some(4)));
        let apps = now_windows(raw(), false);
        assert!(apps
            .iter()
            .all(|w| w.title.is_empty() && w.frame.is_none() && w.app == "app"));
    }

    /// Connections to one site and port become one row, the busiest first; a Space that may not be
    /// named gives only the count.
    #[test]
    fn now_joins_a_sites_connections_busiest_first_or_only_counts_them() {
        let c =
            |name: Option<&str>, port, down, secs, closed| sealedoff_engine::netview::Connection {
                id: 1,
                name: name.map(Into::into),
                addr: "192.0.2.1".into(),
                port,
                udp: false,
                up: 1,
                down,
                secs,
                circuit: None,
                remote: None,
                connecting: false,
                closed,
            };
        let all = [
            c(Some("a.example"), 443, 10, 5, false),
            c(Some("b.example"), 443, 50, 2, false),
            c(Some("a.example"), 443, 10, 90, false),
            c(Some("a.example"), 80, 1, 1, false),
            c(None, 443, 5, 1, false),
            c(Some("gone.example"), 443, 999, 1, true),
        ];
        let s = now_sites(&all, true);
        assert_eq!(s.count, 3);
        let rows: Vec<_> = s
            .list
            .iter()
            .map(|x| (x.site.as_str(), x.port, x.down, x.secs))
            .collect();
        assert_eq!(
            rows,
            [
                ("b.example", 443, 50, 2),
                ("a.example", 443, 20, 90),
                ("192.0.2.1", 443, 5, 1),
                ("a.example", 80, 1, 1)
            ]
        );
        let counted = now_sites(&all, false);
        assert_eq!((counted.count, counted.list.len()), (3, 0));
    }
}
