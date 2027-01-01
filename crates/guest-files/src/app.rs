// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds the window's state, and decides what each key, click, scroll and tick does to it.
//!
//! Nothing here knows Wayland. Keys arrive as evdev codes. The Mac's ⌘ reaches the Space as Ctrl,
//! so ⌘A is Ctrl+A and ⇧⌘S is Ctrl+Shift+S; ⌘↑ arrives as Ctrl+Home and ⌘↓ as Ctrl+End (the key map
//! is in `crates/window-core`).
//!
//! How it works:
//! 1. `shell.rs` calls a method of [`Files`] for each event, and [`Files::tick`] regularly.
//! 2. The method changes the state. What the shell has to do, such as run a command, is left as an
//!    [`Effect`].
//! 3. When something visible changed, [`Files::take_dirty`] returns true and the shell paints the
//!    window.
//! 4. When a command ends, the shell reports it with [`Files::job_done`].
//!
//! Where it fits:
//! - `view.rs` reads this state to paint it.
//! - `listing.rs` reads folders, `selection.rs` keeps what is selected, `menu.rs` an open menu, and
//!   `layout.rs` where everything is.
//! - Opening and sending files is the agent's work; the command lines are in `commands.rs`.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::canvas::Rect;
use crate::commands::{self, CommandLine};
use crate::language::Language;
use crate::layout::{Layout, TEXT};
use crate::listing::{self, Entry, Kind, Stamp};
use crate::menu::{self, Action, Menu, Outcome};
use crate::names;
use crate::selection::Selection;
use crate::text::Fonts;
use crate::words::{self, What};
use crate::{FROM_OTHER_SPACES, STANDARD_FOLDERS};
use sealedoff_protocol::{evdev, guest, SendMode, MAX_SEND_ENTRIES};

/// How often the open folder is checked for changes.
pub const POLL: Duration = Duration::from_secs(2);
/// How long a notice such as "Not sent." stays in the status bar.
pub const NOTICE: Duration = Duration::from_secs(4);
/// Two clicks on the same row open it when they are at most this many milliseconds apart.
pub const DOUBLE_CLICK_MS: u32 = 500;
/// The most files that are opened at once, so that a large selection does not start hundreds of
/// apps.
pub const MAX_OPEN: usize = 16;
/// A character typed within this time of the one before continues the same search.
pub const TYPING: Duration = Duration::from_secs(1);

/// The modifier keys that are held.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
}

/// A button of the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Something the shell has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Start this command without waiting for it, and report its end with [`Files::job_done`].
    Run { id: u64, command: CommandLine },
    /// Close the window.
    Quit,
}

/// What a running command is for, which decides what its end means to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Job {
    /// Opening the file with this name.
    Open(String),
    Send(What),
}

/// Which icon a place in the sidebar has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceIcon {
    Home,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    Desktop,
    FromOtherSpaces,
}

/// One place in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub icon: PlaceIcon,
}

/// One folder of the breadcrumb. When the path is too long, a crumb "…" stands for the folders left
/// out in its middle, and leads to the deepest of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Crumb {
    pub label: String,
    pub path: PathBuf,
    /// Where it is drawn and can be clicked.
    pub rect: Rect,
    /// It is the open folder, the last of the path.
    pub current: bool,
}

/// The space between two crumbs, where an arrow is drawn.
pub const CRUMB_GAP: f32 = 20.0;

/// The state of the window: the open folder, what is selected in it, and the menu that may be open.
/// The open folder is always inside the home.
pub struct Files {
    pub fonts: Fonts,
    language: Language,
    /// The top folder: Files goes no higher.
    home: PathBuf,
    /// The open folder.
    dir: PathBuf,
    /// The folders Back returns to, the latest last.
    back: Vec<PathBuf>,
    entries: Vec<Entry>,
    /// False when the open folder could not be read.
    readable: bool,
    /// What the open folder looked like when it was read, to notice a change.
    stamp: Option<Stamp>,
    sel: Selection,
    /// The size of the selected files, in bytes.
    sel_bytes: u64,
    /// How many of the selected entries are files.
    sel_files: usize,
    /// How far the list is scrolled down, in logical pixels.
    scroll: f32,
    layout: Layout,
    /// Where the pointer is. A click happens there.
    pointer: (f32, f32),
    menu: Option<Menu>,
    /// The commands that are running, each with its id.
    jobs: Vec<(u64, Job)>,
    /// A text in the status bar, and when it goes.
    notice: Option<(String, Instant)>,
    /// The id for the next command.
    next_id: u64,
    /// The row clicked last and the time of the click, for a double click.
    last_click: Option<(usize, u32)>,
    /// The home has the folder for files from other Spaces.
    from_other: bool,
    /// When the open folder was last checked for changes.
    last_poll: Option<Instant>,
    /// What the user has typed to find a name, and when the last character came.
    typing: Option<(String, Instant)>,
    /// What the shell has yet to do.
    effects: Vec<Effect>,
    /// The window has to be painted.
    dirty: bool,
    /// How far local time is ahead of UTC, in seconds. The shell sets it.
    pub utc_offset: i64,
}

impl Files {
    /// Opens Files in a window of `size` logical pixels. It shows the folder that `start` names, if
    /// there is one inside `home`; otherwise `home` itself.
    pub fn new(
        home: &Path,
        start: &crate::Start,
        language: Language,
        fonts: Fonts,
        size: (f32, f32),
    ) -> Files {
        let layout = lay_out(size, &language, &fonts);
        let mut f = Files {
            fonts,
            language,
            home: home.to_path_buf(),
            dir: home.to_path_buf(),
            back: Vec::new(),
            entries: Vec::new(),
            readable: true,
            stamp: None,
            sel: Selection::new(0),
            sel_bytes: 0,
            sel_files: 0,
            scroll: 0.0,
            layout,
            pointer: (0.0, 0.0),
            menu: None,
            jobs: Vec::new(),
            notice: None,
            next_id: 1,
            last_click: None,
            from_other: false,
            last_poll: None,
            typing: None,
            effects: Vec::new(),
            dirty: true,
            utc_offset: 0,
        };
        f.from_other = f.other_spaces_folder_exists();
        let dir = start
            .at
            .clone()
            .filter(|d| f.inside_home(d) && d.is_dir())
            .unwrap_or_else(|| home.to_path_buf());
        f.go(dir, false, start.select.clone());
        f
    }

