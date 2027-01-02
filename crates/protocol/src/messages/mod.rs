// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lists every message between a Space and the Mac: [`GuestMsg`] from the Space, [`HostMsg`] from
//! the Mac.
//!
//! How it works:
//! - There are three connections. The *control connection* goes to the agent, and carries requests
//!   and their answers. The *watch connection* also goes to the agent, which reports there what
//!   nobody asked for: a file to send, a link to open, the memory that is left. The *window
//!   connection* goes to the compositor, for windows, input and the clipboard.
//! - A comment here names the message that answers, or says that nothing does. A sender does not
//!   wait on the watch and window connections; there a number (`request`, `transfer`) ties an
//!   answer to its question.
//! - Older requests are answered with [`GuestMsg::Notification`], whose title says what the answer
//!   is about.
//! - What is longer than one frame goes in parts, and `last` marks the final one.
//!
//! A message is sent under its number, which is its place in the list. So a new one goes at the
//! end, and changing or moving one needs a new [`crate::VERSION`]. A Space may run an agent that is
//! older than the app. It cannot decode a message that it does not know, and closes the connection:
//! the Mac sends a newer message only to an agent or a compositor known to take it.
//!
//! The files:
//! - `window.rs`: windows, keys, the pointer, and composed text.
//! - `text.rs`: what a line, a file name, a link or a clipboard type may hold.
//! - `files.rs`: files that are sent, or opened in a throwaway.
//! - `project.rs`: a project that comes from the Mac whole.
//! - `apps.rs`: installed apps, the catalog, packages.
//! - `kits.rs`: the files and downloads of a kit.
//! - `services.rs`: programs that run in the background, such as Docker.
//! - `appliance.rs`: appliances, network rules, and the probes that check a network.
//! - `validate.rs`: what each message may hold, in one place.
//!
//! Where it fits:
//! - The guest's side is `crates/guest-agent/src/agent.rs` and `crates/guest-compositor`.
//! - The Mac's side is `crates/engine/src/session.rs` for the control connection, and
//!   `crates/desktop-macos` for the other two (`elsewhere.rs`, `events.rs`).
//!   `crates/engine/src/appliances/guard.rs` talks to the appliances.

mod appliance;
mod apps;
mod files;
mod kits;
mod project;
mod services;
mod startup;
mod text;
mod validate;
mod window;

pub use appliance::*;
pub use apps::*;
pub use files::*;
pub use kits::*;
pub use project::*;
pub use services::*;
pub use startup::*;
pub use text::*;
pub use validate::*;
pub use window::*;

use crate::keymap::KeyChars;
use serde::{Deserialize, Serialize};

