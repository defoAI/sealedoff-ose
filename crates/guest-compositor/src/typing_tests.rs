// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the whole compositor, with a host on one side and an app on the other.
//!
//! The compositor runs as it does in a Space, on ordinary memory in place of the display. The app
//! is a real Wayland client. It reads keys as toolkits do, with xkbcommon and its table of accents,
//! and takes composed text through the text-input protocol, or does without it.
//!
//! How it works:
//! - [`Space`] starts the compositor on a thread and plays the host.
//! - [`Window`] is an app with one window, and [`App`] notes what reaches it as one line of text.
//! - A test tells the space what the user does, and compares the line with what should have come.
//!
//! Where it fits:
//! - `scripts/guest-tests.sh` runs the tests in a VM, on the kernel that Spaces have.

use crate::compositor::run;
use crate::memory::Region;
use sealedoff_protocol::keymap::{KeyChars, Typed, LEVELS};
use sealedoff_protocol::{
    encode, Decoder, FieldKind, GuestMsg, HostMsg, KeyState, Rect, TextField,
};
use smithay::input::keyboard::xkb;
use smithay::reexports::wayland_server::ListeningSocket;
use std::io::{Read, Write};
use std::os::fd::{AsFd, IntoRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3, zwp_text_input_v3,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// An app's text-input object.
type Input = zwp_text_input_v3::ZwpTextInputV3;

/// The lines of X11's table for `en_US.UTF-8` that these tests need. In a Space, the table comes
/// with the apps.
const COMPOSE: &str = r#"
<dead_acute> <a> : "á" aacute
<dead_grave> <a> : "à" agrave
<dead_acute> <Greek_epsilon> : "έ" Greek_epsilonaccent
"#;

/// What an app has seen, in order.
///
/// In `seen`, a key is the text it types, or its name as in `<Return>`. An answer of the text-input
/// protocol is written as `[text|from-to]` for text being composed, `[+text]` for finished text and
/// `[-n]` for `n` bytes to delete, and ends with a full stop, the number of the commit it names,
/// and a space.
struct App {
    /// What the compositor offers: number, name and version.
    globals: Vec<(u32, String, u32)>,
    seen: String,
    /// Whether the text-input object has the keyboard.
    entered: bool,
    keymap: Option<xkb::Keymap>,
    state: Option<xkb::State>,
    compose: xkb::compose::State,
    /// The parts of an answer whose end has not come yet.
    pending: String,
    /// The surface the pointer is in, and its place there.
    pointer: Option<(wl_surface::WlSurface, f64, f64)>,
}

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => app.pointer = Some((surface, surface_x, surface_y)),
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(at) = &mut app.pointer {
                    (at.1, at.2) = (surface_x, surface_y);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            app.globals.push((name, interface, version));
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
                // SAFETY: the file is the compositor's own and sealed, and it is mapped only for
                // reading.
                let keymap = unsafe {
                    xkb::Keymap::new_from_fd(
                        &context,
                        fd,
                        size as usize,
                        xkb::KEYMAP_FORMAT_TEXT_V1,
                        xkb::COMPILE_NO_FLAGS,
                    )
                };
                app.keymap = keymap.expect("a keymap file");
                app.state = Some(xkb::State::new(app.keymap.as_ref().expect("a keymap")));
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                app.state.as_mut().unwrap().update_mask(
                    mods_depressed,
                    mods_latched,
                    mods_locked,
                    0,
                    0,
                    group,
                );
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => app.press(key),
            _ => {}
        }
    }
}

impl App {
    /// Notes a key press as a toolkit would read it: a shortcut, an accent that waits, a letter
    /// with its accent, a text, or a key by its name.
    fn press(&mut self, key: u32) {
        let state = self.state.as_ref().unwrap();
        let sym = state.key_get_one_sym((key + 8).into());
        let ctrl = state.mod_name_is_active(xkb::MOD_NAME_CTRL, xkb::STATE_MODS_EFFECTIVE);
        if ctrl && !sym.is_modifier_key() {
            self.seen += &format!("<C-{}>", xkb::keysym_get_name(sym));
            return;
        }
        self.compose.feed(sym);
        match self.compose.status() {
            xkb::compose::Status::Composing => {}
            xkb::compose::Status::Composed => {
                self.seen += &self.compose.utf8().unwrap();
                self.compose.reset();
            }
            _ => {
                let text = state.key_get_utf8((key + 8).into());
                match text.chars().next() {
                    Some(c) if !c.is_control() => self.seen += &text,
                    _ if sym.is_modifier_key() => {}
                    _ => self.seen += &format!("<{}>", xkb::keysym_get_name(sym)),
                }
            }
        }
    }
}

