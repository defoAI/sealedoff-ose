// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Connects Files to Wayland: its window, its keyboard and pointer, and the commands it runs.
//!
//! [`Files`] knows nothing of Wayland. This file passes each event on to it, shows what it paints,
//! and does what it asks for. One thread does all of this, so nothing here may wait for long.
//!
//! How it works:
//! 1. [`main`] connects to the compositor and makes one window (an xdg toplevel).
//! 2. Its loop handles the events that have come, starts and collects commands, repeats a held key,
//!    and paints when something changed.
//! 3. Then it sleeps until the next event, or until the next thing is due (`Shell::timeout`).
//!
//! The window is painted into memory shared with the compositor (`wl_shm`). There are at most two
//! buffers, so one can be painted while the compositor still reads the other.
//!
//! Where it fits:
//! - Started by `main.rs`; the state is in the library's `app.rs`, and `view.rs` paints it.
//! - The other side is `crates/guest-compositor`.

use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wayland_client::backend::WaylandError;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::keymap::Keymap;
use sealedoff_guest_files::app::{Button, Effect, Files, Mods};
use sealedoff_guest_files::canvas::Canvas;
use sealedoff_guest_files::commands::CommandLine;
use sealedoff_guest_files::language::Language;
use sealedoff_guest_files::text::Fonts;
use sealedoff_guest_files::{ensure_home_folders, in_home, parse_args, view, words, HOME};
use sealedoff_protocol::evdev::{self, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};

/// The app's id, by which the agent knows Files too (`FILES_ID` in `crates/guest-agent`).
const APP_ID: &str = "sealedoff.files";
/// The bit of Shift in the compositor's modifier masks, as xkb's keymaps number them.
const SHIFT: u32 = 1;
/// The bit of Control in the same masks.
const CONTROL: u32 = 4;
/// The largest width or height that is painted, in logical pixels. It guards against a size that
/// would need far too much memory.
const MAX_SIDE: i32 = 8192;

/// An image of the window in memory shared with the compositor. Dropping it frees the memory.
struct Buffer {
    buffer: wl_buffer::WlBuffer,
    /// The first pixel of the mapped memory.
    ptr: *mut u32,
    /// How many pixels it holds.
    len: usize,
    /// Width and height in physical pixels.
    w: i32,
    h: i32,
    /// True from when the buffer is handed to the compositor until the compositor releases it.
    busy: Arc<AtomicBool>,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        // SAFETY: mapped with this length in `create_buffer`, and unmapped only here.
        unsafe { libc::munmap(self.ptr.cast(), self.len * 4) };
    }
}