    pub fn language(&self) -> &Language {
        &self.language
    }
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    pub fn selection(&self) -> &Selection {
        &self.sel
    }
    pub fn scroll(&self) -> f32 {
        self.scroll
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn readable(&self) -> bool {
        self.readable
    }
    pub fn menu(&self) -> Option<&Menu> {
        self.menu.as_ref()
    }
    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_go_up(&self) -> bool {
        self.dir != self.home
    }

    /// Returns whether the window has to be painted, and resets that.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Returns what the shell has to do now, and forgets it.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    /// Returns the sidebar's places: the home, its standard folders, and the folder for files from
    /// other Spaces if it exists.
    pub fn places(&self) -> Vec<Place> {
        let mut v = vec![Place {
            label: words::home(&self.language.words),
            path: self.home.clone(),
            icon: PlaceIcon::Home,
        }];
        let icons = [
            PlaceIcon::Documents,
            PlaceIcon::Downloads,
            PlaceIcon::Pictures,
            PlaceIcon::Music,
            PlaceIcon::Videos,
            PlaceIcon::Desktop,
        ];
        for (name, icon) in STANDARD_FOLDERS.iter().zip(icons) {
            v.push(Place {
                label: self.home_folder(name.as_ref()),
                path: self.home.join(name),
                icon,
            });
        }
        if self.from_other {
            v.push(Place {
                label: self.home_folder(FROM_OTHER_SPACES.as_ref()),
                path: self.home.join(FROM_OTHER_SPACES),
                icon: PlaceIcon::FromOtherSpaces,
            });
        }
        v
    }

    /// Returns the name to show for a folder directly in the home. The folders that Files knows are
    /// translated.
    fn home_folder(&self, name: &OsStr) -> String {
        words::home_folder(&self.language.words, name).unwrap_or_else(|| names::shown(name))
    }

    /// Returns the breadcrumb: the folders from the home to the open one, with their places in the
    /// toolbar.
    pub fn crumbs(&self) -> Vec<Crumb> {
        // Every folder on the path, with its name.
        let mut parts: Vec<(String, PathBuf)> =
            vec![(words::home(&self.language.words), self.home.clone())];
        if let Ok(rel) = self.dir.strip_prefix(&self.home) {
            let mut p = self.home.clone();
            for c in rel.components() {
                let label = if p == self.home {
                    self.home_folder(c.as_os_str())
                } else {
                    names::shown(c.as_os_str())
                };
                p.push(c);
                parts.push((label, p.clone()));
            }
        }
        // How wide the crumbs are together. The last one is bold.
        let area = self.layout.crumbs;
        let n = parts.len();
        let width = |label: &str, last: bool| self.fonts.width(label, TEXT, last);
        let total = |shown: &[(String, PathBuf)]| {
            shown
                .iter()
                .enumerate()
                .map(|(i, (l, _))| width(l, i + 1 == shown.len()))
                .sum::<f32>()
                + CRUMB_GAP * shown.len().saturating_sub(1) as f32
        };
        // Leave out more and more folders from the middle, between the home and the open folder,
        // until the rest fits.
        let mut shown = parts.clone();
        for hide in 1..n.saturating_sub(1) {
            if total(&shown) <= area.w {
                break;
            }
            shown = Vec::with_capacity(n - hide + 1);
            shown.push(parts[0].clone());
            shown.push((crate::text::ELLIPSIS.into(), parts[hide].1.clone()));
            shown.extend(parts[hide + 1..].iter().cloned());
        }
        // If that is still too wide, the open folder's name is cut.
        let last = shown.len() - 1;
        let fixed = shown[..last]
            .iter()
            .map(|(l, _)| width(l, false) + CRUMB_GAP)
            .sum::<f32>();
        let room = (area.w - fixed).max(0.0);
        shown[last].0 = self
            .fonts
            .ellipsize_end(&shown[last].0, TEXT, true, room)
            .to_string();
        // Place them side by side, from the side where the window begins.
        let mut x = area.x;
        shown
            .into_iter()
            .enumerate()
            .map(|(i, (label, path))| {
                let current = i == last;
                let w = width(&label, current);
                let from_left = if self.fonts.rtl() {
                    area.x + area.right() - x - w
                } else {
                    x
                };
                let rect = Rect::new(from_left, area.y + 6.0, w, area.h - 12.0);
                x += w + CRUMB_GAP;
                Crumb {
                    label,
                    path,
                    rect,
                    current,
                }
            })
            .collect()
    }

    /// Returns the text at the start of the status bar: "12 items", or "3 selected · 4.1 MB". The
    /// size is that of the selected files; folders have none.
    pub fn status_left(&self) -> String {
        let w = &self.language.words;
        if self.sel.count() == 0 {
            return words::items(w, self.entries.len());
        }
        let size = (self.sel_files > 0).then(|| w.size(self.sel_bytes));
        words::selected(w, self.sel.count(), size.as_deref())
    }

    /// Returns the text at the end of the status bar: a send that the agent has not answered yet,
    /// or else a notice that has not expired.
    pub fn status_right(&self, now: Instant) -> Option<String> {
        if let Some((_, Job::Send(what))) = self
            .jobs
            .iter()
            .rev()
            .find(|(_, j)| matches!(j, Job::Send(_)))
        {
            return Some(words::asking(&self.language.words, what));
        }
        self.notice
            .as_ref()
            .filter(|(_, until)| now < *until)
            .map(|(t, _)| t.clone())
    }

    /// Checks that a path is inside the home and has no `..` in it. Only the path is compared (see
    /// [`crate::HOME`]).
    fn inside_home(&self, p: &Path) -> bool {
        p.starts_with(&self.home)
            && p.components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
    }

    /// Checks whether the home has the folder for files from other Spaces.
    fn other_spaces_folder_exists(&self) -> bool {
        std::fs::symlink_metadata(self.home.join(FROM_OTHER_SPACES)).is_ok_and(|m| m.is_dir())
    }

    /// Opens the folder `dir`; does nothing if it is outside the home. With `history`, Back returns
    /// to the folder that was open. `select` names an entry to select.
    fn go(&mut self, dir: PathBuf, history: bool, select: Option<OsString>) {
        if !self.inside_home(&dir) {
            return;
        }
        if history && dir != self.dir {
            self.back.push(self.dir.clone());
            if self.back.len() > 100 {
                self.back.remove(0);
            }
        }
        self.dir = dir;
        self.menu = None;
        self.scroll = 0.0;
        self.last_click = None;
        self.typing = None;
        self.load();
        self.sel = Selection::new(self.entries.len());
        if let Some(name) = select {
            self.select_name(&name);
        }
        self.selection_changed();
        self.dirty = true;
    }

    /// Reads the open folder and sorts it. The selection still fits the old entries, so the caller
    /// has to renew it.
    fn load(&mut self) {
        self.stamp = listing::stamp(&self.dir);
        match listing::list(&self.dir) {
            Ok(mut v) => {
                // Folders directly in the home are shown with their translated names.
                if self.dir == self.home {
                    for e in v.iter_mut().filter(|e| e.kind == Kind::Folder) {
                        e.shown = self.home_folder(&e.name);
                    }
                }
                listing::sort(&mut v, &self.language);
                self.entries = v;
                self.readable = true;
            }
            Err(_) => {
                self.entries = Vec::new();
                self.readable = false;
            }
        }
    }

    /// Selects the entry with this name and scrolls to it, if there is one.
    fn select_name(&mut self, name: &OsString) {
        if let Some(i) = self.entries.iter().position(|e| &e.name == name) {
            self.sel.only(i);
            self.scroll = self.layout.scroll_to_show(i, self.scroll);
            self.clamp_scroll();
        }
    }

    /// Opens the folder above, up to the home, and selects the one it came from.
    pub fn go_up(&mut self) {
        if !self.can_go_up() {
            return;
        }
        let Some(parent) = self.dir.parent().map(Path::to_path_buf) else {
            return;
        };
        let name = self.dir.file_name().map(|n| n.to_os_string());
        self.go(parent, true, name);
    }

    /// Returns to the folder that was open before.
    pub fn go_back(&mut self) {
        let Some(to) = self.back.pop() else { return };
        // If that folder contains the one it leaves, the way back in is selected.
        let name = self
            .dir
            .strip_prefix(&to)
            .ok()
            .and_then(|r| r.components().next())
            .map(|c| c.as_os_str().to_os_string());
        self.go(to, false, name);
    }

    /// Reads the open folder again. What was selected stays selected, by its name.
    pub fn refresh(&mut self) {
        self.from_other = self.other_spaces_folder_exists();
        // The folder is gone: open the nearest one above it that is still there.
        if listing::stamp(&self.dir).is_none() {
            let mut d = self.dir.clone();
            while d != self.home && listing::stamp(&d).is_none() {
                if !d.pop() {
                    break;
                }
            }
            if !self.inside_home(&d) {
                d = self.home.clone();
            }
            self.go(d, false, None);
            return;
        }
        // Read it, and stop if nothing has changed.
        let old_names: Vec<OsString> = self.entries.iter().map(|e| e.name.clone()).collect();
        let old_entries = std::mem::take(&mut self.entries);
        self.load();
        if self.entries == old_entries {
            return;
        }
        // Find each selected name in the new list.
        let index: HashMap<&OsString, usize> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (&e.name, i))
            .collect();
        let sel = self
            .sel
            .remap(self.entries.len(), |i| index.get(&old_names[i]).copied());
        self.sel = sel;
        self.selection_changed();
        self.clamp_scroll();
        self.dirty = true;
    }

