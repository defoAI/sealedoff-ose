// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs an app's window process: it shows the windows of one app of one Space, as an app of its own
//! on the Mac.
//!
//! This process decides nothing. It draws the frames that SealedOff names, from memory it can only
//! read, and reports the keys, clicks and closes it saw. SealedOff checks that a window belongs to
//! this process, and decides the rest: what a ⌘V may paste, where a key goes, when a Space ends.
//!
//! It draws what a Space sends, so it is locked in before it reads anything ([`profile`]). It has
//! no network and no pasteboard, and it can write nothing. Of the user's files it can read only
//! their keyboard layouts and input methods. The user's settings stay readable.
//!
//! How it works:
//! 1. [`main`] takes the private socket on descriptor 3 and enters the sandbox.
//! 2. It reads the first message ([`Hello`]) and the Space's display memory, and starts the window
//!    host.
//! 3. A thread reads one message after the other and carries it out ([`obey`]), while AppKit runs
//!    on the main thread.
//! 4. What the user does goes back over the socket ([`say`]). When SealedOff closes the socket, the
//!    process ends.
//!
//! Where it fits:
//! - `apps/process.rs` starts the process and is the other end of the socket. `wire.rs` defines the
//!   messages.
//! - `windowapp.m` is the Objective-C half: the sandbox, and the app's name, icon and menus. The
//!   windows are in `windowhost.rs`.