/// Makes a buffer of `w` × `h` physical pixels. Returns `None` when there is no memory for it.
fn create_buffer(shm: &wl_shm::WlShm, w: i32, h: i32, qh: &QueueHandle<Shell>) -> Option<Buffer> {
    let stride = w.checked_mul(4)?;
    let size = stride.checked_mul(h)? as usize;
    // Memory with a file descriptor, but no file on a disk, which can be passed to the compositor.
    // SAFETY: a constant C string and a number.
    let fd = unsafe { libc::memfd_create(c"sealedoff-files".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    // SAFETY: just made, and owned by nothing else.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    file.set_len(size as u64).ok()?;
    // SAFETY: a new mapping where the system chooses, so over nothing that is in use.
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return None;
    }
    // The compositor maps the same memory. The pool is only needed to make the buffer.
    let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
    let busy = Arc::new(AtomicBool::new(false));
    let buffer = pool.create_buffer(0, w, h, stride, wl_shm::Format::Xrgb8888, qh, busy.clone());
    pool.destroy();
    Some(Buffer {
        buffer,
        ptr: ptr.cast(),
        len: size / 4,
        w,
        h,
        busy,
    })
}

/// The connection's state: the window, what Wayland offers, and what is under way.
struct Shell {
    /// What the window shows, and what an event does to it.
    files: Files,
    /// The compositor's interfaces, once it has announced them.
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
    /// At most two, both of the window's current size.
    buffers: Vec<Buffer>,
    /// True once the compositor has given the window its first size. Nothing may be painted before.
    configured: bool,
    /// The window's size in logical pixels.
    size: (i32, i32),
    /// A new size, which counts from the next `xdg_surface` configure.
    pending_size: Option<(i32, i32)>,
    /// Physical pixels for each logical one.
    scale: i32,
    /// The window has to be painted although [`Files`] did not change: its size or scale did, or
    /// both buffers were in use.
    owed: bool,
    /// Whether Shift and Ctrl are held, for shortcuts.
    mods: Mods,
    /// The keymap's file and size, until the first key that may type something: only then is it
    /// read.
    keymap: Option<(OwnedFd, u32)>,
    /// The keymap once it was read; `None` also when it could not be.
    typing: Option<Keymap>,
    /// The modifiers held, latched and locked, and the layout: together they decide what a key
    /// types.
    typing_with: [u32; 4],
    /// The key that is held, and when it repeats next.
    repeat: Option<(u32, Instant)>,
    /// How often a key repeats, in times a second; 0 or less for never.
    repeat_rate: i32,
    /// How long a key is held before it repeats, in milliseconds.
    repeat_delay: i32,
    /// How far the pointer has scrolled since its last frame event.
    axis: f64,
    /// The commands that are running, with the id under which [`Files`] knows each.
    children: Vec<(u64, Child)>,
    /// The window is to close.
    quit: bool,
}

impl Shell {
    /// Passes the character that a key types on to the search for a name. With Ctrl held the key is
    /// a shortcut and types nothing.
    fn type_key(&mut self, key: u32) {
        if self.mods.ctrl {
            return;
        }
        if let Some((fd, size)) = self.keymap.take() {
            self.typing = read_keymap(fd, size).and_then(|t| Keymap::read(&t));
        }
        let [depressed, latched, locked, group] = self.typing_with;
        let typed = self.typing.as_mut().and_then(|k| {
            k.set(depressed, latched, locked, group);
            k.typed(key)
        });
        if let Some(c) = typed {
            self.files.typed(c.encode_utf8(&mut [0; 4]), Instant::now());
        }
    }

    /// Paints the window into a free buffer and hands it to the compositor. If the compositor still
    /// uses both buffers, the painting is put off until it releases one.
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let (Some(surface), Some(shm)) = (self.surface.clone(), self.shm.clone()) else {
            return;
        };
        if !self.configured {
            return;
        }
        let k = self.scale.max(1);
        let (pw, ph) = (self.size.0 * k, self.size.1 * k);
        // Buffers of another size are of no use any more.
        self.buffers.retain(|b| b.w == pw && b.h == ph);
        // Take a free buffer, or make the second one.
        let i = match self
            .buffers
            .iter()
            .position(|b| !b.busy.load(Ordering::Acquire))
        {
            Some(i) => i,
            None if self.buffers.len() < 2 => match create_buffer(&shm, pw, ph, qh) {
                Some(b) => {
                    self.buffers.push(b);
                    self.buffers.len() - 1
                }
                None => return,
            },
            None => {
                // The compositor uses both. The loop paints when one is released.
                self.owed = true;
                return;
            }
        };
        // Paint everything.
        self.owed = false;
        let b = &self.buffers[i];
        // SAFETY: this is the whole of the buffer's own mapping, which starts on a page. No other
        // slice of it is alive, and the compositor, which only reads it, has given it back.
        let px = unsafe { std::slice::from_raw_parts_mut(b.ptr, b.len) };
        let mut canvas = Canvas::new(px, pw as usize, ph as usize, k as f32);
        view::paint(&self.files, &mut canvas, Instant::now());
        // Hand the buffer over. It must not be touched until the compositor releases it.
        b.busy.store(true, Ordering::Release);
        surface.set_buffer_scale(k);
        surface.attach(Some(&b.buffer), 0, 0);
        surface.damage_buffer(0, 0, pw, ph);
        surface.commit();
    }

    /// Does what [`Files`] asked for: starts commands, or closes the window. A command that cannot
    /// be started is reported as failed.
    fn run_effects(&mut self) {
        for e in self.files.take_effects() {
            match e {
                Effect::Quit => self.quit = true,
                Effect::Run { id, command } => match spawn(&command) {
                    Ok(child) => self.children.push((id, child)),
                    Err(e) => {
                        eprintln!("files: {}: {e}", command.program.display());
                        self.files.job_done(id, false, "", Instant::now());
                    }
                },
            }
        }
    }

    /// Collects the commands that have ended, and tells [`Files`] how each went. It does not wait
    /// for one that still runs.
    fn reap(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while i < self.children.len() {
            match self.children[i].1.try_wait() {
                Ok(Some(status)) => {
                    let (id, mut child) = self.children.swap_remove(i);
                    let mut said = String::new();
                    // The agent prints one word or number. It is in the pipe already, because the
                    // program has ended.
                    if let Some(out) = child.stdout.take() {
                        let _ = out.take(256).read_to_string(&mut said);
                    }
                    self.files.job_done(id, status.success(), &said, now);
                }
                Ok(None) => i += 1,
                Err(_) => {
                    let (id, _) = self.children.swap_remove(i);
                    self.files.job_done(id, false, "", now);
                }
            }
        }
    }

    /// Presses the held key again when that is due.
    fn repeat_due(&mut self, now: Instant) {
        if let Some((key, at)) = self.repeat {
            if now >= at && self.repeat_rate > 0 {
                self.files.key(key, self.mods);
                let every = Duration::from_millis(1000 / self.repeat_rate.max(1) as u64);
                self.repeat = Some((key, now.max(at) + every));
            }
        }
    }

    /// Returns how long the loop may sleep: half a second at most, for `Files::tick`; less while a
    /// command runs or a key is held.
    fn timeout(&self, now: Instant) -> Duration {
        let mut t = Duration::from_millis(500);
        if !self.children.is_empty() {
            t = t.min(Duration::from_millis(100));
        }
        if let Some((_, at)) = self.repeat {
            t = t.min(at.saturating_duration_since(now));
        }
        t
    }
}