    /// Does what is due by the time `now`: checks the folder every [`POLL`], and removes a notice
    /// that has expired. The shell calls this at least every half second.
    pub fn tick(&mut self, now: Instant) {
        if self.last_poll.is_none_or(|t| now.duration_since(t) >= POLL) {
            self.last_poll = Some(now);
            let had = self.from_other;
            if listing::stamp(&self.dir) != self.stamp || self.other_spaces_folder_exists() != had {
                self.refresh();
                self.dirty |= self.from_other != had;
            }
        }
        if let Some((_, until)) = &self.notice {
            if now >= *until {
                self.notice = None;
                self.dirty = true;
            }
        }
    }

    /// Handles the end of a command that was started for [`Effect::Run`]. `ok` says that it
    /// succeeded, and `said` is what it printed: for a send, how many things were left out, or why
    /// nothing was sent.
    pub fn job_done(&mut self, id: u64, ok: bool, said: &str, now: Instant) {
        let Some(at) = self.jobs.iter().position(|(j, _)| *j == id) else {
            return;
        };
        let (_, job) = self.jobs.remove(at);
        let w = &self.language.words;
        let text = match (job, ok, said.trim()) {
            (Job::Send(_), true, left) => match left.parse() {
                Ok(n @ 1..) => Some(words::left_out(w, n)),
                _ => None,
            },
            (Job::Send(_), false, guest::TOO_MANY) => Some(words::too_many(w, MAX_SEND_ENTRIES)),
            (Job::Send(_), false, guest::NOTHING_TO_SEND) => Some(words::nothing_to_send(w)),
            (Job::Send(_), false, _) => Some(words::not_sent(w)),
            (Job::Open(_), true, _) => None,
            (Job::Open(name), false, _) => Some(words::cant_open(w, &name)),
        };
        if let Some(text) = text {
            self.notice = Some((text, now + NOTICE));
        }
        self.dirty = true;
    }

    /// Asks the shell to run a command, and remembers what it is for.
    fn run(&mut self, command: CommandLine, job: Job) {
        let id = self.next_id;
        self.next_id += 1;
        self.jobs.push((id, job));
        self.effects.push(Effect::Run { id, command });
    }

    /// Returns the selected entries, from top to bottom.
    fn selected(&self) -> Vec<&Entry> {
        self.sel.rows().map(|i| &self.entries[i]).collect()
    }

    /// Opens what is selected. Files are opened with their apps, by the agent, at most [`MAX_OPEN`]
    /// of them, and folders selected with them are ignored. If only folders are selected, the first
    /// is opened in this window.
    pub fn open(&mut self) {
        let sel = self.selected();
        let files: Vec<&Entry> = sel
            .iter()
            .copied()
            .filter(|e| e.kind == Kind::File)
            .collect();
        if files.is_empty() {
            if let Some(folder) = sel.first() {
                let to = self.dir.join(&folder.name);
                self.go(to, true, None);
            }
            return;
        }
        let jobs: Vec<(CommandLine, Job)> = files
            .iter()
            .take(MAX_OPEN)
            .map(|e| {
                (
                    commands::open_here(&self.dir.join(&e.name)),
                    Job::Open(e.shown.clone()),
                )
            })
            .collect();
        // Say so when not everything that was selected is opened.
        let all = sel.len();
        if jobs.len() < all {
            let text = words::opened_some(&self.language.words, jobs.len(), all);
            self.notice = Some((text, Instant::now() + NOTICE));
            self.dirty = true;
        }
        for (c, j) in jobs {
            self.run(c, j);
        }
    }

