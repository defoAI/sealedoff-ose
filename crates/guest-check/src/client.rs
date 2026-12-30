// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens the check app's window, counts what reaches it, and does what each key asks for.
//!
//! The window is made with Wayland's own messages, without a toolkit. So what the app reports is
//! what the compositor sent, and nothing in between can hide a mistake.
//!
//! How it works:
//! 1. [`main`] connects to the compositor, makes the pictures of the window and its two menus in
//!    shared memory, and opens the window.
//! 2. Each message from the compositor calls the `event` function for the object it is about.
//! 3. A key or a click is counted and carried out, and the window is painted again with the new
//!    numbers in its first pixels ([`App::draw`]).
//!
//! Where it fits:
//! - `main.rs` starts it. What each key does is described in `lib.rs`, with the texts and files
//!   used here.
//! - `tone.rs` plays the tone and uses the microphone.
//! - The agent's program ([`OPENER`]) opens and sends files, as it does for any app.

use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};

use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
    wl_data_source, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::xdg::shell::client::{
    xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base,
};

use sealedoff_protocol::evdev::{BTN_RIGHT, KEY_C, KEY_ESC, KEY_V};

use sealedoff_guest_check::{
    fnv1a, BAD_TEXT, BIG_FILE, BIG_FILE_BYTES, CHECK_FILE, CHECK_FILE_TEXT, CHECK_FOLDER,
    CHECK_FOLDER_FILES, CHECK_LINES, CHECK_LINK, CHECK_SCRIPTS, CHECK_TEXT, INCOMING, KEY_BAD,
    KEY_HEAR, KEY_HEARD, KEY_LANGUAGE, KEY_LINES, KEY_OPEN_FILE, KEY_OPEN_LINK, KEY_READ_NAMED,
    KEY_READ_OWN, KEY_READ_RECEIVED, KEY_SCRIPTS, KEY_SEND_BIG, KEY_SEND_COPY, KEY_SEND_FOLDER,
    KEY_SEND_MOVE, KEY_SEND_NAMED, KEY_TONE, MENU_CHOSEN, MENU_COLOR, MENU_SIZE, NAMED_FILES,
    OPENER, SUBMENU_COLOR, TONE_SECONDS,
};

/// The window's size in pixels. The app keeps it, whatever size it is asked for.
const W: i32 = 1440;
const H: i32 = 900;
/// The type of the text that the app copies and pastes.
const TEXT: &str = "text/plain;charset=utf-8";
/// The bit for Control in the keyboard's modifier mask.
const CONTROL: u32 = 4;

/// An open menu: its surface, and the two objects that make the surface a menu.
struct Menu {
    surface: wl_surface::WlSurface,
    xs: xdg_surface::XdgSurface,
    popup: xdg_popup::XdgPopup,
}