/// Reads the text of a keymap, 4 MiB at most, from the file the compositor sent.
fn read_keymap(fd: OwnedFd, size: u32) -> Option<Vec<u8>> {
    use std::os::unix::fs::FileExt;
    let mut text = vec![0; size.min(4 << 20) as usize];
    // Read from the start, whatever the file's position: other clients may share this file.
    std::fs::File::from(fd).read_exact_at(&mut text, 0).ok()?;
    Some(text)
}

/// Starts a command, with its output in a pipe for `Shell::reap`.
fn spawn(c: &CommandLine) -> std::io::Result<Child> {
    Command::new(&c.program)
        .args(&c.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
}

/// Returns how far local time is ahead of UTC, in seconds.
fn utc_offset() -> i64 {
    // SAFETY: a number to read and a whole `tm` to write to, for which all zeros is a value.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            0
        } else {
            tm.tm_gmtoff
        }
    }
}

// The compositor announces what it offers; Files asks for what it needs of it.
impl Dispatch<wl_registry::WlRegistry, ()> for Shell {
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
                "wl_compositor" if version >= 3 => {
                    app.compositor = Some(registry.bind(name, version.min(4), qh, ()))
                }
                "wl_shm" => app.shm = Some(registry.bind(name, 1, qh, ())),
                "xdg_wm_base" => app.wm = Some(registry.bind(name, 1, qh, ())),
                "wl_seat" => {
                    registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ());
                }
                "wl_output" if version >= 2 => {
                    registry.bind::<wl_output::WlOutput, _, _>(name, 2, qh, ());
                }
                _ => {}
            }
        }
    }
}

// The scale of the screen.
impl Dispatch<wl_output::WlOutput, ()> for Shell {
    fn event(
        app: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event {
            let k = factor.clamp(1, 4);
            if k != app.scale {
                app.scale = k;
                app.owed = true;
            }
        }
    }
}