    /// Sends what is selected. The agent offers it to the Mac, where the user picks the place.
    pub fn send(&mut self, mode: SendMode) {
        let sel = self.selected();
        if sel.is_empty() {
            return;
        }
        let what = if sel.len() == 1 {
            What::One(sel[0].shown.clone())
        } else {
            What::Many(sel.len())
        };
        let paths: Vec<PathBuf> = sel.iter().map(|e| self.dir.join(&e.name)).collect();
        self.run(commands::send(mode, &paths), Job::Send(what));
        self.dirty = true;
    }

    /// Closes the menu and does what was chosen in it.
    fn act(&mut self, a: Action) {
        self.menu = None;
        self.dirty = true;
        match a {
            Action::Open => self.open(),
            Action::CopyTo => self.send(SendMode::Copy),
            Action::MoveTo => self.send(SendMode::Move),
        }
    }

    /// Counts the selected files and their size again. Has to be called after every change of the
    /// selection.
    fn selection_changed(&mut self) {
        let (mut bytes, mut files) = (0u64, 0usize);
        for i in self.sel.rows() {
            let e = &self.entries[i];
            if e.kind == Kind::File {
                bytes = bytes.saturating_add(e.size);
                files += 1;
            }
        }
        self.sel_bytes = bytes;
        self.sel_files = files;
        self.dirty = true;
    }

    /// Keeps the scroll offset within the list.
    fn clamp_scroll(&mut self) {
        self.scroll = self
            .scroll
            .clamp(0.0, self.layout.max_scroll(self.entries.len()));
    }

    /// Scrolls just far enough to show the row the keyboard is on.
    fn show_cursor(&mut self) {
        if let Some(c) = self.sel.cursor() {
            self.scroll = self.layout.scroll_to_show(c, self.scroll);
            self.clamp_scroll();
        }
    }

    /// Opens a menu at a point of the window.
    fn open_menu(&mut self, kind: menu::Kind, at: (f32, f32)) {
        let items = match kind {
            menu::Kind::Context => menu::context_items(&self.language.words),
            menu::Kind::File => menu::file_items(&self.language.words, self.sel.count() > 0),
        };
        let window = (self.layout.w, self.layout.h);
        self.menu = Some(Menu::new(kind, items, at, window, &self.fonts));
        self.dirty = true;
    }

    /// Sets the window's size, in logical pixels. A new size closes an open menu.
    pub fn resize(&mut self, w: f32, h: f32) {
        let l = lay_out((w, h), &self.language, &self.fonts);
        if l != self.layout {
            self.layout = l;
            self.menu = None;
            self.clamp_scroll();
            self.dirty = true;
        }
    }

    /// Handles a movement of the pointer, in logical pixels. Only an open menu follows it.
    pub fn pointer_motion(&mut self, x: f32, y: f32) {
        self.pointer = (x, y);
        if let Some(m) = &mut self.menu {
            if m.hover(x, y, &self.fonts) {
                self.dirty = true;
            }
        }
    }

    /// Scrolls the list by `dy` logical pixels, further down when it is positive. While a menu is
    /// open nothing scrolls.
    pub fn scroll_by(&mut self, dy: f32) {
        if self.menu.is_some() || dy == 0.0 {
            return;
        }
        let before = self.scroll;
        self.scroll += dy;
        self.clamp_scroll();
        if self.scroll != before {
            self.dirty = true;
        }
    }

    /// Handles a press of a button, where the pointer is. `time` is the event's own time in
    /// milliseconds. An open menu gets every click.
    pub fn button(&mut self, button: Button, mods: Mods, time: u32) {
        let (x, y) = self.pointer;
        if let Some(m) = &mut self.menu {
            match m.click(x, y, &self.fonts) {
                Outcome::Chosen(a) => self.act(a),
                Outcome::Close => {
                    self.menu = None;
                    self.dirty = true;
                }
                Outcome::Changed => self.dirty = true,
                Outcome::Nothing => {}
            }
            return;
        }
        let l = self.layout;
        let n = self.entries.len();
        match button {
            Button::Middle => {}
            // A right click selects the row if it was not selected, and opens the menu for the
            // whole selection. Below the rows it selects nothing.
            Button::Right => match l.row_at(x, y, self.scroll, n) {
                Some(i) => {
                    if !self.sel.is(i) {
                        self.sel.only(i);
                        self.selection_changed();
                    }
                    self.open_menu(menu::Kind::Context, (x, y));
                }
                None => {
                    if l.list.contains(x, y) && self.sel.count() > 0 {
                        self.sel.clear();
                        self.selection_changed();
                    }
                }
            },
            Button::Left => {
                if l.file_title.contains(x, y) {
                    // The File menu hangs from the start of its word.
                    let x = if self.fonts.rtl() {
                        l.file_title.right()
                    } else {
                        l.file_title.x
                    };
                    let at = (x, l.menubar.bottom());
                    self.open_menu(menu::Kind::File, at);
                } else if l.back.contains(x, y) {
                    self.go_back();
                } else if l.up.contains(x, y) {
                    self.go_up();
                } else if l.toolbar.contains(x, y) {
                    // A folder of the breadcrumb.
                    if let Some(c) = self.crumbs().into_iter().find(|c| c.rect.contains(x, y)) {
                        if !c.current {
                            self.go(c.path, true, None);
                        }
                    }
                } else if let Some(p) = l.place_at(x, y, self.places().len()) {
                    // A place in the sidebar. A standard folder that was deleted is made again.
                    let path = self.places().swap_remove(p).path;
                    if path != self.dir {
                        if !path.is_dir() {
                            let _ = std::fs::create_dir(&path);
                        }
                        self.go(path, true, None);
                    }
                } else if let Some(i) = l.row_at(x, y, self.scroll, n) {
                    // A row. The second click of a double click opens it.
                    let double = self
                        .last_click
                        .is_some_and(|(r, t)| r == i && time.wrapping_sub(t) <= DOUBLE_CLICK_MS);
                    if double && !mods.shift && !mods.ctrl {
                        self.last_click = None;
                        self.sel.only(i);
                        self.selection_changed();
                        self.open();
                        return;
                    }
                    self.last_click = Some((i, time));
                    if mods.shift {
                        self.sel.range_to(i);
                    } else if mods.ctrl {
                        self.sel.toggle(i);
                    } else {
                        self.sel.only(i);
                    }
                    self.selection_changed();
                } else if l.list.contains(x, y) {
                    // The empty space below the rows: nothing is selected any more.
                    self.last_click = None;
                    if self.sel.count() > 0 {
                        self.sel.clear();
                        self.selection_changed();
                    }
                }
            }
        }
    }