/// The state of the app: what the compositor offers, its window and menus, and what it has counted.
#[derive(Default)]
struct App {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    device: Option<wl_data_device::WlDataDevice>,
    surface: Option<wl_surface::WlSurface>,
    /// The window, as the parent of the first menu.
    window: Option<xdg_surface::XdgSurface>,
    /// The open menus: the first, and the one opened from it.
    menus: Vec<Menu>,
    /// The picture of each menu, in the same order.
    menu_buffers: Vec<wl_buffer::WlBuffer>,
    /// The surface that has the keyboard.
    typing_in: Option<wl_surface::WlSurface>,
    /// The surface that the pointer is in.
    over: Option<wl_surface::WlSurface>,
    /// Where the pointer is on that surface.
    at: (i32, i32),
    /// The window's picture, as the compositor knows it.
    buffer: Option<wl_buffer::WlBuffer>,
    /// The same picture, as the app paints it.
    pixels: Option<&'static mut [u32]>,
    /// Whether the compositor has told the window its size, after which it may be painted.
    configured: bool,
    /// The count in pixel 0.
    keys: u32,
    /// Whether Control is held.
    ctrl: bool,
    /// The clipboard, as the compositor last offered it.
    selection: Option<wl_data_offer::WlDataOffer>,
    /// Whether the clipboard has text.
    offered_text: bool,
    /// The two numbers in pixels 1 and 2: mostly the length and the hash of a text.
    pasted: (u32, u32),
    /// What the app itself has copied, while that is on the clipboard. A paste then takes this text
    /// directly: reading it through the compositor would make the app wait for itself.
    own: Option<(wl_data_source::WlDataSource, &'static str)>,
    /// Whether the app copies without being asked, after the key `h`.
    bad: bool,
    /// The text for the next copy, if it is not to be the usual one.
    next: Option<&'static str>,
}

impl App {
    /// Paints the window in a colour that changes with the count, with the three numbers in its
    /// first pixels.
    fn draw(&mut self) {
        let (Some(surface), Some(buffer), Some(pixels)) =
            (&self.surface, &self.buffer, self.pixels.as_deref_mut())
        else {
            return;
        };
        let k = self.keys;
        let color = 0xff00_0000
            | (k.wrapping_mul(0x3d) & 0xff) << 16
            | (k.wrapping_mul(0x9b) & 0xff) << 8
            | 0x60;
        pixels.fill(color);
        pixels[0] = k;
        pixels[1] = self.pasted.0;
        pixels[2] = self.pasted.1;
        surface.attach(Some(buffer), 0, 0);
        surface.damage_buffer(0, 0, W, H);
        surface.commit();
    }

    /// Opens a menu at the pointer: from the window, or from the topmost menu. Does nothing when
    /// both menus are open.
    fn open_menu(&mut self, serial: u32, qh: &QueueHandle<Self>) {
        let (Some(compositor), Some(wm), Some(seat), Some(window)) =
            (&self.compositor, &self.wm, &self.seat, &self.window)
        else {
            return;
        };
        if self.menus.len() == self.menu_buffers.len() {
            return;
        }
        let place = wm.create_positioner(qh, ());
        place.set_size(MENU_SIZE.0, MENU_SIZE.1);
        place.set_anchor_rect(self.at.0, self.at.1, 1, 1);
        place.set_anchor(xdg_positioner::Anchor::BottomRight);
        place.set_gravity(xdg_positioner::Gravity::BottomRight);
        place.set_constraint_adjustment(
            xdg_positioner::ConstraintAdjustment::SlideX
                | xdg_positioner::ConstraintAdjustment::SlideY,
        );
        let surface = compositor.create_surface(qh, ());
        let xs = wm.get_xdg_surface(&surface, qh, ());
        let parent = self.menus.last().map_or(window, |m| &m.xs);
        let popup = xs.get_popup(Some(parent), &place, qh, ());
        popup.grab(seat, serial);
        surface.commit();
        place.destroy();
        self.menus.push(Menu { surface, xs, popup });
    }

    /// Closes the menus above the first `keep`, the topmost first, as Wayland requires.
    fn close_menus(&mut self, keep: usize) {
        while self.menus.len() > keep {
            let Some(m) = self.menus.pop() else { return };
            m.popup.destroy();
            m.xs.destroy();
            m.surface.destroy();
        }
    }

    /// Puts `text` on the clipboard. `serial` is that of the key press, which Wayland asks for.
    fn copy(&mut self, serial: u32, qh: &QueueHandle<Self>, text: &'static str) {
        let (Some(manager), Some(device)) = (&self.manager, &self.device) else {
            return;
        };
        let source = manager.create_data_source(qh, text);
        source.offer(TEXT.into());
        source.offer("UTF8_STRING".into());
        device.set_selection(Some(&source), serial);
        self.own = Some((source, text));
    }