/// A message from a guest to the Mac. The agent sends it, or the compositor where the comment says
/// so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuestMsg {
    /// The agent's greeting, the first message on every connection to it. On the control connection
    /// the Mac answers with `HelloAck`, on the watch connection with `Watch`. `agent` is the
    /// agent's name and version; it is shown, and never trusted.
    Hello {
        agent: String,
    },
    /// From the compositor: an app opened a window. When the Mac connects, the compositor sends
    /// this for every window that is already open. Nothing answers it.
    ///
    /// A window has two places for its picture, its slots, one behind the other in the display
    /// memory: slot 0 at byte `offset`, slot 1 at `offset + width * height * 4`. The Mac checks
    /// that both lie inside the memory and clear of every other window.
    WindowCreated {
        window: u32,
        width: u32,
        height: u32,
        offset: u64,
        title: String,
    },
    /// From the compositor: a new picture of the window is in `slot`, and `rects` are the parts
    /// that changed. It is sent after each drawn frame. Nothing answers it.
    WindowDamage {
        window: u32,
        slot: u32,
        rects: Vec<Rect>,
    },
    /// From the compositor: the window is gone, because its app closed it or because the display
    /// memory has no room for its new size. Nothing answers it.
    WindowClosed {
        window: u32,
    },
    /// From the compositor: an app copied something, in the types `mime_types`. The Mac answers
    /// with `ClipboardRequest` if the user has just copied in this Space, the Space's settings let
    /// text out, and one of the types is text; otherwise nothing answers it. `bytes` is 0, because
    /// the compositor does not know the length.
    ClipboardOffer {
        mime_types: Vec<String>,
        bytes: u64,
    },
    /// The answer to an older request. `title` says what it is about: "launch", "install", "open",
    /// "links", "file", "system" or "catalog". `body` says how it went, in words that begin in a
    /// way the Mac knows ("saved …", "changed").
    ///
    /// With the title "progress" it answers nothing: during long work it comes every 15 seconds and
    /// shows that the agent is alive.
    Notification {
        title: String,
        body: String,
    },
    /// Answers `Ping`, with the same number.
    Pong {
        seq: u64,
    },
    /// From the compositor: a window has a new size, because the user resized it (`Resize`) or its
    /// app did. It is the same window with two new slots, laid out and checked as for
    /// `WindowCreated`. Nothing answers it.
    WindowResized {
        window: u32,
        width: u32,
        height: u32,
        offset: u64,
    },
    /// From the compositor: the next part of the copied text, answering `ClipboardRequest`. When
    /// there is nothing to give, one empty part comes with `last` set.
    ClipboardData {
        request: u32,
        data: Vec<u8>,
        last: bool,
    },
    /// The next part of the list of apps in this image, answering `ListApps`.
    Apps {
        apps: Vec<InstalledApp>,
        last: bool,
    },
    /// The next part of the repository's list of apps, answering `FetchCatalog`. The agent makes it
    /// from Alpine's AppStream files, and leaves out what the signed package index does not have.
    /// `Icons` follow the last part. If the list cannot be made, a `Notification` titled "catalog"
    /// comes instead and says why.
    Catalog {
        entries: Vec<CatalogEntry>,
        last: bool,
    },
    /// The next part of the icons for the apps in the catalog, after the last `Catalog`. They are
    /// plain pixels: the agent has decoded the images, so the Mac reads no image format.
    Icons {
        icons: Vec<AppIcon>,
        last: bool,
    },
    /// From a builder: how far its present step has come, at most about four times a second while
    /// `FetchCatalog`, `SystemChange`, `SystemUpgrade` or `Translations` runs. The Mac shows it as
    /// a progress bar and trusts it for nothing else. Nothing answers it.
    Progress {
        stage: Stage,
        done: u64,
        total: u64,
    },
    /// On the watch connection: an app of this Space asks to open a file or a link in a throwaway.
    /// The Mac decides, and may ask the user. For a file it then asks for the content with
    /// `FileRequest`. In the end it answers with `OpenAnswer`.
    OpenElsewhere {
        request: u32,
        what: Elsewhere,
    },
    /// The next part of the file of `request`, answering `FileRequest`. If the file can no longer
    /// be read, the parts end early, and the Mac refuses a file that is shorter than announced.
    FileData {
        request: u32,
        data: Vec<u8>,
        last: bool,
    },
    /// On the watch connection: the user chose *Copy* or *Move* in Files. `entries` is the next
    /// part of the list of files and folders, with names, sizes and dates but no content. After the
    /// last part the Mac asks the user where they should go. It answers with `SendPull` when they
    /// chose, or with `SendCancel` when nothing is to be sent.
    SendOffer {
        request: u32,
        mode: SendMode,
        entries: Vec<SendEntry>,
        last: bool,
    },
    /// The next part of one file of `request`, answering `SendPull`. `index` is the file's place in
    /// the offer, and `last` ends that file. The files come in the order of the offer.
    SendData {
        request: u32,
        index: u32,
        data: Vec<u8>,
        last: bool,
    },
    /// Answers `SendFinish`: `ok` says, for a move, whether every file was deleted. It also answers
    /// a `SendPull` that cannot be done, with `ok` false.
    SendFinished {
        request: u32,
        ok: bool,
    },
    /// From the Space that receives a send, answering `ReceiveCommit`: whether all of it is in
    /// place, and the names that the first [`MAX_BATCH`] top-level files and folders got. A name
    /// that was taken has a number added.
    Received {
        transfer: u32,
        ok: bool,
        names: Vec<String>,
    },
    /// Answers `Room`: how many bytes a send into this Space may use. The reserve
    /// ([`SEND_RESERVE`]) is already taken off.
    Room {
        free: u64,
    },
    /// From an appliance: its present state, answering `ApplianceStart`, `ApplianceStatus` and
    /// `Hold`.
    ApplianceState(ApplianceState),
    /// From a Tor or VPN appliance, answering `ExitCheck`: what check.torproject.org said about the
    /// way its traffic leaves.
    ExitChecked {
        /// Whether the service saw the request come from a Tor exit.
        is_tor: bool,
        /// The address that the service saw, or what went wrong.
        detail: String,
    },
    /// From a Space, answering `NetProbe`: what the probe found.
    Probed {
        /// Whether the probe found what it should: an answer, or for `Probe::Leaks` none.
        ok: bool,
        /// What was seen (an address, "no answer"), for *Advanced* only.
        detail: String,
    },
    /// From an appliance, answering `ApplianceFlows`: the connections it carries now, and for a Tor
    /// gateway the circuits that Tor has built. They are only shown.
    ApplianceFlows {
        flows: Vec<FlowInfo>,
        circuits: Vec<Circuit>,
    },
    /// From a Pi-hole, answering `ApplianceStopped`. It is only shown.
    ApplianceStopped {
        /// How many lookups it has stopped since it started.
        count: u64,
        /// The last names it stopped, the newest last.
        recent: Vec<String>,
        /// For how many more seconds its filter is paused; 0 when it is not.
        paused_secs: u32,
    },
    /// Answers `Device`, once the Space has looked for the device.
    DeviceReady {
        /// Whether the Space's user can use the device.
        found: bool,
        /// For a drive, whether its files could be opened.
        readable: bool,
    },
    /// Answers `DeviceLeaving`: whether the Space finished with the device, which for a drive means
    /// that everything is written and the drive is closed.
    DeviceDone {
        clean: bool,
    },
    /// On the watch connection: how much memory the user's programs may use, and how much of it is
    /// left. The agent sends it when the numbers have changed, and every few seconds in any case.
    /// The Mac may answer with `MemorySize` when the Space should have another size.
    Memory {
        total_mb: u32,
        available_mb: u32,
    },
    /// On the watch connection: the memory ran out, and a program was closed. `name` is the program
    /// that used most; it is empty when the kernel closed one by itself. Nothing answers it.
    MemoryClosed {
        name: String,
    },
    // From the compositor, first on each connection: it knows `KeyTable`, `Focus`, `Preedit` and
    // `Commit`. The Mac answers with `Keymap` and `KeyTable`, and with `Focus` if one of the
    // Space's windows has the keyboard. A compositor that does not send this is an older one and
    // gets none of the four, since it would close the connection over them.
    TakesText,
    /// From the compositor: what the app in `window` does with composed text now, and where its
    /// text cursor is. It is sent when that changes. The Mac lets the input method work by it.
    /// Nothing answers it.
    TextField {
        window: u32,
        field: TextField,
    },
    /// Answers the last `HomeBytes`. `code` is the rule of the Space file format that the files
    /// broke (`SF-…`), and is empty when all of them are in the home.
    HomeUnpacked {
        code: String,
    },
    /// The next part of the packed home, answering one `HomePull`. The Mac drops a part that it did
    /// not ask for.
    HomeData {
        data: Vec<u8>,
        last: bool,
    },
    /// Follows the last `HomeData` without being asked for: how the packing went. It holds no
    /// names.
    HomePacked {
        /// The rule that the packing broke (`SF-…`); empty when all of the home was packed.
        code: String,
        entries: u64,
        bytes: u64,
        /// How many things were left out because a Space file cannot hold them.
        left_out: u64,
    },
    /// From a builder: the next part of the list of packages that `SystemUpgrade` changed. The
    /// `Notification` that answers `SystemUpgrade` comes after the last part. The list is empty
    /// when nothing changed, and is used for the screen and the Audit log only.
    Updated {
        changes: Vec<PackageChange>,
        last: bool,
    },
    /// Answers `ProjectDone`: how the project's arrival ended.
    ProjectEnded(ProjectEnd),
    /// Answers `Abilities`: what this agent can do beyond the messages that every agent knows. The Mac
    /// passes over a name that it doesn't know.
    Abilities {
        known: Vec<String>,
    },
    /// On the watch connection: how the Space's services are doing. It is sent when that changes, and
    /// when the connection is made. The Mac answers nothing.
    Services {
        list: Vec<ServiceInfo>,
    },
    /// Answers `ServiceEmpty`: whether everything the service kept is gone.
    ServiceEmptied {
        ok: bool,
    },
    /// From a builder: the next part of the list of packages that `FetchTools` asked for. The last
    /// part ends it.
    Tools {
        entries: Vec<ToolEntry>,
        last: bool,
    },
    /// Every file is on the disk. The answer to `WriteOut`.
    WrittenOut,
    /// Answers `StartupRun`, `StartupCheck` and `StartupAsk`: how that run is doing, and a part of
    /// what it printed. `from` is where this part begins in all that was kept, and `more` says that
    /// more of it is there already. `exit` counts only when the state is `Ended`. `cut` says that it
    /// printed more than is kept.
    Startup {
        what: StartupWhat,
        state: StartupState,
        exit: i32,
        seconds: u32,
        from: u32,
        output: Vec<u8>,
        more: bool,
        cut: bool,
    },
}

