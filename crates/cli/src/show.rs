// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows one Space's windows on the Mac, without the app around them: the command `show`.
//!
//! It connects the guest's compositor to the Mac's window host directly, which makes it the
//! smallest whole path from a guest's pixels to a window and from a key back to the guest.
//!
//! How it works:
//! 1. The Space starts, and this process connects to its agent and its compositor.
//! 2. Keys, clicks, sizes and the keyboard layout go from the window host to the compositor.
//! 3. The app starts, and a second thread follows the compositor's messages. It opens, draws,
//!    resizes and closes the windows, and does the self-test.
//! 4. When the time is over, that thread saves a picture if one was asked for, and ends the
//!    program.
//!
//! Where it fits:
//! - `main.rs` calls [`show`].
//! - `desktop.rs` shows several Spaces, with the app's own session between them.
//! - The window host is `crates/platform-macos/src/windowhost.rs`. The guest's messages are checked
//!   by `crates/window-core`.

use crate::guest::{session, WINDOWS_PORT};
use crate::{Args, Done};
use sealedoff_engine::SpaceManager;
use std::io::{Read, Write};

/// Returns the four bytes of the pixel at address `at` in the display memory that [`show`] maps.
fn pixel(at: usize) -> [u8; 4] {
    // SAFETY: the caller's address is inside the engine's mapping: window-core refuses a frame that
    // would reach past the length it was given, which is the mapping's. The mapping is there until
    // `show` returns, after the thread that reads here has ended the host. The guest writes to it
    // at any time, so it is read as volatile, and any four bytes are a pixel.
    unsafe { std::ptr::read_volatile(at as *const [u8; 4]) }
}