    /// Reads the text on the clipboard and keeps its length and hash, or 0 and 0 if there is no
    /// text. It waits until the app that copied has written everything.
    fn paste(&mut self, conn: &Connection) {
        if let Some((_, text)) = self.own {
            self.pasted = (text.len() as u32, fnv1a(text.as_bytes()));
            return;
        }
        let Some(offer) = self.selection.as_ref().filter(|_| self.offered_text) else {
            self.pasted = (0, 0);
            return;
        };
        let mut fds = [0; 2];
        // SAFETY: the array has room for the two descriptors that the call writes.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return;
        }
        // SAFETY: both descriptors were just made, and nothing else owns them.
        let (mut read, write) = unsafe {
            (
                std::fs::File::from_raw_fd(fds[0]),
                OwnedFd::from_raw_fd(fds[1]),
            )
        };
        offer.receive(TEXT.into(), write.as_fd());
        drop(write);
        let _ = conn.flush();
        let mut text = Vec::new();
        let _ = read.read_to_end(&mut text);
        self.pasted = (text.len() as u32, fnv1a(&text));
    }
}

/// The compositor lists what it offers, and the app takes what it needs.
impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    app.compositor = Some(registry.bind(name, version.min(4), qh, ()))
                }
                "wl_shm" => app.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => app.wm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => app.seat = Some(registry.bind(name, version.min(5), qh, ())),
                "wl_data_device_manager" => {
                    app.manager = Some(registry.bind(name, version.min(3), qh, ()))
                }
                _ => {}
            }
        }
    }
}

/// The compositor asks whether the app is still alive.
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm.pong(serial);
        }
    }
}

/// The compositor has placed the window or a menu, which may now be painted.
impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        app: &mut Self,
        xs: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xs.ack_configure(serial);
            if let Some(i) = app.menus.iter().position(|m| m.xs == *xs) {
                let surface = &app.menus[i].surface;
                surface.attach(Some(&app.menu_buffers[i]), 0, 0);
                surface.damage_buffer(0, 0, MENU_SIZE.0, MENU_SIZE.1);
                surface.commit();
                return;
            }
            if !app.configured {
                app.configured = true;
                app.draw();
            }
        }
    }
}

/// The compositor closes a menu, and the app closes those opened from it too.
impl Dispatch<xdg_popup::XdgPopup, ()> for App {
    fn event(
        app: &mut Self,
        popup: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_popup::Event::PopupDone = event {
            if let Some(i) = app.menus.iter().position(|m| m.popup == *popup) {
                app.close_menus(i);
            }
        }
    }
}

/// The compositor says that there is a keyboard or a pointer.
impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
            if caps.contains(wl_seat::Capability::Pointer) {
                seat.get_pointer(qh, ());
            }
        }
    }
}

/// A key press is counted, and then does what `lib.rs` says of it.
impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, .. } => app.typing_in = Some(surface),
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => {
                app.ctrl = mods_depressed & CONTROL != 0;
            }
            wl_keyboard::Event::Key {
                serial,
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                app.keys += 1;
                // Escape closes a menu only if the menu has the keyboard, as in any app. So a test
                // sees that the compositor gave it the keyboard.
                if key == KEY_ESC && app.menus.last().map(|m| &m.surface) == app.typing_in.as_ref()
                {
                    app.close_menus(app.menus.len().saturating_sub(1));
                }
                match (app.ctrl, key) {
                    (true, KEY_C) => {
                        let text = app.next.take().unwrap_or(CHECK_TEXT);
                        app.copy(serial, qh, text);
                        if app.bad {
                            app.copy(serial, qh, BAD_TEXT);
                        }
                    }
                    (true, KEY_V) => app.paste(conn),
                    (true, _) => {}
                    (false, k) if k == KEY_BAD.code => {
                        app.bad = true;
                        app.copy(serial, qh, BAD_TEXT);
                    }
                    (false, k) if k == KEY_LINES.code => app.next = Some(CHECK_LINES),
                    (false, k) if k == KEY_SCRIPTS.code => app.next = Some(CHECK_SCRIPTS),
                    (false, k) if k == KEY_OPEN_FILE.code => open_elsewhere(Some(CHECK_FILE)),
                    (false, k) if k == KEY_OPEN_LINK.code => open_elsewhere(None),
                    (false, k) if k == KEY_SEND_COPY.code => send_check(Sample::File, "--copy"),
                    (false, k) if k == KEY_SEND_MOVE.code => send_check(Sample::File, "--move"),
                    (false, k) if k == KEY_SEND_FOLDER.code => send_check(Sample::Folder, "--copy"),
                    (false, k) if k == KEY_SEND_BIG.code => send_check(Sample::Big, "--copy"),
                    (false, k) if k == KEY_SEND_NAMED.code => send_check(Sample::Named, "--copy"),
                    (false, k) if k == KEY_READ_NAMED.code => app.pasted = named_received(),
                    (false, k) if k == KEY_LANGUAGE.code => {
                        let l = language();
                        app.pasted = (l.len() as u32, fnv1a(l.as_bytes()))
                    }
                    (false, k) if k == KEY_READ_RECEIVED.code => {
                        app.pasted = read_check(newest_received().as_deref())
                    }
                    (false, k) if k == KEY_READ_OWN.code => {
                        app.pasted = read_check(Some(std::path::Path::new(CHECK_FILE)))
                    }
                    (false, k) if k == KEY_TONE.code => {
                        std::thread::spawn(|| {
                            if let Err(e) = crate::tone::play(TONE_SECONDS) {
                                eprintln!("no tone: {e}");
                            }
                        });
                    }
                    (false, k) if k == KEY_HEAR.code => crate::tone::hear(),
                    (false, k) if k == KEY_HEARD.code => app.pasted = crate::tone::heard(),
                    _ => {}
                }
                app.draw();
            }
            _ => {}
        }
    }
}