    /// Searches for a name as the user types it. The first name that begins with the typed text is
    /// selected, or else the first that contains it. Case, accents and character width do not
    /// matter.
    pub fn typed(&mut self, text: &str, now: Instant) {
        if self.menu.is_some() {
            return;
        }
        // Continue the search, unless the last character is too long ago.
        let before = self
            .typing
            .take()
            .filter(|(_, at)| now.duration_since(*at) < TYPING)
            .map(|(s, _)| s)
            .unwrap_or_default();
        let sought = before + text;
        let folded = names::folded(&sought);
        if folded.trim().is_empty() || sought.len() > 1024 {
            return;
        }
        self.typing = Some((sought, now));
        // Compare it with every name.
        let names: Vec<String> = self
            .entries
            .iter()
            .map(|e| names::folded(&e.shown))
            .collect();
        let found = names
            .iter()
            .position(|n| n.starts_with(&folded))
            .or_else(|| names.iter().position(|n| n.contains(&folded)));
        if let Some(i) = found {
            self.sel.only(i);
            self.selection_changed();
            self.show_cursor();
        }
    }

    /// Handles a key that was pressed or that repeats. While a menu is open all keys go to it.
    pub fn key(&mut self, code: u32, mods: Mods) {
        if let Some(m) = &mut self.menu {
            let k = match code {
                evdev::KEY_UP => menu::Key::Up,
                evdev::KEY_DOWN => menu::Key::Down,
                evdev::KEY_LEFT => menu::Key::Left,
                evdev::KEY_RIGHT => menu::Key::Right,
                evdev::KEY_ENTER | evdev::KEY_KPENTER => menu::Key::Enter,
                evdev::KEY_ESC => menu::Key::Escape,
                _ => return,
            };
            match m.key(k, &self.fonts) {
                Outcome::Chosen(a) => self.act(a),
                Outcome::Close => {
                    self.menu = None;
                    self.dirty = true;
                }
                Outcome::Changed => self.dirty = true,
                Outcome::Nothing => {}
            }
            return;
        }
        let page = self.layout.page_rows() as isize;
        let moved = |f: &mut Files, delta: isize, extend: bool| {
            f.sel.step(delta, extend);
            f.selection_changed();
            f.show_cursor();
        };
        // The shortcuts with Ctrl, which is ⌘ on the Mac, then the keys without it.
        match (mods.ctrl, mods.shift, code) {
            (true, false, evdev::KEY_A) => {
                self.sel.all();
                self.selection_changed();
            }
            (true, _, evdev::KEY_O) | (true, _, evdev::KEY_END) => self.open(),
            (true, true, evdev::KEY_S) => self.send(SendMode::Copy),
            (true, _, evdev::KEY_HOME) => self.go_up(),
            (true, _, evdev::KEY_LEFTBRACE) => self.go_back(),
            (true, _, evdev::KEY_R) => {
                self.refresh();
                self.dirty = true;
            }
            (true, _, evdev::KEY_W) | (true, _, evdev::KEY_Q) => self.effects.push(Effect::Quit),
            (false, s, evdev::KEY_UP) => moved(self, -1, s),
            (false, s, evdev::KEY_DOWN) => moved(self, 1, s),
            (false, s, evdev::KEY_PAGEUP) => moved(self, -page, s),
            (false, s, evdev::KEY_PAGEDOWN) => moved(self, page, s),
            (false, s, evdev::KEY_HOME) | (false, s, evdev::KEY_END) => {
                let to = if code == evdev::KEY_HOME {
                    0
                } else {
                    usize::MAX
                };
                self.sel.go_to(to, s);
                self.selection_changed();
                self.show_cursor();
            }
            (false, _, evdev::KEY_ENTER) | (false, _, evdev::KEY_KPENTER) => self.open(),
            (false, false, evdev::KEY_BACKSPACE) => self.go_up(),
            (false, true, evdev::KEY_F10) | (false, _, evdev::KEY_COMPOSE) => {
                // Shift+F10 and the menu key open the right-click menu below the row the keyboard
                // is on.
                if self.sel.count() == 0 {
                    return;
                }
                let row = self
                    .sel
                    .cursor()
                    .or_else(|| self.sel.rows().next())
                    .unwrap();
                self.scroll = self.layout.scroll_to_show(row, self.scroll);
                self.clamp_scroll();
                let r = self.layout.row_rect(row, self.scroll);
                let name = self.layout.name;
                let x = if self.fonts.rtl() {
                    name.x + name.w - 24.0
                } else {
                    name.x + 24.0
                };
                self.open_menu(menu::Kind::Context, (x, r.bottom()));
                // The first item is highlighted, so the keys can go on from there.
                if let Some(m) = &mut self.menu {
                    m.key(menu::Key::Down, &self.fonts);
                }
            }
            _ => {}
        }
    }
}