/// Opens a Space and shows its windows: `show <space> [seconds] [options]`.
///
/// - `--app <id>` is the app to start, the check app by default.
/// - `--resize 1600x1000` resizes the window after its 30th frame, as a user would.
/// - `--png <file>` saves what the window shows at the end.
/// - `--self-test` sends a key, a click and ⌘C through AppKit, and prints how long the check app
///   took to show each.
///
/// This runs AppKit's event loop, so it must be called on the main thread.
pub fn show(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_platform_macos::windowhost;
    use sealedoff_protocol::{encode, Decoder, GuestMsg, HostMsg, KeyState};
    use sealedoff_window_core::{Change, Windows};
    use std::sync::{Arc, Mutex};
    let id = args.space()?.to_string();
    let seconds: u64 = args.word(2).and_then(|v| v.parse().ok()).unwrap_or(30);
    let self_test = args.rest(1).iter().any(|a| a == "--self-test");
    // Returns the value that follows an option.
    let flag = |name: &str| {
        args.rest(1)
            .windows(2)
            .find(|w| w[0] == name)
            .map(|w| w[1].clone())
    };
    let app = flag("--app").unwrap_or_else(|| "dev.sealedoff.probe-client".into());
    let png = flag("--png");
    // The size to give the window, if one was asked for.
    let resize_to = flag("--resize").and_then(|v| {
        let (w, h) = v.split_once('x')?;
        Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))
    });
    let mut resize_sent: Option<std::time::Instant> = None;
    // The Space starts, and its agent is told the language of its apps.
    m.start(&id)?;
    let record = m.space(&id).cloned().ok_or("no such Space")?;
    // The frame has the Space's symbol and both shades of its colour, and follows the Mac's light
    // or dark mode.
    let frame = sealedoff_desktop_macos::Frame::of(&record).with_net(&m.network_status(&id));
    let mut session = session(m, &id)?;
    if let Some(language) = m.language_message(&id) {
        session.send(&language)?;
    }
    if session.can(sealedoff_protocol::ABILITY_SERVICES)? {
        session.send(&m.services_message(&id))?;
    }
    // A Space with a start-up script is set up before its app opens, as it will be in use.
    let printed = |bytes: &[u8]| eprint!("{}", String::from_utf8_lossy(bytes));
    if let Some(ran) = crate::startup::run_in(m, &mut session, &id, 180, printed)? {
        println!("start-up script: {} after {} s", ran.state, ran.seconds);
    }
    // The compositor serves one host, so there is one connection. This side splits it into a reader
    // and a writer.
    let events = std::os::unix::net::UnixStream::from(m.connect_fd(&id, WINDOWS_PORT)?);
    // An app that does nothing sends nothing. Reading stops waiting after a second, so that the end
    // of the time is noticed.
    events.set_read_timeout(Some(std::time::Duration::from_secs(1)))?;
    let writer = Arc::new(Mutex::new(events.try_clone()?));
    let display = m.display(&id).ok_or("no display memory")?;
    let (memory, len) = (display.read_only()?, display.len());
    // What the user does in a window goes to the compositor as messages. The window host calls
    // these four closures.
    let keys = {
        let w = writer.clone();
        move |window: u32, code: u32, pressed: bool| {
            let state = if pressed {
                KeyState::Pressed
            } else {
                KeyState::Released
            };
            if let Ok(frame) = encode(&HostMsg::Key {
                window,
                code,
                state,
            }) {
                let _ = w.lock().unwrap().write_all(&frame);
            }
        }
    };
    let pointer = {
        let w = writer.clone();
        move |window: u32, ev: windowhost::PointerEvent| {
            let msg = match ev {
                windowhost::PointerEvent::Move { x, y, buttons } => HostMsg::Pointer {
                    window,
                    x,
                    y,
                    buttons,
                },
                windowhost::PointerEvent::Scroll { dx, dy } => HostMsg::Scroll { window, dx, dy },
                windowhost::PointerEvent::Pinch { phase, scale } => HostMsg::Pinch {
                    window,
                    phase: match phase {
                        0 => sealedoff_protocol::PinchPhase::Begin,
                        1 => sealedoff_protocol::PinchPhase::Update,
                        2 => sealedoff_protocol::PinchPhase::End,
                        _ => sealedoff_protocol::PinchPhase::Cancel,
                    },
                    scale,
                },
            };
            if let Ok(frame) = encode(&msg) {
                let _ = w.lock().unwrap().write_all(&frame);
            }
        }
    };
    let resized = {
        let w = writer.clone();
        move |window: u32, width: u32, height: u32| {
            let (width, height) = (
                width.clamp(1, sealedoff_protocol::MAX_SIDE),
                height.clamp(1, sealedoff_protocol::MAX_SIDE),
            );
            if let Ok(frame) = encode(&HostMsg::Resize {
                window,
                width,
                height,
            }) {
                let _ = w.lock().unwrap().write_all(&frame);
            }
        }
    };
    let keymap = {
        let w = writer.clone();
        // `SEALEDOFF_KEYMAP=de:mac` tries a keyboard layout without changing the Mac's.
        let forced = std::env::var("SEALEDOFF_KEYMAP").ok();
        // Only the layout's name is sent. Text composed by an input method works in `desktop`, not
        // here.
        move |mac: &windowhost::Layout| {
            let (layout, variant) = mac.named();
            let (layout, variant) = match forced.as_deref().and_then(|f| f.split_once(':')) {
                Some(f) => f,
                None => (layout, variant),
            };
            println!("keyboard: {layout}({variant})");
            if let Ok(frame) = encode(&HostMsg::Keymap {
                layout: layout.into(),
                variant: variant.into(),
            }) {
                let _ = w.lock().unwrap().write_all(&frame);
            }
        }
    };
    windowhost::set_keys(keys);
    windowhost::set_pointer(pointer);
    windowhost::set_resized(resized);
    windowhost::init_host(keymap);
    // There is one Space, so it takes the first place for display memory.
    windowhost::add_memory(0, &memory, len)?;
    // The compositor learns the screen's pixel density before any app starts, so that the first
    // frame is already sharp.
    writer.lock().unwrap().write_all(&encode(&HostMsg::Scale {
        scale: windowhost::scale(),
    })?)?;
    // An app of a kit is started as the app does it, with the Space's own choice of whether the
    // assistant may work without asking.
    let launched = if app.starts_with("sealedoff-kit-") {
        session.launch_kit(&app, m.without_asking(&id), m.project_of(&id))?
    } else {
        session.launch(&app)?
    };
    println!("launch: {launched}");
    let space_name = record.name.clone();
    let mem = (display.as_ptr() as usize, len);
    // This thread reads the compositor's messages until the time is over, while the main thread
    // runs the event loop.
    std::thread::spawn(move || {
        let mut events = events;
        let mut windows = Windows::new(mem.1 as u64);
        let mut decoder = Decoder::<GuestMsg>::new();
        let mut buf = [0u8; 4096];
        let started = std::time::Instant::now();
        let mut sent_key: Option<std::time::Instant> = None;
        loop {
            // Every message is checked before a window is opened, drawn, resized or closed for it.
            while let Ok(Some(msg)) = decoder.next_msg() {
                match windows.apply(&msg) {
                    Ok(Some(Change::Opened(w))) => {
                        let win = windows.get(w).unwrap();
                        windowhost::open(
                            w,
                            win.width,
                            win.height,
                            frame.look(),
                            &space_name,
                            &win.title,
                            // The developer asked for this window, so it may come to the front.
                            windowhost::Focus::UserOpened,
                        );
                        println!("window {w}: {}x{} \"{}\"", win.width, win.height, win.title);
                    }
                    Ok(Some(Change::Damaged(w))) => {
                        let win = windows.get(w).unwrap();
                        let (at, stride) = win.frame();
                        windowhost::present(w, at, win.width, win.height, stride);
                        let keys_seen = u32::from_le_bytes(pixel(mem.0 + at as usize));
                        // The window is resized once, after 30 frames.
                        if let (Some((rw, rh)), None, true) =
                            (resize_to, resize_sent, win.frames == 30)
                        {
                            println!("resizing window {w} to {rw}x{rh}");
                            resize_sent = Some(std::time::Instant::now());
                            windowhost::simulate_resize(w, rw, rh);
                        }
                        if self_test && win.frames == 1 {
                            // The window gets a moment to appear, then the letter A is typed
                            // (`kVK_ANSI_A`).
                            std::thread::sleep(std::time::Duration::from_millis(500));
                            sent_key = Some(std::time::Instant::now());
                            windowhost::simulate_key(w, 0x00);
                        }
                        if let (Some(t), true) = (sent_key, keys_seen == 1) {
                            println!("self-test: AppKit key -> guest redraw in {:.1} ms (count {keys_seen})", t.elapsed().as_secs_f64() * 1e3);
                            // The key arrived. Next is a click in the middle of the window.
                            sent_key = Some(std::time::Instant::now());
                            windowhost::simulate_click(
                                w,
                                win.width as i32 / 2,
                                win.height as i32 / 2,
                                false,
                            );
                        } else if let (Some(t), true) = (sent_key, keys_seen == 2) {
                            println!("self-test: AppKit click -> guest redraw in {:.1} ms (count {keys_seen})", t.elapsed().as_secs_f64() * 1e3);
                            // The click arrived. Next is ⌘C, for which the guest must see exactly
                            // two keys, Ctrl and C.
                            sent_key = Some(std::time::Instant::now());
                            windowhost::simulate_shortcut(w, 0x08);
                        } else if let (Some(t), true) = (sent_key, keys_seen >= 4) {
                            println!("self-test: AppKit Cmd+C -> guest Ctrl+C in {:.1} ms (count {keys_seen}, expected 4)", t.elapsed().as_secs_f64() * 1e3);
                            sent_key = None;
                        }
                    }
                    Ok(Some(Change::Resized(w))) => {
                        let win = windows.get(w).unwrap();
                        windowhost::resize(w, win.width, win.height);
                        match resize_sent {
                            Some(t) => println!(
                                "window {w}: resized to {}x{} ({:.0} ms after the host asked)",
                                win.width,
                                win.height,
                                t.elapsed().as_secs_f64() * 1e3
                            ),
                            None => println!("window {w}: resized to {}x{}", win.width, win.height),
                        }
                    }
                    Ok(Some(Change::Closed(w))) => windowhost::close(w),
                    Ok(Some(Change::Field(_)) | None) => {}
                    Err(e) => eprintln!("refused a window message: {e}"),
                }
            }
            // The time is over.
            if started.elapsed().as_secs() >= seconds {
                // The picture is read from the display memory, so it needs no permission to record
                // the screen.
                if let (Some(path), Some(win)) = (png.as_ref(), windows.iter().next()) {
                    let (at, stride) = win.frame();
                    let mut rgba = Vec::with_capacity((win.width * win.height * 4) as usize);
                    for y in 0..win.height as usize {
                        let row = mem.0 + at as usize + y * stride as usize;
                        for x in 0..win.width as usize {
                            let px = pixel(row + x * 4);
                            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                        }
                    }
                    let saved = std::fs::File::create(path)
                        .map_err(|e| e.to_string())
                        .and_then(|f| {
                            let mut enc = png::Encoder::new(f, win.width, win.height);
                            enc.set_color(png::ColorType::Rgba);
                            enc.write_header()
                                .and_then(|mut w| w.write_image_data(&rgba))
                                .map_err(|e| e.to_string())
                        });
                    println!("frame saved: {path} {saved:?} ({} frames)", win.frames);
                }
                windowhost::quit();
                return;
            }
            match events.read(&mut buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Ok(0) | Err(_) => {
                    windowhost::quit();
                    return;
                }
                Ok(n) => decoder.push(&buf[..n]),
            }
        }
    });
    windowhost::run();
    Ok(())
}