// The compositor asks whether Files still answers.
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Shell {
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

// The compositor has finished describing the window's new state, which counts from now on.
impl Dispatch<xdg_surface::XdgSurface, ()> for Shell {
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
            if let Some(size) = app.pending_size.take() {
                app.size = size;
            }
            app.files.resize(app.size.0 as f32, app.size.1 as f32);
            app.configured = true;
            app.owed = true;
        }
    }
}

// The size the compositor wants for the window, and its wish to close it.
impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Shell {
    fn event(
        app: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } if width > 0 && height > 0 => {
                app.pending_size = Some((width.min(MAX_SIDE), height.min(MAX_SIDE)));
            }
            xdg_toplevel::Event::Close => app.quit = true,
            _ => {}
        }
    }
}

// The seat has a keyboard or a pointer.
impl Dispatch<wl_seat::WlSeat, ()> for Shell {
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

// Keys, and what they mean.
impl Dispatch<wl_keyboard::WlKeyboard, ()> for Shell {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => app.keymap = Some((fd, size)),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                // For typing all the modifiers count, for shortcuts only Shift and Ctrl.
                app.typing_with = [mods_depressed, mods_latched, mods_locked, group];
                app.mods = Mods {
                    shift: mods_depressed & SHIFT != 0,
                    ctrl: mods_depressed & CONTROL != 0,
                };
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                app.repeat_rate = rate;
                app.repeat_delay = delay;
                if rate <= 0 {
                    app.repeat = None;
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(state),
                ..
            } => match state {
                wl_keyboard::KeyState::Pressed => {
                    // Every key goes to both: `Files` acts on shortcuts, and `type_key` on
                    // characters.
                    app.files.key(key, app.mods);
                    app.type_key(key);
                    // Only the keys that move in the list repeat.
                    let repeats = matches!(
                        key,
                        evdev::KEY_UP | evdev::KEY_DOWN | evdev::KEY_PAGEUP | evdev::KEY_PAGEDOWN
                    );
                    app.repeat = (repeats && app.repeat_rate > 0).then(|| {
                        let delay = Duration::from_millis(app.repeat_delay.max(0) as u64);
                        (key, Instant::now() + delay)
                    });
                }
                _ => {
                    if app.repeat.is_some_and(|(k, _)| k == key) {
                        app.repeat = None;
                    }
                }
            },
            wl_keyboard::Event::Leave { .. } => app.repeat = None,
            _ => {}
        }
    }
}

// The pointer: where it is, its buttons, and scrolling.
impl Dispatch<wl_pointer::WlPointer, ()> for Shell {
    fn event(
        app: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface_x,
                surface_y,
                ..
            }
            | wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => app.files.pointer_motion(surface_x as f32, surface_y as f32),
            wl_pointer::Event::Button {
                time,
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                let b = match button {
                    BTN_LEFT => Button::Left,
                    BTN_RIGHT => Button::Right,
                    BTN_MIDDLE => Button::Middle,
                    _ => return,
                };
                app.files.button(b, app.mods, time);
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                // Before version 5 a pointer sends no frame events, so its scrolling counts at
                // once.
                if pointer.version() >= 5 {
                    app.axis += value;
                } else {
                    app.files.scroll_by(value as f32);
                }
            }
            wl_pointer::Event::Frame => {
                // All that was scrolled in this frame counts as one movement.
                let dy = std::mem::take(&mut app.axis);
                if dy != 0.0 {
                    app.files.scroll_by(dy as f32);
                }
            }
            _ => {}
        }
    }
}

// The compositor no longer reads this buffer, so it can be painted again.
impl Dispatch<wl_buffer::WlBuffer, Arc<AtomicBool>> for Shell {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}

// These objects send nothing that Files needs.
delegate_noop!(Shell: ignore wl_compositor::WlCompositor);
delegate_noop!(Shell: ignore wl_shm::WlShm);
delegate_noop!(Shell: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Shell: ignore wl_surface::WlSurface);