/// Lays out the window for a size, and for the width of the word "File" in the language.
fn lay_out(size: (f32, f32), language: &Language, fonts: &Fonts) -> Layout {
    let file = fonts.width(&words::menu_file(&language.words), TEXT, false);
    Layout::new(size.0, size.1, file, fonts.rtl())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::ROW_H;
    use crate::testdir::TestDir;
    use crate::Start;

    const SHIFT: Mods = Mods {
        shift: true,
        ctrl: false,
    };
    const CTRL: Mods = Mods {
        shift: false,
        ctrl: true,
    };
    const NONE: Mods = Mods {
        shift: false,
        ctrl: false,
    };

    fn english() -> Language {
        Language::of("en-GB", None)
    }

    /// A made-up translation, so the test does not depend on a real one.
    fn translated() -> Language {
        let lines = [
            ("files.incoming", "من مساحات أخرى"),
            ("filesApp.home", "المنزل"),
            ("filesApp.folder.documents", "المستندات"),
        ];
        let own = lines.map(|(k, v)| (k.to_string(), v.to_string()));
        Language::with("ar", true, own.into(), None)
    }

    /// Only folders directly in the home have translated names; elsewhere the same name is an
    /// ordinary folder.
    #[test]
    fn the_homes_folders_are_translated_only_there() {
        let d = home();
        std::fs::create_dir(d.path().join(FROM_OTHER_SPACES)).unwrap();
        std::fs::create_dir(d.path().join("Documents").join(FROM_OTHER_SPACES)).unwrap();
        let fonts = Fonts::from_folders(Vec::new(), true, crate::text::Han::Simplified);
        let mut f = Files::new(
            d.path(),
            &Start::default(),
            translated(),
            fonts,
            (900.0, 600.0),
        );
        let places = f.places();
        assert_eq!(places[1].label, "المستندات");
        assert_eq!(places.last().unwrap().label, "من مساحات أخرى");
        assert!(places.last().unwrap().path.ends_with(FROM_OTHER_SPACES));
        assert!(shown(&f).contains(&"من مساحات أخرى"));
        assert!(!shown(&f).contains(&FROM_OTHER_SPACES));
        // The breadcrumb begins at the right.
        f.go(d.path().join(FROM_OTHER_SPACES), true, None);
        let c = f.crumbs();
        assert_eq!(c[1].label, "من مساحات أخرى");
        assert!(c[1].rect.right() < c[0].rect.x);
        // Elsewhere a folder with that name is like any other.
        f.go(d.path().join("Documents"), true, None);
        assert!(shown(&f).contains(&FROM_OTHER_SPACES));
        f.go(
            d.path().join("Documents").join(FROM_OTHER_SPACES),
            true,
            None,
        );
        assert_eq!(f.crumbs()[2].label, FROM_OTHER_SPACES);
    }

    /// Typing selects a name by its beginning, then by any part of it. After a pause a new search
    /// begins.
    #[test]
    fn typing_finds_a_name() {
        let d = home();
        std::fs::write(d.path().join("Über uns.txt"), b"x").unwrap();
        let mut f = files(&d);
        let now = Instant::now();
        let at = |f: &Files| {
            let i = f.selection().rows().next().unwrap();
            f.entries()[i].shown.clone()
        };
        f.typed("d", now);
        assert_eq!(at(&f), "Desktop");
        f.typed("o", now + TYPING / 2);
        assert_eq!(at(&f), "Documents");
        f.typed("U", now + TYPING * 2);
        assert_eq!(at(&f), "Über uns.txt");
        // Without a name that begins like this, one that contains it is found. If nothing is found
        // the selection stays.
        f.typed("voice", now + TYPING * 4);
        assert_eq!(at(&f), "invoice.pdf");
        f.typed("zzz", now + TYPING * 6);
        assert_eq!(at(&f), "invoice.pdf");
        f.typed(" ", now + TYPING * 8);
        assert_eq!(at(&f), "invoice.pdf");
    }

    /// A home with the standard folders, two files, a hidden file and a folder in Documents.
    fn home() -> TestDir {
        let d = TestDir::new();
        crate::ensure_home_folders(d.path());
        std::fs::write(d.path().join("invoice.pdf"), vec![0u8; 1_200_000]).unwrap();
        std::fs::write(d.path().join("notes.txt"), vec![0u8; 2_900_000]).unwrap();
        std::fs::write(d.path().join(".secret"), b"x").unwrap();
        std::fs::create_dir(d.path().join("Documents/Reports")).unwrap();
        std::fs::write(d.path().join("Documents/Reports/q3.pdf"), b"x").unwrap();
        d
    }

    /// Files on that home, in English and without fonts.
    fn files(d: &TestDir) -> Files {
        Files::new(
            d.path(),
            &Start::default(),
            english(),
            Fonts::none(),
            (900.0, 600.0),
        )
    }

    /// The names in the list, in order.
    fn shown(f: &Files) -> Vec<&str> {
        f.entries().iter().map(|e| e.shown.as_str()).collect()
    }

    /// Clicks row `i` with a button, at the time `t`.
    fn click_row(f: &mut Files, i: usize, b: Button, mods: Mods, t: u32) {
        let r = f.layout().row_rect(i, f.scroll());
        f.pointer_motion(r.x + 60.0, r.y + ROW_H / 2.0);
        f.button(b, mods, t);
    }

    /// Clicks the middle of a rectangle.
    fn click(f: &mut Files, r: Rect) {
        f.pointer_motion(r.x + r.w / 2.0, r.y + r.h / 2.0);
        f.button(Button::Left, NONE, 0);
    }

    /// Takes the commands that Files wants to run: each one's id and arguments.
    fn runs(f: &mut Files) -> Vec<(u64, Vec<String>)> {
        f.take_effects()
            .into_iter()
            .filter_map(|e| match e {
                Effect::Run { id, command } => Some((
                    id,
                    command
                        .args
                        .iter()
                        .map(|a| a.to_string_lossy().into_owned())
                        .collect(),
                )),
                Effect::Quit => None,
            })
            .collect()
    }

    /// The home shows its folders and files without the hidden one, and there is nowhere to go back
    /// or up to.
    #[test]
    fn home_and_places() {
        let d = home();
        let f = files(&d);
        assert_eq!(
            shown(&f),
            [
                "Desktop",
                "Documents",
                "Downloads",
                "Music",
                "Pictures",
                "Videos",
                "invoice.pdf",
                "notes.txt"
            ]
        );
        let p: Vec<String> = f.places().into_iter().map(|p| p.label).collect();
        assert_eq!(
            p,
            [
                "Home",
                "Documents",
                "Downloads",
                "Pictures",
                "Music",
                "Videos",
                "Desktop"
            ]
        );
        assert_eq!(f.status_left(), "8 items");
        assert!(!f.can_go_up() && !f.can_go_back());
        assert_eq!(f.crumbs().len(), 1);
        assert_eq!(f.crumbs()[0].label, "Home");
    }

    /// The sidebar and the list show the folder for files from other Spaces at the next check after
    /// it was made.
    #[test]
    fn from_other_spaces_appears_once_it_exists() {
        let d = home();
        let mut f = files(&d);
        let t = Instant::now();
        f.tick(t);
        std::fs::create_dir(d.path().join(FROM_OTHER_SPACES)).unwrap();
        f.tick(t + POLL);
        assert_eq!(f.places().last().unwrap().label, "From other Spaces");
        assert!(shown(&f).contains(&"From other Spaces"));
    }

    /// Clicks and keys change the selection, and the status bar counts it and the size of its
    /// files.
    #[test]
    fn selection_and_status() {
        let d = home();
        let mut f = files(&d);
        click_row(&mut f, 6, Button::Left, NONE, 0);
        assert_eq!(f.status_left(), "1 selected · 1.2 MB");
        click_row(&mut f, 7, Button::Left, SHIFT, 1000);
        assert_eq!(f.status_left(), "2 selected · 4.1 MB");
        click_row(&mut f, 4, Button::Left, SHIFT, 2000);
        assert_eq!(f.selection().rows().collect::<Vec<_>>(), [4, 5, 6]);
        f.key(evdev::KEY_A, CTRL);
        assert_eq!(f.selection().count(), 8);
        // For folders alone no size is shown.
        click_row(&mut f, 0, Button::Left, NONE, 3000);
        assert_eq!(f.status_left(), "1 selected");
        f.key(evdev::KEY_DOWN, NONE);
        f.key(evdev::KEY_DOWN, SHIFT);
        assert_eq!(f.selection().rows().collect::<Vec<_>>(), [1, 2]);
        // A click on the empty space below the rows deselects everything.
        let l = *f.layout();
        f.pointer_motion(l.list.x + 50.0, l.list.bottom() - 5.0);
        f.button(Button::Left, NONE, 4000);
        assert_eq!(f.selection().count(), 0);
    }

    /// The ways to open a folder and to go back, and opening a file through the agent.
    #[test]
    fn opening_folders_and_files() {
        let d = home();
        let mut f = files(&d);
        // Double-click Documents.
        click_row(&mut f, 1, Button::Left, NONE, 100);
        click_row(&mut f, 1, Button::Left, NONE, 300);
        assert_eq!(f.dir(), d.path().join("Documents"));
        assert_eq!(shown(&f), ["Reports"]);
        f.key(evdev::KEY_DOWN, NONE);
        f.key(evdev::KEY_ENTER, NONE);
        assert_eq!(f.dir(), d.path().join("Documents/Reports"));
        let c = f.crumbs();
        assert_eq!(
            c.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["Home", "Documents", "Reports"]
        );
        assert!(c[2].current);
        // Enter on a file asks the agent to open it.
        f.key(evdev::KEY_DOWN, NONE);
        f.key(evdev::KEY_ENTER, NONE);
        let r = runs(&mut f);
        let q3 = d.path().join("Documents/Reports/q3.pdf");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].1, ["open-here".to_string(), q3.display().to_string()]);
        // It fails: the status bar says so, and stops after a while.
        let now = Instant::now();
        f.job_done(r[0].0, false, "", now);
        assert_eq!(
            f.status_right(now).as_deref(),
            Some("Couldn’t open “q3.pdf”.")
        );
        f.tick(now + NOTICE);
        assert_eq!(f.status_right(now + NOTICE), None);
        // Backspace goes up and selects the folder it came from; Back returns to that folder.
        f.key(evdev::KEY_BACKSPACE, NONE);
        assert_eq!(f.dir(), d.path().join("Documents"));
        assert_eq!(f.selection().rows().collect::<Vec<_>>(), [0]);
        f.key(evdev::KEY_LEFTBRACE, CTRL);
        assert_eq!(f.dir(), d.path().join("Documents/Reports"));
        // ⌘↑ (Ctrl+Home) goes up too, and a click on a crumb opens its folder.
        f.key(evdev::KEY_HOME, CTRL);
        assert_eq!(f.dir(), d.path().join("Documents"));
        let home_crumb = f.crumbs()[0].rect;
        click(&mut f, home_crumb);
        assert_eq!(f.dir(), d.path());
        assert_eq!(f.selection().count(), 0);
        // In the home, Up does nothing.
        f.go_up();
        assert_eq!(f.dir(), d.path());
        // A click in the sidebar opens the place, and Back returns.
        let r = f.layout().place_rect(2);
        click(&mut f, r);
        assert_eq!(f.dir(), d.path().join("Downloads"));
        let back = f.layout().back;
        click(&mut f, back);
        assert_eq!(f.dir(), d.path());
    }

    /// A right click works on the whole selection, and Send to… asks the agent with every path.
    #[test]
    fn right_click_send_to() {
        let d = home();
        let mut f = files(&d);
        click_row(&mut f, 6, Button::Left, NONE, 0);
        click_row(&mut f, 7, Button::Left, SHIFT, 1000);
        // A right click inside the selection keeps it.
        click_row(&mut f, 7, Button::Right, NONE, 2000);
        let m = f.menu().unwrap();
        assert_eq!(m.kind, menu::Kind::Context);
        assert_eq!(f.selection().count(), 2);
        // The pointer opens Send to…, then a click chooses Move to….
        let send = m.main.item_rect(2);
        f.pointer_motion(send.x + 10.0, send.y + 5.0);
        let mv = f.menu().unwrap().sub.as_ref().unwrap().1.item_rect(1);
        f.pointer_motion(mv.x + 10.0, mv.y + 5.0);
        f.button(Button::Left, NONE, 3000);
        assert!(f.menu().is_none());
        let r = runs(&mut f);
        assert_eq!(r.len(), 1);
        assert_eq!(
            r[0].1,
            [
                "send".to_string(),
                "--move".into(),
                d.path().join("invoice.pdf").display().to_string(),
                d.path().join("notes.txt").display().to_string(),
            ]
        );
        let now = Instant::now();
        assert_eq!(
            f.status_right(now).as_deref(),
            Some("Asking the Mac where to send 2 items…")
        );
        f.job_done(r[0].0, true, "0\n", now);
        assert_eq!(f.status_right(now), None);
        // A right click outside the selection selects that row only. ⇧⌘S copies without a menu.
        click_row(&mut f, 0, Button::Right, NONE, 4000);
        assert_eq!(f.selection().rows().collect::<Vec<_>>(), [0]);
        f.key(evdev::KEY_ESC, NONE);
        assert!(f.menu().is_none());
        f.key(
            evdev::KEY_S,
            Mods {
                shift: true,
                ctrl: true,
            },
        );
        let r = runs(&mut f);
        assert_eq!(r[0].1[..2], ["send".to_string(), "--copy".into()]);
        assert_eq!(
            f.status_right(now).as_deref(),
            Some("Asking the Mac where to send “Desktop”…")
        );
        f.job_done(r[0].0, false, "the Mac is not listening for sends\n", now);
        assert_eq!(f.status_right(now).as_deref(), Some("Not sent."));
    }

    /// The status bar tells what was left out of a send, why it failed, and that not everything was
    /// opened.
    #[test]
    fn what_was_not_done_is_said() {
        let d = home();
        let mut f = files(&d);
        let now = Instant::now();
        f.key(evdev::KEY_A, CTRL);
        for (ok, said, line) in [
            (true, "3\n", "Left out 3 items that can’t be sent."),
            (true, "1\n", "Left out 1 item that can’t be sent."),
            (
                false,
                "too-many\n",
                "Not sent: more than 10,000 files and folders.",
            ),
            (false, "nothing-to-send\n", "Nothing here can be sent."),
        ] {
            f.send(SendMode::Copy);
            let r = runs(&mut f);
            f.job_done(r[0].0, ok, said, now);
            assert_eq!(f.status_right(now).as_deref(), Some(line));
        }
        // Folders and files are selected together: only the files open, and the status bar says
        // that this was not all.
        let all = f.selection().count();
        f.open();
        let opened = runs(&mut f).len();
        assert!(opened > 0 && opened < all);
        assert_eq!(
            f.status_right(Instant::now()),
            Some(format!("Opened {opened} of {all}."))
        );
    }

    /// Both menus work from the keyboard, and the File menu does nothing without a selection.
    #[test]
    fn menus_by_keyboard_and_the_file_menu() {
        let d = home();
        let mut f = files(&d);
        // With nothing selected, the menu key does nothing and the File menu's items are disabled.
        f.key(evdev::KEY_COMPOSE, NONE);
        assert!(f.menu().is_none());
        let t = f.layout().file_title;
        click(&mut f, t);
        assert_eq!(f.menu().unwrap().kind, menu::Kind::File);
        f.key(evdev::KEY_DOWN, NONE);
        f.key(evdev::KEY_ENTER, NONE);
        assert!(runs(&mut f).is_empty());
        // A click outside closes the menu and does nothing else.
        let r = f.layout().row_rect(4, 0.0);
        f.pointer_motion(r.x + 300.0, r.y + 5.0);
        f.button(Button::Left, NONE, 0);
        assert!(f.menu().is_none());
        assert_eq!(f.selection().count(), 0);
        // Shift+F10 on a selection, then Send to… and Copy to… by keys.
        f.key(evdev::KEY_END, NONE);
        f.key(evdev::KEY_F10, SHIFT);
        assert_eq!(f.menu().unwrap().main.hot, Some(0));
        f.key(evdev::KEY_DOWN, NONE);
        f.key(evdev::KEY_RIGHT, NONE);
        f.key(evdev::KEY_ENTER, NONE);
        let r = runs(&mut f);
        assert_eq!(
            r[0].1,
            [
                "send".to_string(),
                "--copy".into(),
                d.path().join("notes.txt").display().to_string()
            ]
        );
        // Open in the File menu, with a selection.
        click(&mut f, t);
        let open = f.menu().unwrap().main.item_rect(0);
        click(&mut f, open);
        assert_eq!(runs(&mut f)[0].1[0], "open-here");
        f.key(evdev::KEY_W, CTRL);
        assert_eq!(f.take_effects(), [Effect::Quit]);
    }

    /// What is selected is found again by its name, and a deleted folder gives way to the nearest
    /// one left.
    #[test]
    fn refresh_keeps_the_selection() {
        let d = home();
        let mut f = files(&d);
        click_row(&mut f, 6, Button::Left, NONE, 0);
        assert_eq!(f.entries()[6].shown, "invoice.pdf");
        std::fs::write(d.path().join("a new file.txt"), b"x").unwrap();
        std::fs::remove_file(d.path().join("notes.txt")).unwrap();
        f.refresh();
        assert_eq!(
            shown(&f),
            [
                "Desktop",
                "Documents",
                "Downloads",
                "Music",
                "Pictures",
                "Videos",
                "a new file.txt",
                "invoice.pdf"
            ]
        );
        assert_eq!(f.selection().rows().collect::<Vec<_>>(), [7]);
        // The open folder is deleted: Files opens the nearest one that is left.
        let mut g = Files::new(
            d.path(),
            &Start {
                at: Some(d.path().join("Documents/Reports")),
                select: Some("q3.pdf".into()),
            },
            english(),
            Fonts::none(),
            (900.0, 600.0),
        );
        assert_eq!(g.selection().count(), 1);
        std::fs::remove_dir_all(d.path().join("Documents/Reports")).unwrap();
        g.refresh();
        assert_eq!(g.dir(), d.path().join("Documents"));
    }

    /// A start folder outside the home, or one that does not exist, opens the home.
    #[test]
    fn start_arguments_stay_inside_the_home() {
        let d = home();
        let at = |p: PathBuf| {
            Files::new(
                d.path(),
                &Start {
                    at: Some(p),
                    select: Some("notes.txt".into()),
                },
                english(),
                Fonts::none(),
                (900.0, 600.0),
            )
        };
        let f = at("/etc".into());
        assert_eq!(f.dir(), d.path());
        assert_eq!(f.selection().rows().collect::<Vec<_>>(), [7]);
        let f = at(d.path().join("Documents/../.."));
        assert_eq!(f.dir(), d.path());
        let f = at(d.path().join("missing"));
        assert_eq!(f.dir(), d.path());
    }

    /// A folder with ten thousand files is scrolled to both ends, selected and painted quickly.
    #[test]
    fn ten_thousand_entries() {
        let d = TestDir::new();
        for i in 0..10_000 {
            std::fs::write(d.path().join(format!("file {i:05}.txt")), b"").unwrap();
        }
        let mut f = files(&d);
        assert_eq!(f.entries().len(), 10_000);
        f.key(evdev::KEY_END, NONE);
        let l = *f.layout();
        assert_eq!(f.scroll(), l.max_scroll(10_000));
        assert_eq!(l.visible_rows(f.scroll(), 10_000).end, 10_000);
        f.scroll_by(-1e9);
        assert_eq!(f.scroll(), 0.0);
        f.scroll_by(240.0);
        assert_eq!(f.scroll(), 240.0);
        f.key(evdev::KEY_A, CTRL);
        assert_eq!(f.status_left(), "10,000 selected · 0 B");
        // Painting stays fast, because only the rows in view are drawn.
        let t = std::time::Instant::now();
        let (w, h) = (1800usize, 1200usize);
        let mut px = vec![0u32; w * h];
        let mut c = crate::canvas::Canvas::new(&mut px, w, h, 2.0);
        crate::view::paint(&f, &mut c, Instant::now());
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    /// When the path is too long its middle becomes "…", and the last crumb still fits.
    #[test]
    fn long_paths_collapse_the_breadcrumb() {
        let d = TestDir::new();
        let deep = d
            .path()
            .join("a rather long folder name")
            .join("another long folder name")
            .join("and yet another one here")
            .join("and the one we are in, which is long too");
        std::fs::create_dir_all(&deep).unwrap();
        let f = Files::new(
            d.path(),
            &Start {
                at: Some(deep),
                select: None,
            },
            english(),
            Fonts::none(),
            (500.0, 400.0),
        );
        let c = f.crumbs();
        assert_eq!(c[0].label, "Home");
        assert_eq!(c[1].label, "…");
        assert!(c.last().unwrap().current);
        let area = f.layout().crumbs;
        assert!(c.last().unwrap().rect.right() <= area.right() + 0.5);
    }
}