impl Dispatch<Input, ()> for App {
    fn event(
        app: &mut Self,
        _: &Input,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_text_input_v3::Event;
        match event {
            Event::Enter { .. } => app.entered = true,
            Event::Leave { .. } => app.entered = false,
            Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                app.pending +=
                    &format!("[{}|{cursor_begin}-{cursor_end}]", text.unwrap_or_default())
            }
            Event::DeleteSurroundingText { before_length, .. } => {
                app.pending += &format!("[-{before_length}]")
            }
            Event::CommitString { text } => {
                app.pending += &format!("[+{}]", text.unwrap_or_default())
            }
            Event::Done { serial } => {
                let said = std::mem::take(&mut app.pending);
                app.seen += &format!("{said}.{serial} ");
            }
            _ => {}
        }
    }
}

delegate_noop!(App: ignore wl_compositor::WlCompositor);
delegate_noop!(App: ignore wl_surface::WlSurface);
delegate_noop!(App: ignore wl_shm::WlShm);
delegate_noop!(App: ignore wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_buffer::WlBuffer);
delegate_noop!(App: ignore wl_seat::WlSeat);
delegate_noop!(App: ignore wl_region::WlRegion);
delegate_noop!(App: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(App: ignore wl_subsurface::WlSubsurface);
delegate_noop!(App: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(App: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(App: ignore zwp_text_input_manager_v3::ZwpTextInputManagerV3);

/// An app with one window of 200 by 100 pixels.
struct Window {
    queue: EventQueue<App>,
    app: App,
    /// Its text-input object, if it uses that protocol.
    input: Option<Input>,
    /// The window's surface. It is kept because the window closes when it is dropped.
    surface: wl_surface::WlSurface,
    compositor: wl_compositor::WlCompositor,
    /// Makes subsurfaces, which are called layers here.
    layers: wl_subcompositor::WlSubcompositor,
    /// The memory for its pictures: first a black one, then a white one of the same size.
    pool: wl_shm_pool::WlShmPool,
}

impl Window {
    /// Connects an app to the compositor, and opens a black window. `text_input` says whether the
    /// app uses the text-input protocol.
    fn open(space: &Space, text_input: bool) -> Self {
        let socket = UnixStream::connect(space.dir.join("wayland")).unwrap();
        let connection = Connection::from_socket(socket).unwrap();
        let mut queue = connection.new_event_queue();
        let q = queue.handle();
        let registry = connection.display().get_registry(&q, ());
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let table = xkb::compose::Table::new_from_buffer(
            &context,
            COMPOSE,
            "en_US.UTF-8",
            xkb::compose::FORMAT_TEXT_V1,
            xkb::compose::COMPILE_NO_FLAGS,
        )
        .expect("a compose table");
        let mut app = App {
            globals: Vec::new(),
            seen: String::new(),
            entered: false,
            keymap: None,
            state: None,
            compose: xkb::compose::State::new(&table, xkb::compose::STATE_NO_FLAGS),
            pending: String::new(),
            pointer: None,
        };
        queue.roundtrip(&mut app).unwrap();
        /// Takes one of the interfaces that the compositor offers.
        fn bind<T: Proxy + 'static>(
            app: &App,
            registry: &wl_registry::WlRegistry,
            q: &QueueHandle<App>,
        ) -> T
        where
            App: Dispatch<T, ()>,
        {
            let (name, _, version) = app
                .globals
                .iter()
                .find(|g| g.1 == T::interface().name)
                .unwrap_or_else(|| panic!("no {}", T::interface().name));
            registry.bind(*name, (*version).min(T::interface().version), q, ())
        }
        // Binds what an app needs, and asks for a keyboard and a pointer.
        let compositor: wl_compositor::WlCompositor = bind(&app, &registry, &q);
        let shm: wl_shm::WlShm = bind(&app, &registry, &q);
        let seat: wl_seat::WlSeat = bind(&app, &registry, &q);
        let base: xdg_wm_base::XdgWmBase = bind(&app, &registry, &q);
        let layers: wl_subcompositor::WlSubcompositor = bind(&app, &registry, &q);
        seat.get_keyboard(&q, ());
        seat.get_pointer(&q, ());
        let input = text_input.then(|| {
            let manager: zwp_text_input_manager_v3::ZwpTextInputManagerV3 =
                bind(&app, &registry, &q);
            manager.get_text_input(&seat, &q, ())
        });
        // Opens the window, and waits until it is told its size.
        let surface = compositor.create_surface(&q, ());
        let xdg = base.get_xdg_surface(&surface, &q, ());
        xdg.get_toplevel(&q, ());
        surface.commit();
        queue.roundtrip(&mut app).unwrap();
        let (w, h) = (200, 100);
        let path = space.dir.join("pixels");
        // The memory holds the window's black picture, and then the white one for layers.
        let mut pixels = vec![0u8; w * h * 4];
        pixels.resize(2 * w * h * 4, 0xff);
        std::fs::write(&path, pixels).unwrap();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let pool = shm.create_pool(file.as_fd(), (2 * w * h * 4) as i32, &q, ());
        let buffer = pool.create_buffer(
            0,
            w as i32,
            h as i32,
            (w * 4) as i32,
            wl_shm::Format::Xrgb8888,
            &q,
            (),
        );
        // Draws the window for the first time.
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        queue.roundtrip(&mut app).unwrap();
        Self {
            queue,
            app,
            input,
            surface,
            compositor,
            layers,
            pool,
        }
    }

    /// Puts a white layer over the window, as Chromium does for a bubble. The layer is given as x,
    /// y, width and height.
    fn layer(
        &mut self,
        (x, y, w, h): (i32, i32, i32, i32),
    ) -> (wl_surface::WlSurface, wl_subsurface::WlSubsurface) {
        let q = self.queue.handle();
        let surface = self.compositor.create_surface(&q, ());
        let layer = self.layers.get_subsurface(&surface, &self.surface, &q, ());
        layer.set_position(x, y);
        layer.set_desync();
        self.surface.commit();
        let white = 200 * 100 * 4;
        let format = wl_shm::Format::Xrgb8888;
        let buffer = self.pool.create_buffer(white, w, h, w * 4, format, &q, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.queue.roundtrip(&mut self.app).unwrap();
        (surface, layer)
    }

    /// Moves the pointer as the host does, and returns the surface it is in and its place there.
    fn pointed(&mut self, space: &mut Space, x: u32, y: u32) -> (wl_surface::WlSurface, f64, f64) {
        // Whatever the app has asked for before must be in force first.
        self.queue.roundtrip(&mut self.app).unwrap();
        space.tell(HostMsg::Pointer {
            window: 1,
            x,
            y,
            buttons: 0,
        });
        self.seen(space);
        self.app
            .pointer
            .clone()
            .expect("the pointer is in no surface")
    }

    /// Returns what the app has seen since the last call, once all that the host sent before has
    /// reached it.
    fn seen(&mut self, space: &mut Space) -> String {
        space.settle();
        self.queue.roundtrip(&mut self.app).unwrap();
        std::mem::take(&mut self.app.seen)
    }

    /// Puts the cursor in a field for `purpose`. `before` is the text before the cursor, if the app
    /// tells it.
    fn enter_field(&mut self, purpose: zwp_text_input_v3::ContentPurpose, before: Option<&str>) {
        self.queue.roundtrip(&mut self.app).unwrap();
        assert!(self.app.entered);
        let input = self.input.as_ref().unwrap();
        input.enable();
        input.set_content_type(zwp_text_input_v3::ContentHint::None, purpose);
        input.set_cursor_rectangle(10, 20, 1, 16);
        if let Some(text) = before {
            let end = text.len() as i32;
            input.set_surrounding_text(text.into(), end, end);
        }
        input.commit();
        self.queue.roundtrip(&mut self.app).unwrap();
    }
}

/// The compositor on a thread of its own, and the host's end of the connection to it.
struct Space {
    /// The folder with its sockets and the app's pictures.
    dir: std::path::PathBuf,
    host: UnixStream,
    decoder: Decoder<GuestMsg>,
    /// The text field of each window, as the host was last told.
    fields: Vec<(u32, TextField)>,
    /// The windows that were announced, in order.
    windows: Vec<u32>,
    /// The first message on the connection.
    first: Option<GuestMsg>,
    /// How many times [`Self::settle`] has asked.
    pings: u32,
    /// The address of the display memory. The first window's two slots are at its start.
    memory: usize,
    /// The slot that was drawn last.
    slot: u8,
}

impl Space {
    /// Starts a compositor and connects to it as the host. `name` keeps the folders of the tests
    /// apart.
    fn start(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("sealedoff-typing-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let apps = ListeningSocket::bind_absolute(dir.join("wayland")).unwrap();
        let hosts = UnixListener::bind(dir.join("host")).unwrap().into_raw_fd();
        // The thread runs until the test program ends, as the compositor runs until its Space ends.
        let (send, memory) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let region = Region::anonymous(64 << 20);
            send.send(region.ptr as usize).unwrap();
            run(region, hosts, apps)
        });
        let host = UnixStream::connect(dir.join("host")).unwrap();
        host.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        Self {
            dir,
            host,
            decoder: Decoder::new(),
            fields: Vec::new(),
            windows: Vec::new(),
            first: None,
            pings: 0,
            memory: memory.recv().unwrap(),
            slot: 0,
        }
    }

    /// Sends a message to the compositor.
    fn tell(&mut self, msg: HostMsg) {
        self.host.write_all(&encode(&msg).unwrap()).unwrap();
    }

    /// Reads the messages that have come, notes what the tests ask about, and returns them.
    fn read(&mut self) -> Vec<GuestMsg> {
        let mut buf = [0; 4096];
        if let Ok(n) = self.host.read(&mut buf) {
            assert!(n > 0, "the compositor hung up");
            self.decoder.push(&buf[..n]);
        }
        let mut all = Vec::new();
        while let Some(m) = self.decoder.next_msg().unwrap() {
            self.first.get_or_insert_with(|| m.clone());
            match &m {
                GuestMsg::TextField { window, field } => {
                    self.fields.retain(|(w, _)| w != window);
                    self.fields.push((*window, *field));
                }
                GuestMsg::WindowCreated { window, .. } => self.windows.push(*window),
                GuestMsg::WindowDamage { slot, .. } => self.slot = *slot as u8,
                _ => {}
            }
            all.push(m);
        }
        all
    }

    /// Reads until `done` holds. Fails after 10 seconds, with `what` it waited for.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
            self.read();
        }
    }

    /// Waits until the compositor has carried out all it was told so far. It asks for the clipboard
    /// last, and the answer shows that everything before it is done.
    fn settle(&mut self) {
        self.pings += 1;
        let request = self.pings;
        self.tell(HostMsg::ClipboardRequest {
            request,
            mime: "text/plain".into(),
        });
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(10), "no answer");
            let answered = self
                .read()
                .iter()
                .any(|m| matches!(m, GuestMsg::ClipboardData { request: r, .. } if *r == request));
            if answered {
                return;
            }
        }
    }

    /// Presses or releases a key.
    fn key(&mut self, window: u32, code: u32, state: KeyState) {
        self.tell(HostMsg::Key {
            window,
            code,
            state,
        });
    }

    /// Presses keys in their order and releases them in the reverse order, as for a shortcut.
    fn chord(&mut self, window: u32, codes: &[u32]) {
        for c in codes {
            self.key(window, *c, KeyState::Pressed);
        }
        for c in codes.iter().rev() {
            self.key(window, *c, KeyState::Released);
        }
    }

    /// Sends finished text, which replaces `replace` characters before the cursor.
    fn commit(&mut self, window: u32, text: &str, replace: u32) {
        self.tell(HostMsg::Commit {
            window,
            text: text.into(),
            replace,
        });
    }

    /// Returns whether a pixel of the only window is white. The window is 200 by 100 pixels, and
    /// its slots start at the start of the memory.
    fn white(&mut self, x: usize, y: usize) -> bool {
        self.settle();
        let at = (self.slot as usize * 200 * 100 + y * 200 + x) * 4;
        // SAFETY: the address is inside the memory, which is never freed, and the compositor has
        // nothing left to do.
        unsafe { ((self.memory + at) as *const u8).read_volatile() == 0xff }
    }

    /// Returns the text field of a window, as the host knows it.
    fn field(&self, window: u32) -> TextField {
        self.fields
            .iter()
            .find(|f| f.0 == window)
            .map(|f| f.1)
            .unwrap_or_default()
    }
}