/// Waits until the Wayland socket can be read or `timeout` has passed. Returns whether it can be
/// read.
fn wait(fd: std::os::fd::BorrowedFd, timeout: Duration) -> bool {
    let mut p = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    // SAFETY: one `pollfd`, as the count says.
    unsafe { libc::poll(&mut p, 1, ms) > 0 }
}

/// Runs Files: reads the command line, opens the window, and handles events until the window is
/// closed.
pub fn main() {
    let start = match parse_args(std::env::args_os().skip(1)) {
        Ok(mut s) => {
            s.at = s.at.map(in_home);
            s
        }
        Err(e) => {
            eprintln!("usage: sealedoff-guest-files [--at <folder>] [--select <name>]: {e}");
            std::process::exit(2);
        }
    };
    // What the window shows, before there is a window.
    let home = std::path::Path::new(HOME);
    ensure_home_folders(home);
    let language = Language::from_env();
    let title = words::title(&language.words);
    let fonts = Fonts::load(language.rtl(), language.han);
    if !fonts.available() {
        eprintln!("files: DejaVu Sans is missing: drawing without text");
    }
    let mut files = Files::new(home, &start, language, fonts, (1440.0, 900.0));
    files.utc_offset = utc_offset();

    // Connect, and learn what the compositor offers.
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("files: no Wayland display: {e}");
            std::process::exit(1);
        }
    };
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut shell = Shell {
        files,
        compositor: None,
        shm: None,
        wm: None,
        surface: None,
        buffers: Vec::new(),
        configured: false,
        size: (1440, 900),
        pending_size: None,
        scale: 1,
        owed: false,
        mods: Mods::default(),
        keymap: None,
        typing: None,
        typing_with: [0; 4],
        repeat: None,
        repeat_rate: 25,
        repeat_delay: 400,
        axis: 0.0,
        children: Vec::new(),
        quit: false,
    };
    // The first round trip announces the interfaces. In the second those tell about themselves,
    // such as the screen's scale.
    if queue.roundtrip(&mut shell).is_err() || queue.roundtrip(&mut shell).is_err() {
        eprintln!("files: the compositor went away");
        std::process::exit(1);
    }
    let (Some(compositor), Some(wm), Some(_)) = (&shell.compositor, &shell.wm, &shell.shm) else {
        eprintln!("files: the compositor lacks wl_compositor 3, xdg_wm_base or wl_shm");
        std::process::exit(1);
    };
    // Make the window. The first commit has nothing to show: it asks the compositor for a size.
    let surface = compositor.create_surface(&qh, ());
    let xs = wm.get_xdg_surface(&surface, &qh, ());
    let toplevel = xs.get_toplevel(&qh, ());
    toplevel.set_title(title);
    toplevel.set_app_id(APP_ID.into());
    toplevel.set_min_size(420, 280);
    surface.commit();
    shell.surface = Some(surface);

    let mut last_offset_check = Instant::now();
    loop {
        // 1. Handle the events that have come.
        if let Err(e) = queue.dispatch_pending(&mut shell) {
            eprintln!("files: {e}");
            break;
        }
        // 2. Do what they asked for, and what is due by now.
        let now = Instant::now();
        shell.run_effects();
        shell.reap();
        shell.repeat_due(now);
        shell.run_effects();
        shell.files.tick(now);
        // Local time can move against UTC while Files runs, for summer time.
        if now.duration_since(last_offset_check) >= Duration::from_secs(60) {
            last_offset_check = now;
            shell.files.utc_offset = utc_offset();
        }
        if shell.quit {
            break;
        }
        // 3. Paint, and send everything to the compositor.
        if shell.files.take_dirty() || shell.owed {
            shell.draw(&qh);
        }
        if let Err(e) = conn.flush() {
            if !matches!(&e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock) {
                eprintln!("files: {e}");
                break;
            }
        }
        // 4. Sleep until something happens. `None` means that events are waiting already.
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        if wait(guard.connection_fd(), shell.timeout(now)) {
            if let Err(e) = guard.read() {
                if !matches!(&e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
                {
                    eprintln!("files: {e}");
                    break;
                }
            }
        }
    }
}