/// A message from the Mac to a guest. It goes to the agent, or to the compositor where the comment
/// says so. Each of the two ignores the messages that are meant for the other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    /// Answers the agent's `Hello` on a control connection. `session` is a number that says who on
    /// the Mac opened it. Nothing answers it.
    HelloAck {
        session: u64,
    },
    /// To the compositor: a key went down or up in `window`. `code` is Linux's number for the key
    /// ([`crate::evdev`]). Nothing answers it.
    Key {
        window: u32,
        code: u32,
        state: KeyState,
    },
    /// To the compositor: where the pointer is, in the window's pixels, and which buttons are down
    /// (1 left, 2 right, 4 middle, added up). Nothing answers it.
    Pointer {
        window: u32,
        x: u32,
        y: u32,
        buttons: u32,
    },
    /// To the compositor: the user gave the window a new size. The app decides what it does with
    /// it; once it has drawn at another size, `WindowResized` follows.
    Resize {
        window: u32,
        width: u32,
        height: u32,
    },
    /// To the compositor: the user closed the window. The app is asked to close it, and may ask the
    /// user something first; `WindowClosed` follows when the window is gone.
    Close {
        window: u32,
    },
    /// Installs what one of the self-tests needs. The app does not send it, and only an image built
    /// for the self-tests does anything on it. Answered with a `Notification` titled "install".
    Install {
        app_id: String,
    },
    /// Starts an installed app by its id, never by a command. Answered with a `Notification` titled
    /// "launch".
    Launch {
        app_id: String,
    },
    /// Asks whether the agent still answers; the self-tests measure with it. Answered with `Pong`.
    Ping {
        seq: u64,
    },
    /// Closes the apps, writes everything to the disk and powers the virtual machine off. It is
    /// sent when a Space, an appliance or a builder is to stop. Nothing answers it: the machine
    /// ends.
    Shutdown,
    /// To the compositor: the user scrolled over `window`, by this many pixels. A positive number
    /// moves the content up or to the left, as in Wayland. Nothing answers it.
    Scroll {
        window: u32,
        dx: i32,
        dy: i32,
    },
    /// To the compositor, when a Space opens: how many pixels the Mac's screen has for each point
    /// (2 on a Retina display). Apps draw at this scale. Sizes and positions in messages stay in
    /// pixels. Nothing answers it.
    Scale {
        scale: u32,
    },
    /// To the compositor: the user pinches on the trackpad, to zoom. `scale` compares with the
    /// start of the pinch, in thousandths: 1000 is unchanged. Nothing answers it.
    Pinch {
        window: u32,
        phase: PinchPhase,
        scale: u32,
    },
    /// To the compositor, when a Space opens, when the Mac's keyboard layout changes, and after
    /// `TakesText`: the nearest layout that xkb knows, by name (`de`, variant `mac`). A `Key` names
    /// a place on the keyboard, and the layout says which character it types. Nothing answers it.
    Keymap {
        layout: String,
        variant: String,
    },
    /// To the compositor, right after a `ClipboardOffer`: give the copied text in the type `mime`.
    /// The Mac asks once for each copy, and never when the Space's settings block copying out.
    /// Answered with `ClipboardData`.
    ClipboardRequest {
        request: u32,
        mime: String,
    },
    /// To the compositor: the next part of a text that the user pastes into this Space from
    /// elsewhere. After the last part the Space's clipboard offers the text in `mime_types`, and
    /// the Mac presses Ctrl+V with `Key`. Nothing answers it.
    ClipboardSet {
        request: u32,
        mime_types: Vec<String>,
        data: Vec<u8>,
        last: bool,
    },
    /// To a builder: adds and removes packages, by name. Answered with a `Notification` titled
    /// "system": "changed", or what went wrong.
    SystemChange {
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Asks which apps this image holds, after a build. Answered with `Apps`.
    ListApps,
    /// Asks for the repository's list of apps and their icons. Answered with `Catalog` and then
    /// `Icons`, or with a `Notification` titled "catalog" that says what went wrong.
    FetchCatalog,
    /// To a builder: brings every package up to date. Answered with `Updated`, and then with a
    /// `Notification` titled "system": "changed" or "unchanged". When it fails, only the
    /// `Notification` comes and says why.
    SystemUpgrade,
    /// Makes this connection the watch connection: from now on the agent sends its `OpenElsewhere`,
    /// `SendOffer`, `Memory` and `MemoryClosed` here. Nothing answers it.
    Watch,
    /// Asks for the file of an `OpenElsewhere`, once the Space's settings and the user allow it.
    /// Answered with `FileData`; a request that the agent no longer knows is not answered.
    FileRequest {
        request: u32,
    },
    /// Answers `OpenElsewhere`: whether the file or link was opened in a throwaway. The agent
    /// passes it on to the program that asked, and answers nothing.
    OpenAnswer {
        request: u32,
        opened: bool,
    },
    /// To a throwaway: the next part of a file for it, which the agent saves read-only in
    /// Downloads. `first` begins the file. After the last part a `Notification` titled "file" says
    /// "saved …" or what went wrong.
    PutFile {
        name: String,
        data: Vec<u8>,
        first: bool,
        last: bool,
    },
    /// Opens a file that came with `PutFile`, in the app for its type. Answered with a
    /// `Notification` titled "open".
    OpenFile {
        name: String,
    },
    /// Opens a link in the Space's browser. Answered with a `Notification` titled "open".
    OpenLink {
        url: String,
    },
    /// Turns *Open links in a new throwaway* on or off (PO-3): whether the links clicked in this
    /// Space's apps become an `OpenElsewhere`. It is sent when a Space with this setting opens and
    /// when the setting changes. Answered with a `Notification` titled "links".
    LinkRule {
        on: bool,
    },
    /// To the Space that offered a send: send the content of its files now, in the order of the
    /// offer. Answered with `SendData`, or with `SendFinished` when that is not possible.
    SendPull {
        request: u32,
    },
    /// To the Space that offered a send: stop sending it and forget it. No file is deleted. Nothing
    /// answers it.
    SendCancel {
        request: u32,
    },
    /// To the Space that offered a send: the target has everything. With `delete`, for a move, the
    /// files are deleted now. Answered with `SendFinished`.
    SendFinish {
        request: u32,
        delete: bool,
    },
    /// To the Space that receives a send, on a control connection of its own: files will come for
    /// the folder `From other Spaces/<from>/`. They are written to a hidden folder until
    /// `ReceiveCommit`. Nothing answers it: what fails here is reported by `Received`.
    ReceiveStart {
        transfer: u32,
        from: String,
    },
    /// The next file or folder of `transfer`. The content of a file follows as `ReceiveData`.
    /// Nothing answers it.
    ReceiveEntry {
        transfer: u32,
        /// The path under the folder of the send, as plain names.
        path: Vec<String>,
        folder: bool,
        /// When it was last changed, in seconds since 1970.
        modified: u64,
    },
    /// The next part of the file that the last `ReceiveEntry` began. Nothing answers it.
    ReceiveData {
        transfer: u32,
        data: Vec<u8>,
        last: bool,
    },
    /// Everything of `transfer` has arrived: write it to the disk and move it to its place.
    /// Answered with `Received`.
    ReceiveCommit {
        transfer: u32,
    },
    /// Gives up `transfer`: everything written for it is deleted. Nothing answers it.
    ReceiveAbort {
        transfer: u32,
    },
    /// Asks how much room the home has for a send. Answered with `Room`.
    Room,
    /// Opens Files at a folder of the home, or at a file, which is then selected in its folder. An
    /// empty `path` is the home itself. Answered with a `Notification` titled "open".
    OpenFiles {
        path: Vec<String>,
    },
    /// To an appliance: take up `role`, and carry the network frames that arrive on vsock port
    /// [`APPLIANCE_PORT`]. It is the first message after the greeting. If it is sent again, only
    /// the rules change. Answered with `ApplianceState`.
    ApplianceStart {
        role: ApplianceRole,
        /// Everything, now that the Space's firewall alone decides what it may reach.
        rules: NetRules,
        /// Whether it keeps its state (Tor's entry guards) on its own disk.
        keeps: bool,
        /// Whether it is the last one before the internet. If it is not, it hands its traffic to
        /// the next appliance.
        last: bool,
        /// The VPN's file for a VPN appliance; for the local test server, the files of its servers.
        vpn: Option<VpnSetup>,
    },
    /// Not sent any more: the Space's firewall gets its rules in `ApplianceFirewalls`. It keeps its
    /// place in the list.
    ApplianceRules {
        rules: NetRules,
    },
    /// Asks an appliance for its state. Answered with `ApplianceState`.
    ApplianceStatus,
    /// To a Tor or VPN appliance: ask check.torproject.org how its traffic leaves. Answered with
    /// `ExitChecked`, after up to a minute of "progress" messages.
    ExitCheck,
    /// To an appliance: stop the service, so that nothing can leave through it (`true`), or let it
    /// go on. The network's checks use it to see that nothing leaves another way. Answered with
    /// `ApplianceState`.
    Hold {
        hold: bool,
    },
    /// To a Space: try to reach something, as a check of its network. Answered with `Probed`.
    NetProbe {
        probe: Probe,
    },
    /// Asks an appliance what it carries now, while a screen shows it. Answered with
    /// `ApplianceFlows`.
    ApplianceFlows,
    /// To the appliance nearest the Space: end one connection, by its [`FlowInfo::id`]. Nothing
    /// answers it.
    ApplianceClose {
        id: u64,
    },
    /// Not sent any more: the Space's firewall gets its rules in `ApplianceFirewalls`. It keeps its
    /// place in the list.
    ApplianceBlock {
        names: Vec<String>,
    },
    /// To a Tor gateway: use new circuits for new connections. Nothing answers it.
    ApplianceNewPath,
    /// To a Pi-hole: names that it lets through although one of its lists holds them, with
    /// everything under them. The list replaces the one before. Nothing answers it.
    ApplianceAllow {
        names: Vec<String>,
    },
    /// To a Pi-hole: let every name through for this many seconds; 0 ends the pause. Nothing
    /// answers it.
    AppliancePause {
        secs: u32,
    },
    /// Asks a Pi-hole what it stopped. Answered with `ApplianceStopped`.
    ApplianceStopped,
    /// To a builder: write the files of the kits that are added, or remove those of kits that were
    /// taken out. The first is done before a `SystemChange`, because a kit may bring the repository
    /// its packages come from; the second after it. Answered with a `Notification` titled "system":
    /// "changed", or what went wrong.
    KitFiles {
        write: Vec<KitFile>,
        remove: Vec<String>,
    },
    /// Starts an app that a kit added. Answered as `Launch` is.
    LaunchKit {
        app_id: String,
        /// Whether the kit's assistant may work without asking the user. It comes from the Space's
        /// sealed record, never from a file in its home.
        without_asking: bool,
        /// The GitHub project (`owner/name`) that the Space was started for. The kit's start script
        /// gets it if it is not there yet.
        project: Option<String>,
    },
    /// To a builder: download the files that a kit pins, check their size and SHA-256, and unpack
    /// them. One that is already there is not fetched again. `remove` names the folders of kits
    /// that were taken out. Answered as `KitFiles` is.
    KitFetch {
        fetch: Vec<KitFetch>,
        remove: Vec<String>,
    },
    /// The user handed this Space a USB device, and it is plugged in now. For a drive the agent
    /// opens its files and shows them in Files; anything else is a security key or a wallet. Only
    /// the parts that belong to that kind are switched on (DV-4, DV-5). Answered with
    /// `DeviceReady`.
    Device {
        drive: bool,
    },
    /// The device is about to be taken away: finish with it. Answered with `DeviceDone`, but the
    /// Mac takes the device whether or not the answer comes in time.
    DeviceLeaving,
    /// On the watch connection: from now on the user's programs may use this much memory. It
    /// follows a `Memory`, so an agent that does not know it is never sent it. Nothing answers it.
    MemorySize {
        mb: u32,
    },
    /// What this Space's apps are told about language and place, before the first of them starts.
    /// The Mac does not send it to a Space whose image is too old to know it. Nothing answers it.
    Language {
        /// The language, one of [`crate::languages::LANGUAGES`].
        tag: String,
        /// The language's name for the C library, with a region if one is told: `de_AT`, or `de`.
        locale: String,
        /// The time zone, such as `Europe/Vienna`.
        zone: String,
    },
    /// To a builder: make the image's apps speak these languages and no others. It fetches what is
    /// missing and removes the rest. Answered as `SystemChange` is.
    Translations {
        languages: Vec<String>,
    },
    /// To the compositor, right after a `Keymap`: what each key of the Mac's own layout types. It
    /// takes the place of the named layout. Like the next three, it is sent only after `TakesText`.
    /// Nothing answers it.
    KeyTable {
        keys: Vec<KeyChars>,
    },
    /// To the compositor: this window has the Mac's keyboard now, so the text field of its app is
    /// the one that counts. Nothing answers it.
    Focus {
        window: u32,
    },
    /// To the compositor: the text that the input method is composing in `window`. It replaces what
    /// was sent before; an empty text ends it. `from` and `to` are the part the input method has
    /// selected, in bytes; when they are equal they are its cursor. Nothing answers it.
    Preedit {
        window: u32,
        text: String,
        from: u32,
        to: u32,
    },
    /// To the compositor: finished text for `window`. It takes the place of what was being
    /// composed, and of the `replace` characters before the cursor, as when the user picks an
    /// accent for the letter just typed. Nothing answers it.
    Commit {
        window: u32,
        text: String,
        replace: u32,
    },
    /// To a new Space: the files of its Space file follow as `HomeBytes`, packed as they are there,
    /// to be unpacked into the home. Nothing answers it until the last of them.
    HomeUnpack {
        /// How many bytes the packed files have. This and the next two come from the file's card,
        /// and more than was promised is refused.
        size: u64,
        /// How many files and folders there are.
        entries: u64,
        /// How many bytes the files have when they are unpacked.
        bytes: u64,
    },
    /// The next part of the packed files. The last one is answered with `HomeUnpacked`. If the
    /// files are not those the card promised, the Mac never sends the last one.
    HomeBytes {
        data: Vec<u8>,
        last: bool,
    },
    /// Begins to pack this Space's home for a Space file. Nothing answers it: the Mac asks for the
    /// parts with `HomePull`.
    HomePack,
    // Asks for the next part of the packed home. Answered with one `HomeData`, and after the last
    // part with `HomePacked` too.
    HomePull,
    /// To a Space, on a connection of its own: a project follows as `ProjectBytes`. It is written to
    /// a hidden folder until all of it is there. If the connection ends before, nothing of it is
    /// left. Nothing answers it. Only for an agent with [`ABILITY_PROJECT`].
    ProjectStart {
        /// The name of its folder.
        name: String,
        /// The most files, folders and links it may have, and the most bytes. The user agreed to no
        /// more.
        entries: u64,
        bytes: u64,
    },
    /// The next part of the project, packed. Nothing answers it.
    ProjectBytes {
        data: Vec<u8>,
    },
    /// All of the project was sent, and this is how much it had. It gets its name only if as much
    /// arrived. Answered with `ProjectEnded`.
    ProjectDone {
        entries: u64,
        bytes: u64,
    },
    /// Asks what the agent can do. Answered with `Abilities`. An agent before 0.7.0 does not know it,
    /// and is not asked.
    Abilities,
    /// To a Space, before its first app starts: run these services from now on. It is sent once for
    /// each start, and only to an agent with [`ABILITY_SERVICES`]. Nothing answers it; how they are
    /// doing follows as `Services`.
    Services {
        run: Vec<Service>,
    },
    /// Stops this service, deletes everything it kept in the home, and starts it again. Answered
    /// with `ServiceEmptied`.
    ServiceEmpty {
        service: Service,
    },
    /// To a builder, after `FetchCatalog`: list the repository's packages that have no window.
    /// Answered with `Tools`, or with a `Notification` titled "catalog" that says why not.
    FetchTools,
    /// To a firewall: the Space's rules, as [`rules_for_firewall`] writes them. They replace the ones
    /// before. Nothing answers it.
    ApplianceFirewalls {
        rules: String,
    },
    /// Asks the agent to write every file to the disk, because the Space is about to be paused.
    /// Answered with `WrittenOut`. This message and the next are only for an agent with
    /// [`ABILITY_PAUSE`].
    WriteOut,
    /// Tells the agent the present time, in milliseconds since 1970, after a pause. There is no
    /// answer.
    Clock {
        ms: u64,
    },
    /// The next part of a file of the Space's start-up folder. `first` begins the file, and the very
    /// first file begins the folder anew. Nothing answers it: a folder that did not arrive whole is
    /// found when it is to run.
    StartupFile {
        path: String,
        mode: u32,
        data: Vec<u8>,
        first: bool,
        last: bool,
    },
    /// Runs the folder's `run` as root, once for a start, and ends it after `within` seconds if it
    /// is still going. The agent takes it only after `Services`, when the kernel can take no more
    /// parts. Answered at once with `Startup`; `StartupAsk` follows it.
    StartupRun {
        within: u32,
    },
    /// Runs the folder's `check` as the Space's ordinary user, for `within` seconds at most. Answered
    /// at once with `Startup`; `StartupAsk` follows it.
    StartupCheck {
        within: u32,
    },
    /// Asks how a run is doing, and for what it printed from the place `from` on. Answered with
    /// `Startup`.
    StartupAsk {
        what: StartupWhat,
        from: u32,
    },
    /// The one file that came, [`STARTUP_PACKED`], is the start-up folder as a Space file brought it. It
    /// unpacks to `entries` entries with `bytes` bytes. Nothing answers it: one that can't be unpacked
    /// is found when it is to run. Only for an agent with [`ABILITY_STARTUP_PACKED`].
    StartupPacked {
        entries: u64,
        bytes: u64,
    },
}