impl Drop for Space {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The purpose of an ordinary text field.
const NORMAL: zwp_text_input_v3::ContentPurpose = zwp_text_input_v3::ContentPurpose::Normal;
/// Linux's numbers for the modifier keys. Option is the right Alt key.
const SHIFT: u32 = 42;
const CTRL: u32 = 29;
const OPTION: u32 = 100;
const CAPS: u32 = 58;

/// A layer is drawn over its window and takes the pointer, until it is destroyed.
#[test]
fn a_layer_is_over_its_window_until_it_goes() {
    let mut space = Space::start("layer");
    let mut app = Window::open(&space, false);
    space.until("a window", |s| s.windows == [1]);
    assert!(!space.white(60, 30));
    let window = app.surface.clone();

    let (bubble, layer) = app.layer((50, 20, 40, 30));
    assert!(space.white(60, 30), "the window is drawn over its layer");
    assert!(!space.white(49, 30) && !space.white(60, 50));
    // The pointer is in the layer where the layer is, and in the window beside it.
    assert_eq!(
        app.pointed(&mut space, 60, 30),
        (bubble.clone(), 10.0, 10.0)
    );
    assert_eq!(
        app.pointed(&mut space, 10, 30),
        (window.clone(), 10.0, 30.0)
    );

    // A layer that takes no input leaves the pointer to the window. Firefox shows its page in such
    // a layer.
    let nothing = app.compositor.create_region(&app.queue.handle(), ());
    bubble.set_input_region(Some(&nothing));
    bubble.commit();
    assert_eq!(
        app.pointed(&mut space, 60, 30),
        (window.clone(), 60.0, 30.0)
    );

    // The layer goes, and the window itself commits nothing.
    layer.destroy();
    bubble.destroy();
    app.queue.roundtrip(&mut app.app).unwrap();
    assert!(!space.white(60, 30), "a layer that went is still shown");
}

/// The host learns where the field is, and text that is composed, finished or given up reaches the
/// app.
#[test]
fn composed_text_reaches_the_field_with_the_cursor() {
    let mut space = Space::start("field");
    let mut app = Window::open(&space, true);
    space.until("a window", |s| s.windows == [1]);
    assert_eq!(space.first, Some(GuestMsg::TakesText));
    app.enter_field(NORMAL, None);
    let field = TextField::Text {
        kind: FieldKind::Plain,
        cursor: Some(Rect {
            x: 10,
            y: 20,
            w: 1,
            h: 16,
        }),
    };
    space.until("a field", |s| s.field(1) == field);
    space.tell(HostMsg::Preedit {
        window: 1,
        text: "かな".into(),
        from: 3,
        to: 6,
    });
    assert_eq!(app.seen(&mut space), "[かな|3-6].1 ");
    space.commit(1, "仮名", 0);
    assert_eq!(app.seen(&mut space), "[+仮名].1 ");
    // The user gives up: an empty text takes away what was shown.
    space.tell(HostMsg::Preedit {
        window: 1,
        text: String::new(),
        from: 0,
        to: 0,
    });
    assert_eq!(app.seen(&mut space), ".1 ");
    // A text for a window that does not have the keyboard is dropped.
    space.commit(2, "elsewhere", 0);
    assert_eq!(app.seen(&mut space), "");
    app.input.as_ref().unwrap().disable();
    app.input.as_ref().unwrap().commit();
    app.queue.roundtrip(&mut app.app).unwrap();
    space.until("no field", |s| s.field(1) == TextField::None);
}

/// A letter is replaced by the same letter with an accent, in the way the app can take.
#[test]
fn an_accent_takes_the_letter_s_place() {
    let mut space = Space::start("accent");
    let mut app = Window::open(&space, true);
    space.until("a window", |s| s.windows == [1]);
    // This app says what is before the cursor, so it is asked to delete the two bytes of é.
    app.enter_field(NORMAL, Some("caf\u{e9}"));
    space.commit(1, "è", 1);
    assert_eq!(app.seen(&mut space), "[-2][+è].1 ");
    // Now it does not say it, so Backspace deletes the letter.
    app.enter_field(NORMAL, None);
    space.commit(1, "è", 1);
    assert_eq!(app.seen(&mut space), "<BackSpace>.2 è");
}

/// The host is told the kind of field, by which the Mac lets its input method in.
#[test]
fn passwords_and_terminals_say_so() {
    use zwp_text_input_v3::ContentPurpose;
    let mut space = Space::start("purpose");
    let mut app = Window::open(&space, true);
    space.until("a window", |s| s.windows == [1]);
    for (purpose, want) in [
        (ContentPurpose::Password, FieldKind::Secret),
        (ContentPurpose::Terminal, FieldKind::Terminal),
        (ContentPurpose::Pin, FieldKind::Secret),
        (ContentPurpose::Email, FieldKind::Plain),
    ] {
        app.enter_field(purpose, None);
        space.until(
            "the kind",
            |s| matches!(s.field(1), TextField::Text { kind, .. } if kind == want),
        );
    }
}

/// GTK 4 would type the bare letter if the compositor did not do this.
#[test]
fn dead_keys_go_on_their_letters_in_a_field() {
    let mut space = Space::start("dead");
    let mut app = Window::open(&space, true);
    space.until("a window", |s| s.windows == [1]);
    app.enter_field(NORMAL, None);
    space.tell(HostMsg::Keymap {
        layout: "de".into(),
        variant: "mac".into(),
    });
    space.chord(1, &[13]);
    assert_eq!(app.seen(&mut space), "");
    space.chord(1, &[SHIFT, 18]);
    assert_eq!(app.seen(&mut space), "É");
    space.chord(1, &[13]);
    space.chord(1, &[28]);
    assert_eq!(app.seen(&mut space), "´<Return>");
    space.chord(1, &[18]);
    assert_eq!(app.seen(&mut space), "e", "and other keys stay keys");
}

/// foot ignores an answer that names an older commit than its last, so the composed text is
/// repeated after a commit, once.
#[test]
fn a_terminal_is_typed_to_and_shown_what_is_composed_twice() {
    let mut space = Space::start("terminal");
    let mut app = Window::open(&space, true);
    space.until("a window", |s| s.windows == [1]);
    app.enter_field(zwp_text_input_v3::ContentPurpose::Terminal, None);
    space.tell(HostMsg::Preedit {
        window: 1,
        text: "か".into(),
        from: 3,
        to: 3,
    });
    assert_eq!(app.seen(&mut space), "[か|3-3].1 ");
    app.input.as_ref().unwrap().commit();
    assert_eq!(app.seen(&mut space), "[か|3-3].2 ");
    app.input.as_ref().unwrap().commit();
    assert_eq!(app.seen(&mut space), "");
    space.commit(1, "蚊", 0);
    assert_eq!(app.seen(&mut space), ".3 蚊");
}

/// A field that shows only dots is secret, also when the app calls it an ordinary one.
#[test]
fn a_field_of_dots_is_a_password() {
    let mut space = Space::start("dots");
    let mut app = Window::open(&space, true);
    space.until("a window", |s| s.windows == [1]);
    app.enter_field(NORMAL, Some("●●"));
    space.until("a password", |s| {
        let field = s.field(1);
        matches!(field, TextField::Text { kind, .. } if kind == FieldKind::Secret)
    });
}

/// Text for an app without the protocol comes as key presses, whatever characters it has.
#[test]
fn an_app_without_text_input_is_typed_to() {
    let mut space = Space::start("keys");
    let mut app = Window::open(&space, false);
    space.until("its keys", |s| s.field(1) == TextField::Keys);
    space.commit(1, "漢字 and 👩‍🔬, é", 0);
    assert_eq!(app.seen(&mut space), "漢字 and 👩‍🔬, é");
    // This text has more different characters than a keymap has keys, and Caps Lock is on.
    space.chord(1, &[CAPS]);
    let many: String = ('ぁ'..='ん').chain('a'..='z').collect();
    space.commit(1, &many, 0);
    assert_eq!(app.seen(&mut space), many);
    // Afterwards the Mac's keymap is back, and Caps Lock is still on.
    space.chord(1, &[30]);
    space.commit(1, "ö", 1);
    assert_eq!(app.seen(&mut space), "A<BackSpace>ö");
}

/// When the keyboard moves to another window, the first has no field and gets no text, until the
/// keyboard is back.
#[test]
fn the_keyboard_s_window_is_the_only_one_with_a_field() {
    let mut space = Space::start("two");
    let mut one = Window::open(&space, true);
    space.until("a window", |s| s.windows == [1]);
    one.enter_field(NORMAL, None);
    space.until("a field", |s| s.field(1) != TextField::None);
    let mut two = Window::open(&space, true);
    space.until("another", |s| s.windows == [1, 2]);
    space.until("it moved", |s| s.field(1) == TextField::None);
    one.queue.roundtrip(&mut one.app).unwrap();
    assert!(!one.app.entered);
    space.commit(1, "late", 0);
    assert_eq!(one.seen(&mut space), "");
    assert_eq!(two.seen(&mut space), "", "never to another window");
    space.tell(HostMsg::Focus { window: 1 });
    space.settle();
    one.enter_field(NORMAL, None);
    space.until("back", |s| s.field(1) != TextField::None);
}

/// Makes a key of the Mac's layout from what it types in each state: plain, Shift, Option,
/// Shift-Option, Caps Lock, Shift with Caps Lock, Command, Shift-Command.
fn key(code: u8, levels: [Typed; LEVELS]) -> KeyChars {
    KeyChars { code, levels }
}

/// Returns the eight characters of `s` as what a key types in its eight states.
fn chars(s: &str) -> [Typed; LEVELS] {
    let mut all = s.chars().map(Typed::Char);
    std::array::from_fn(|_| all.next().unwrap())
}

/// A layout sent key by key types its letters, shortcuts, dead keys and texts of two characters.
#[test]
fn a_space_types_what_the_mac_s_own_layout_does() {
    use Typed::{Dead, Text};
    let mut space = Space::start("table");
    let mut app = Window::open(&space, false);
    space.until("its keys", |s| s.field(1) == TextField::Keys);
    // The table takes its keys from several layouts: Russian, German, Arabic and Greek.
    let mut accent = chars("´`„“´`´`");
    (accent[0], accent[1]) = (Dead('´'), Dead('`'));
    let mut lam_alef = chars("لا  لاвВ");
    lam_alef[0] = Text("لا".into());
    space.tell(HostMsg::KeyTable {
        keys: vec![
            key(46, chars("сСçÇСсcc")),
            key(30, chars("aAåÅAaaa")),
            key(13, accent),
            key(48, lam_alef),
            key(18, chars("εΕéÉΕεee")),
            key(38, chars("l£@ﬂLLll")),
            key(83, chars(",,,,,,,,")),
        ],
    });
    space.chord(1, &[46]);
    space.chord(1, &[SHIFT, 46]);
    space.chord(1, &[OPTION, 46]);
    space.chord(1, &[SHIFT, OPTION, 46]);
    assert_eq!(app.seen(&mut space), "сСçÇ");
    space.chord(1, &[CAPS]);
    space.chord(1, &[46]);
    space.chord(1, &[SHIFT, 46]);
    space.chord(1, &[OPTION, 46]);
    space.chord(1, &[CAPS]);
    assert_eq!(app.seen(&mut space), "Ссç");
    // A shortcut goes by the letter that Command gives, whatever the key types otherwise.
    space.chord(1, &[CTRL, 46]);
    space.chord(1, &[CTRL, SHIFT, 46]);
    space.chord(1, &[CTRL, 30]);
    assert_eq!(app.seen(&mut space), "<C-c><C-C><C-a>");
    // A dead key waits for its letter, and works on Greek letters too.
    space.chord(1, &[13]);
    space.chord(1, &[30]);
    space.chord(1, &[SHIFT, 13]);
    space.chord(1, &[30]);
    space.chord(1, &[13]);
    space.chord(1, &[18]);
    assert_eq!(app.seen(&mut space), "áàέ");
    // One key types two characters.
    space.chord(1, &[48]);
    space.chord(1, &[30]);
    assert_eq!(app.seen(&mut space), "لاa");
    // The keypad types digits, and the separator of the layout.
    space.chord(1, &[79]);
    space.chord(1, &[83]);
    space.chord(1, &[SHIFT, 80]);
    assert_eq!(app.seen(&mut space), "1,2");
    // A key that the table leaves out types what it did before.
    space.chord(1, &[28]);
    assert_eq!(app.seen(&mut space), "<Return>");
}

/// A layout that is sent only by its name is used too, and is back after text was typed.
#[test]
fn a_named_layout_still_works() {
    let mut space = Space::start("named");
    let mut app = Window::open(&space, false);
    space.until("its keys", |s| s.field(1) == TextField::Keys);
    space.tell(HostMsg::Keymap {
        layout: "de".into(),
        variant: "mac".into(),
    });
    space.chord(1, &[21]);
    space.chord(1, &[OPTION, 38]);
    space.chord(1, &[79]);
    assert_eq!(app.seen(&mut space), "z@1");
    space.commit(1, "漢", 0);
    space.chord(1, &[21]);
    assert_eq!(app.seen(&mut space), "漢z");
}