use crate::cstr::cstr;
use crate::windowhost::{self, Do, Focus};
#[cfg(feature = "self-test")]
use crate::wire::Simulated;
use crate::wire::{self, Down, Hello, Identity, Unsaid, Up};
use sealedoff_hypervisor::process::{recv_fd, CONTROL_FD};
use std::ffi::{c_char, CStr, CString};
use std::io::{BufReader, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

/// The socket to SealedOff, for writing.
static HOST: OnceLock<Mutex<UnixStream>> = OnceLock::new();

/// Sends a message to SealedOff. If SealedOff is gone, the process ends and its windows with it.
fn say(up: &Up) {
    if let Some(h) = HOST.get() {
        if h.lock().unwrap().write_all(&wire::line(up)).is_err() {
            std::process::exit(0);
        }
    }
}

/// What the process may still do once it is locked in, in the language of macOS's sandbox. A line
/// that begins with `;` is a comment in that language.
///
/// The pasteboard's service is not on the list: only SealedOff reads the pasteboard (PO-1).
/// `tests/apps.rs` runs real windows under this profile, and `tests/confined.rs` tests what it
/// refuses.
const PROFILE: &str = r#"(version 1)
(deny default)
; What Apple gives every confined program: the system's libraries, its log, its own checks.
(import "system.sb")
; AppKit's own files, and the fonts and keyboard layouts put on this Mac for everyone.
(allow file-read* (subpath "/System") (subpath "/usr/lib") (subpath "/usr/share") (subpath "/private/var/db/dyld") (subpath "/Library/Apple") (subpath "/Library/Fonts") (subpath "/Library/Keyboard Layouts"))
(allow mach-lookup
  ; Windows, their place on the screen, the Dock and what is drawn.
  (global-name "com.apple.windowserver.active")
  (global-name "com.apple.windowmanager.server")
  (global-name "com.apple.dock.server")
  (global-name "com.apple.CARenderServer")
  (global-name "com.apple.fonts")
  (global-name "com.apple.FontObjectsServer")
  ; To be an app of the Mac's: its name and icon, Hide and Quit from the Dock, the change between
  ; light and dark, who its user is.
  (global-name "com.apple.coreservices.launchservicesd")
  (global-name "com.apple.coreservices.appleevents")
  (global-name "com.apple.lsd.mapdb")
  (global-name "com.apple.distributed_notifications@Uv3")
  (global-name "com.apple.system.opendirectoryd.api")
  ; Whether a right was given to it is macOS's to say. It has none, and nothing here asks for one.
  (global-name "com.apple.tccd.system")
  ; The user's settings, by the rule at the end.
  (global-name "com.apple.cfprefsd.daemon")
  (global-name "com.apple.cfprefsd.agent")
  ; The Mac's input methods, as an app in Apple's own sandbox may ask them.
  (global-name "com.apple.tsm.uiserver")
  (global-name "com.apple.inputmethodkit.getxpcendpoint")
  (global-name "com.apple.inputmethodkit.setxpcendpoint")
  (global-name "com.apple.inputmethodkit.launchagent")
  (global-name "com.apple.inputmethodkit.launcher")
  (global-name "com.apple.InputMethodKit.TextReplacementService"))
; The graphics driver, and the pointer's settings. Every driver may be opened: which ones Metal
; needs is Apple's to change, and without one it needs the process ends at its first frame.
(allow iokit-open)
; The keyboard layout, languages, region and appearance. Every setting of the user's may be read:
; AppKit asks for more than it lists, and one it can't read only shows as a wrong default.
(allow user-preference-read)
"#;

/// Returns a path in quotes, as a profile writes it, or `None` when it is not UTF-8.
fn quoted(path: &Path) -> Option<String> {
    let p = path.to_str()?.replace('\\', "\\\\").replace('"', "\\\"");
    Some(format!("\"{p}\""))
}

/// Returns the whole profile: [`PROFILE`], and permission to read two more places.
///
/// These are the keyboard layouts and input methods in the user's folder `home`, and `own`, the
/// process's signed bundle, which AppKit shows to the Dock and the window server.
pub fn profile(home: Option<&Path>, own: Option<&Path>) -> String {
    let mut all = PROFILE.to_string();
    let theirs = ["Library/Keyboard Layouts", "Library/Input Methods"];
    for p in home.iter().flat_map(|h| theirs.map(|t| h.join(t))) {
        if let Some(p) = quoted(&p) {
            all += &format!("(allow file-read* (subpath {p}))\n");
        }
    }
    if let Some(p) = own.and_then(quoted) {
        all += &format!("(allow file-read* file-issue-extension (subpath {p}))\n");
    }
    all
}

/// Returns the [`profile`] for this program and the user who runs it.
fn own_profile() -> String {
    let home = std::env::home_dir().and_then(|h| h.canonicalize().ok());
    let exe = std::env::current_exe().and_then(std::fs::canonicalize).ok();
    // The program is at `<bundle>.app/Contents/MacOS/<program>`. A development build may have no
    // bundle; then the program alone is allowed.
    let own = exe.as_deref().map(|exe| {
        let bundle = exe.ancestors().nth(3);
        bundle
            .filter(|b| b.extension().is_some_and(|x| x == "app"))
            .unwrap_or(exe)
    });
    profile(home.as_deref(), own)
}

// SAFETY: these are `windowapp.m`'s, with its types. A `safe` one takes no pointer it could use
// wrongly, and goes to the main thread itself when it needs it.
unsafe extern "C" {
    fn so_wa_confine(profile: *const c_char) -> *const c_char;
    fn so_wa_identity(
        name: *const c_char,
        rgba: *const u8,
        side: i32,
        glyph: *const c_char,
        color: *const f64,
        mark: *const c_char,
        words: *const *const c_char,
    );
    safe fn so_wa_in_dock(on: i32);
    fn so_wa_run(ready: extern "C" fn());
}

/// Gives this process its name, its icon and its menus. An icon of the wrong size is left out.
fn identify(i: &Identity) {
    const SIDE: usize = 64;
    let pixels = i
        .rgba
        .as_deref()
        .and_then(wire::unhex)
        .filter(|p| p.len() == SIDE * SIDE * 4);
    let words: Vec<CString> = i.menu.iter().map(|w| cstr(w)).collect();
    let words: Vec<*const c_char> = words.iter().map(|w| w.as_ptr()).collect();
    let color = i.look.light.map(|v| v as f64 / 255.0);
    let (name, glyph, mark) = (cstr(&i.name), cstr(&i.glyph), cstr(&i.look.symbol));
    // SAFETY: C strings, 64×64×4 pixels or null, three numbers and eight words, as it is told: all
    // outlive the call, which copies them.
    unsafe {
        so_wa_identity(
            name.as_ptr(),
            pixels.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            SIDE as i32,
            glyph.as_ptr(),
            color.as_ptr(),
            mark.as_ptr(),
            words.as_ptr(),
        )
    }
}

/// Reports a key. It returns 0, "the Mac has nothing to do": SealedOff knows which shortcut hides
/// or minimizes, and sends that back as a message.
extern "C" fn on_key(window: u32, kind: i32, code: u16) -> i32 {
    say(&Up::Key { window, kind, code });
    0
}
/// Reports the pointer.
extern "C" fn on_pointer(window: u32, kind: i32, x: i32, y: i32, buttons: u32) {
    say(&Up::Pointer {
        window,
        kind,
        x,
        y,
        buttons,
    });
}
/// Reports the new size of a window's picture.
extern "C" fn on_resize(window: u32, width: u32, height: u32) {
    say(&Up::Resized {
        window,
        width,
        height,
    });
}
/// Reports that the user closed a window.
extern "C" fn on_closed(window: u32) {
    say(&Up::Closed { window });
}
/// Reports text from an input method.
fn on_text(window: u32, what: Do) {
    match what {
        Do::Preedit { text, from, to } => say(&Up::Preedit {
            window,
            text: Unsaid(text),
            from,
            to,
        }),
        Do::Commit { text, replace } => say(&Up::Commit {
            window,
            text: Unsaid(text),
            replace,
        }),
        _ => {}
    }
}
/// Reports that a window took or lost the keyboard. The layout goes first: macOS may have another
/// one for this app than for the last.
extern "C" fn on_key_moved(window: u32, has: i32) {
    if has != 0 {
        on_layout();
    }
    say(&Up::KeyWindow {
        window,
        has: has != 0,
    });
}
/// Reports the Mac's keyboard layout.
extern "C" fn on_layout() {
    crate::typing::source_changed();
    let (id, iso) = windowhost::layout_id();
    say(&Up::Layout { id, iso });
}
/// Whether the process has finished launching, and the signal that it has.
static LAUNCHED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Lets the reading thread begin, and tells SealedOff that the process runs.
extern "C" fn on_ready() {
    *LAUNCHED.0.lock().unwrap() = true;
    LAUNCHED.1.notify_all();
    say(&Up::Ready);
}

/// Waits until the process has finished launching. No message is carried out before.
///
/// macOS brings an app to the front that enters the Dock while it launches, at once or the next
/// time SealedOff has the front. A window that a Space opened by itself would then take the
/// keyboard.
fn wait_until_launched() {
    let mut done = LAUNCHED.0.lock().unwrap();
    while !*done {
        done = LAUNCHED.1.wait(done).unwrap();
    }
}

/// Prints what went wrong and ends the process.
fn fail(what: &str) -> ! {
    eprintln!("sealedoff-window: {what}");
    std::process::exit(1)
}

/// Runs the process from start to end. Main thread.
pub fn main() -> ! {
    #[cfg(feature = "self-test")]
    {
        crate::say_self_test();
        if std::env::args().any(|a| a == crate::quiet::ARGUMENT) {
            crate::quiet::start();
        }
    }
    // Find the socket. If something else than SealedOff started this program, such as a double
    // click, there is no socket and nothing to do.
    // SAFETY: a `stat` is numbers alone, and all zeroes is one.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: a number that may name no descriptor, which is what is asked, and a `stat` to write.
    if unsafe { libc::fstat(CONTROL_FD, &mut st) } != 0
        || st.st_mode & libc::S_IFMT != libc::S_IFSOCK
    {
        fail("SealedOff starts this by itself");
    }
    // SAFETY: a socket, by the check above, and this program's alone: the host made it for this.
    let mut sock = unsafe { UnixStream::from_raw_fd(CONTROL_FD) };
    // Enter the sandbox, before anything is read.
    let profile = cstr(&own_profile());
    // SAFETY: a C string that outlives the call; main thread, as this function asks of its caller.
    let err = unsafe { so_wa_confine(profile.as_ptr()) };
    if !err.is_null() {
        // The process never runs outside its sandbox. SealedOff draws the windows itself instead.
        // SAFETY: not null, and a C string that is never freed (`windowapp.m`).
        fail(&unsafe { CStr::from_ptr(err) }.to_string_lossy());
    }
    // Read who this process is, and which memory it draws from.
    let hello: Hello = match wire::read_line(&mut sock, wire::MAX_DOWN) {
        Ok(Some(l)) => serde_json::from_slice(&l).unwrap_or_else(|e| fail(&e.to_string())),
        _ => fail("no hello"),
    };
    let fd = recv_fd(&sock).unwrap_or_else(|e| fail(&e.to_string()));
    let reader = sock.try_clone().unwrap_or_else(|e| fail(&e.to_string()));
    let _ = HOST.set(Mutex::new(sock));
    // Start the window host. Every event it reports goes to SealedOff.
    windowhost::init_raw(
        on_key,
        on_pointer,
        on_resize,
        on_layout,
        on_closed,
        on_key_moved,
        on_text,
    );
    windowhost::on_chip(|window, key| {
        say(&Up::Chip {
            window,
            key: key.into(),
        })
    });
    windowhost::add_memory(hello.slot, &fd, hello.memory)
        .unwrap_or_else(|e| fail(&format!("the display memory: {e}")));
    drop(fd);
    identify(&hello.identity);
    // Carry out SealedOff's messages, on a thread of their own, until the socket closes.
    std::thread::spawn(move || {
        wait_until_launched();
        let mut reader = BufReader::new(reader);
        while let Ok(Some(l)) = wire::read_line(&mut reader, wire::MAX_DOWN) {
            match serde_json::from_slice::<Down>(&l) {
                Ok(d) => obey(hello.slot, d),
                Err(e) => eprintln!("sealedoff-window: {e}"),
            }
        }
        std::process::exit(0);
    });
    // SAFETY: main thread, as this function asks of its caller. It does not return while the app
    // runs.
    unsafe { so_wa_run(on_ready) };
    std::process::exit(0)
}

/// Whether the Space is paused behind a lock. Its windows are made and kept meanwhile, and shown
/// when the Space opens again.
static HIDDEN: AtomicBool = AtomicBool::new(false);

/// Carries out one message from SealedOff. `slot` is the display slot of this process's Space.
fn obey(slot: u8, d: Down) {
    match d {
        Down::Identity { identity } => identify(&identity),
        Down::Open {
            window,
            width,
            height,
            look: l,
            tag,
            title,
            focus,
        } => {
            if !HIDDEN.load(Ordering::SeqCst) {
                so_wa_in_dock(1);
            }
            let focus = match focus {
                2 => Focus::UserOpened,
                1 => Focus::SameSpace,
                _ => Focus::Behind,
            };
            windowhost::open(
                window,
                width,
                height,
                windowhost::Look::from(&l),
                &tag,
                &title,
                focus,
            );
        }
        Down::Present {
            window,
            offset,
            width,
            height,
            stride,
        } => windowhost::present(window, offset, width, height, stride),
        Down::Resize {
            window,
            width,
            height,
        } => windowhost::resize(window, width, height),
        Down::Close { window } => windowhost::close(window),
        Down::Restyle { look: l, tag } => {
            windowhost::restyle(slot, windowhost::Look::from(&l), &tag)
        }
        Down::Hidden { hidden } => {
            HIDDEN.store(hidden, Ordering::SeqCst);
            if !hidden {
                so_wa_in_dock(1);
            }
            windowhost::set_hidden(slot, hidden);
            if hidden {
                so_wa_in_dock(0);
            }
        }
        Down::Chips { chips } => windowhost::chips(slot, &chips),
        Down::Focus { window } => windowhost::focus(window),
        Down::Field { window, field } => windowhost::field(window, field),
        Down::Activate => windowhost::activate(),
        Down::Yield { pid } => {
            windowhost::yield_to(pid);
            say(&Up::Yielded);
        }
        Down::Hide => windowhost::hide_app(),
        Down::Minimize { window } => windowhost::minimize(window),
        #[cfg(feature = "self-test")]
        Down::Simulate { what, window } => match what {
            Simulated::Key(k) => windowhost::simulate_key(window, k),
            Simulated::Shortcut(k) => windowhost::simulate_shortcut(window, k),
            Simulated::ShiftShortcut(k) => windowhost::simulate_shift_shortcut(window, k),
            Simulated::Click { x, y, right } => windowhost::simulate_click(window, x, y, right),
            Simulated::Close => windowhost::simulate_close(window),
            Simulated::Chip => windowhost::simulate_chip(window),
        },
    }
}