/// A click counts like a key, so that a test can follow it to the app. A right-click opens a menu
/// and is not counted, and a click on a menu counts as a choice.
impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                app.over = Some(surface);
                app.at = (surface_x as i32, surface_y as i32);
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => app.at = (surface_x as i32, surface_y as i32),
            wl_pointer::Event::Button {
                serial,
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                let on = app
                    .menus
                    .iter()
                    .position(|m| Some(&m.surface) == app.over.as_ref());
                match (button, on) {
                    (BTN_RIGHT, on) => {
                        app.close_menus(on.map_or(0, |i| i + 1));
                        app.open_menu(serial, qh);
                    }
                    (_, Some(_)) => {
                        app.keys += MENU_CHOSEN;
                        app.close_menus(0);
                    }
                    (_, None) => {
                        app.keys += 1;
                        app.close_menus(0);
                    }
                }
                app.draw();
            }
            _ => {}
        }
    }
}

/// The compositor offers what is on the clipboard now.
impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_device::Event::Selection { id } = event {
            if let Some(old) = app.selection.take() {
                if Some(&old) != id.as_ref() {
                    old.destroy();
                }
            }
            app.selection = id;
            // The types of the data were listed before this, in messages about the offer.
            app.offered_text = app.selection.as_ref().is_some_and(|o| {
                o.data::<std::sync::Mutex<bool>>()
                    .is_some_and(|t| *t.lock().unwrap())
            });
        }
    }

    event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, std::sync::Mutex::new(false)),
    ]);
}

/// An offer lists its types, and the app notes whether text is one of them.
impl Dispatch<wl_data_offer::WlDataOffer, std::sync::Mutex<bool>> for App {
    fn event(
        _: &mut Self,
        _: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        has_text: &std::sync::Mutex<bool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            if mime_type == TEXT {
                *has_text.lock().unwrap() = true;
            }
        }
    }
}

/// Another app pastes the text copied here, or the clipboard has got something else.
impl Dispatch<wl_data_source::WlDataSource, &'static str> for App {
    fn event(
        app: &mut Self,
        source: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        text: &&'static str,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                let _ = std::fs::File::from(fd).write_all(text.as_bytes());
            }
            wl_data_source::Event::Cancelled => {
                // When the app's own next copy has replaced this one, `own` holds that one already
                // and is kept.
                if app.own.as_ref().is_some_and(|(s, _)| s == source) {
                    app.own = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}

/// Opens `file` in a throwaway, or the check link if there is none, in the way an app would.
///
/// The file is written first. The opener runs until the Mac has answered, so a thread waits for its
/// end.
fn open_elsewhere(file: Option<&str>) {
    let target = match file {
        Some(path) => {
            if std::fs::write(path, CHECK_FILE_TEXT).is_err() {
                return;
            }
            path
        }
        None => CHECK_LINK,
    };
    if let Ok(mut child) = std::process::Command::new(OPENER)
        .args(["open", target])
        .stdout(std::process::Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || child.wait());
    }
}

/// What a key sends.
#[derive(Clone, Copy)]
enum Sample {
    /// [`CHECK_FILE`].
    File,
    /// [`CHECK_FOLDER`].
    Folder,
    /// [`BIG_FILE`].
    Big,
    /// [`NAMED_FILES`].
    Named,
}

/// Writes `sample` and has the agent send it, as Files does. `mode` is `--copy` or `--move`. This
/// is done on a thread, so that neither the writing nor the wait for the agent holds up the window.
fn send_check(sample: Sample, mode: &'static str) {
    std::thread::spawn(move || {
        let paths = match sample {
            Sample::File => {
                std::fs::write(CHECK_FILE, CHECK_FILE_TEXT).map(|()| vec![CHECK_FILE.into()])
            }
            Sample::Folder => write_folder().map(|()| vec![CHECK_FOLDER.into()]),
            Sample::Big => write_big().map(|()| vec![BIG_FILE.into()]),
            Sample::Named => write_named(),
        };
        let Ok(paths) = paths else {
            return;
        };
        let _ = std::process::Command::new(OPENER)
            .args(["send", mode])
            .args(paths)
            .stdout(std::process::Stdio::null())
            .status();
    });
}

/// Writes [`NAMED_FILES`] in the home, and returns their paths.
fn write_named() -> std::io::Result<Vec<String>> {
    let home = std::path::Path::new(CHECK_FILE).with_file_name("");
    NAMED_FILES
        .iter()
        .map(|(name, text)| {
            let p = home.join(name);
            std::fs::write(&p, text)?;
            Ok(p.to_string_lossy().into_owned())
        })
        .collect()
}

/// Returns how many of [`NAMED_FILES`] have arrived whole, and how many with other bytes.
fn named_received() -> (u32, u32) {
    let from: Vec<_> = std::fs::read_dir(INCOMING)
        .into_iter()
        .flatten()
        .flatten()
        .collect();
    let (mut whole, mut other) = (0, 0);
    for (name, text) in NAMED_FILES {
        let came: Vec<_> = from
            .iter()
            .filter_map(|d| std::fs::read(d.path().join(name)).ok())
            .collect();
        if came.iter().any(|b| b != text.as_bytes()) {
            other += 1;
        } else if !came.is_empty() {
            whole += 1;
        }
    }
    (whole, other)
}

/// Returns the language the app was started in, such as `ja` for `ja_JP.UTF-8`, or an empty text if
/// none is set.
fn language() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .and_then(|v| v.split(['_', '.', '@']).next().map(String::from))
        .unwrap_or_default()
}

/// Makes [`CHECK_FOLDER`] with its files.
fn write_folder() -> std::io::Result<()> {
    let root = std::path::Path::new(CHECK_FOLDER);
    for (rel, text) in CHECK_FOLDER_FILES {
        let p = root.join(rel);
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(p, text)?;
    }
    Ok(())
}

/// Writes [`BIG_FILE`], 1 MiB at a time. The zeros are really written, so that the file takes its
/// room on the disk.
fn write_big() -> std::io::Result<()> {
    let mut f = std::fs::File::create(BIG_FILE)?;
    let chunk = vec![0u8; 1 << 20];
    for _ in 0..BIG_FILE_BYTES / chunk.len() as u64 {
        f.write_all(&chunk)?;
    }
    f.sync_all()
}

/// Returns the newest `sealedoff-check*.txt` that has arrived from another Space, by the time it
/// was put in its place.
fn newest_received() -> Option<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let name = std::path::Path::new(CHECK_FILE).file_stem()?.to_str()?;
    std::fs::read_dir(INCOMING)
        .ok()?
        .flatten()
        .flat_map(|from| {
            std::fs::read_dir(from.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(name) && n.ends_with(".txt"))
        })
        .filter_map(|e| {
            let m = std::fs::symlink_metadata(e.path()).ok()?;
            m.is_file().then(|| ((m.ctime(), m.ctime_nsec()), e.path()))
        })
        .max()
        .map(|(_, p)| p)
}

/// Returns the length and the hash of a file, or 0 and 0 if there is none.
fn read_check(path: Option<&std::path::Path>) -> (u32, u32) {
    match path.and_then(|p| std::fs::read(p).ok()) {
        Some(b) => (b.len() as u32, fnv1a(&b)),
        None => (0, 0),
    }
}

delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_buffer::WlBuffer);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(App: ignore xdg_positioner::XdgPositioner);
delegate_noop!(App: ignore wl_data_device_manager::WlDataDeviceManager);

/// Opens the window, and then handles what the compositor sends.
///
/// It never returns: a request to close the window is ignored. The program ends with an error if
/// there is no compositor, or when the compositor goes away.
pub fn main() {
    let conn = Connection::connect_to_env().expect("WAYLAND_DISPLAY");
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    // The first round trip brings what the compositor offers, and the second what the seat has.
    let mut app = App::default();
    queue.roundtrip(&mut app).expect("registry");
    queue.roundtrip(&mut app).expect("seat");
    if let (Some(m), Some(seat)) = (&app.manager, &app.seat) {
        app.device = Some(m.get_data_device(seat, &qh, ()));
    }

    // The shared memory holds the window's picture, and then one picture for each menu.
    let window = (W * H * 4) as usize;
    let menu = (MENU_SIZE.0 * MENU_SIZE.1 * 4) as usize;
    let colors = [MENU_COLOR, SUBMENU_COLOR];
    let size = window + colors.len() * menu;
    // SAFETY: the arguments are a constant C string and a number.
    let fd = unsafe { libc::memfd_create(c"sealedoff-check".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0, "memory for the window");
    // SAFETY: the descriptor was just made, and nothing else owns it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let file = std::fs::File::from(fd);
    file.set_len(size as u64).expect("size the pool");
    // SAFETY: this is a new mapping at an address the system chooses, so it covers nothing in use.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            std::os::fd::AsRawFd::as_raw_fd(&file),
            0,
        )
    };
    assert_ne!(ptr, libc::MAP_FAILED, "the window's memory");
    // SAFETY: the slice is that whole mapping, which is never unmapped and starts on a page, so on
    // a multiple of 4. The compositor only reads it.
    let all = unsafe { std::slice::from_raw_parts_mut(ptr as *mut u32, size / 4) };
    let (pixels, menus) = all.split_at_mut(window / 4);
    for (picture, color) in menus.chunks_mut(menu / 4).zip(colors) {
        picture.fill(color);
    }
    app.pixels = Some(pixels);

    // The compositor is given the same memory, divided into the same pictures.
    let pool = app
        .shm
        .as_ref()
        .expect("wl_shm")
        .create_pool(file.as_fd(), size as i32, &qh, ());
    app.buffer = Some(pool.create_buffer(0, W, H, W * 4, wl_shm::Format::Xrgb8888, &qh, ()));
    for i in 0..colors.len() {
        app.menu_buffers.push(pool.create_buffer(
            (window + i * menu) as i32,
            MENU_SIZE.0,
            MENU_SIZE.1,
            MENU_SIZE.0 * 4,
            wl_shm::Format::Xrgb8888,
            &qh,
            (),
        ));
    }
    // The window opens. Its first picture follows when the compositor has told it its size.
    let surface = app
        .compositor
        .as_ref()
        .expect("wl_compositor")
        .create_surface(&qh, ());
    let xs = app
        .wm
        .as_ref()
        .expect("xdg_wm_base")
        .get_xdg_surface(&surface, &qh, ());
    let toplevel = xs.get_toplevel(&qh, ());
    toplevel.set_title("SealedOff check".into());
    surface.commit();
    app.surface = Some(surface);
    app.window = Some(xs);

    loop {
        queue.blocking_dispatch(&mut app).expect("dispatch");
    }
}
