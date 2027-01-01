// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens the windows of several Spaces side by side, with copies and pastes between them (PO-1):
//! the command `desktop`.
//!
//! The windows, the input and the questions are those of the app, from `crates/desktop-macos`.
//! Besides showing the Spaces for some time, the command can test itself, or play or picture a page
//! in a Space's browser.
//!
//! `desktop <space>[:<app>] … [seconds] [options]`
//!
//! Without an app, a Space opens the check app (`crates/guest-check`), whose first pixels tell what
//! reached it. `<space>:@file` opens what the Space file asks for that the Space was made from.
//!
//! How it works:
//! - With `--self-test` and two Spaces that run the check app, a text is copied in the first and
//!   pasted in the second, where it must arrive unchanged. The first Space is then locked down
//!   while it runs, and the same paste must be refused. Last, the text goes to the Mac's clipboard
//!   and is taken off again (PO-10).
//! - With `--page-sound` and one Space that opens a browser, a page that plays a tone is opened and
//!   clicked, and the sound that leaves the Space is measured. `--through-player` also sends it
//!   through the real player, set too quiet to hear.
//! - With `--picture=<file.png>` and one Space, its window is saved as a picture, to check fonts,
//!   languages and what a page is told. Before that, `--type=<text>` runs a command in its
//!   terminal, `--page=<file.html>` opens a page in its browser, and `--steps=<file>` does what the
//!   file lists ([`walk`]).
//! - With `--pauses=<n>` as well, the Space is first paused and resumed that many times. Its windows,
//!   their apps and their titles must be the same each time. A picture from before the first pause is
//!   saved beside the other one as `before.png`.
//! - At the end, the latest entries of the activity feed are printed and every Space is locked.
//!
//! Where it fits:
//! - `main.rs` calls [`run`] and hands it the engine.
//! - `show.rs` is the simpler command for one Space, which does without the app's session.
//! - `sound.rs` records and measures what is played.

use sealedoff_desktop_macos::{Desktop, SpaceView};
use sealedoff_engine::SpaceManager;
use sealedoff_hypervisor::SoundHost;
use sealedoff_platform_macos::{tomac, windowhost};
use sealedoff_policy::{Endpoint, Level};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Any error of this command, as text for the developer.
type Error = Box<dyn std::error::Error>;

/// Opens the Spaces that `args` names and does what its options ask for, until the time is over.
///
/// This runs AppKit's event loop, so it must be called on the main thread. A self-test prints
/// whether it passed; its outcome is not in the return value.
pub fn run(m: SpaceManager, args: &[String]) -> Result<(), Error> {
    // What was asked for: the options, how many seconds, and the Spaces with their apps.
    let self_test = args.iter().any(|a| a == "--self-test");
    let seconds: u64 = args
        .iter()
        .find_map(|a| a.parse().ok())
        .unwrap_or(if self_test { 40 } else { 120 });
    let wanted: Vec<(String, String)> = args
        .iter()
        .filter(|a| !a.starts_with("--") && a.parse::<u64>().is_err())
        .map(|a| match a.split_once(':') {
            Some((s, app)) => (s.to_string(), app.to_string()),
            None => (a.clone(), "dev.sealedoff.probe-client".to_string()),
        })
        .collect();
    if wanted.is_empty() || wanted.len() > 8 || (self_test && wanted.len() != 2) {
        return Err("desktop <space>[:<app>] … (1–8 Spaces; --self-test takes two)".into());
    }
    if self_test {
        // The three uses that copy something do so on a clipboard of their own, never on the
        // user's.
        let name = format!("com.sealedoff.self-test.{}", std::process::id());
        sealedoff_platform_macos::tomac::use_test_clipboard(&name);
    }
    let page_sound = args.iter().any(|a| a == "--page-sound");
    let given = |name: &str| args.iter().find_map(|a| a.strip_prefix(name));
    let picture = given("--picture=").map(std::path::PathBuf::from);
    let shown = given("--page=").map(std::fs::read_to_string).transpose()?;
    let typed = given("--type=").map(str::to_string);
    let pauses: u32 = given("--pauses=").map_or(Ok(0), str::parse)?;
    let steps = given("--steps=").map(std::fs::read_to_string).transpose()?;
    if picture.is_some() {
        let name = format!("com.sealedoff.picture.{}", std::process::id());
        sealedoff_platform_macos::tomac::use_test_clipboard(&name);
    }
    let mut m = m;
    // What is recorded can also go through the real player to the Mac's output, too quiet to hear.
    let through = args.iter().any(|a| a == "--through-player");
    let program = std::env::current_exe()?.with_file_name("sealedoff-play");
    let through = through
        .then(|| Arc::new(sealedoff_sound_macos::PlayHost { program }) as Arc<dyn SoundHost>);
    let (host, heard) = crate::sound::recorder(through);
    if page_sound {
        let name = format!("com.sealedoff.page-sound.{}", std::process::id());
        sealedoff_platform_macos::tomac::use_test_clipboard(&name);
        m.set_sound_host(host);
    }
    let d = Desktop::start(Arc::new(sealedoff_devlog::Lock::new(m)));
    // The Spaces open on another thread, as in the app, because AppKit needs the main thread.
    let d2 = d.clone();
    std::thread::spawn(move || {
        let mut views = Vec::new();
        // Every Space is opened, and its app started. If one fails, the command ends.
        for (id, app) in &wanted {
            let opened = (|| -> Result<_, String> {
                if self_test {
                    // Both Spaces ask before a paste, so that the test sees the question answered.
                    d2.engine
                        .lock()
                        .unwrap()
                        .set_level(id, Level::AskFirst)
                        .map_err(|e| e.to_string())?;
                }
                let v = d2.open(id).map_err(|e| e.to_string())?;
                // `@file` stands for what the Space file of this Space asks to open.
                let launched = if app == "@file" {
                    d2.open_from_file(id).map_err(|e| e.to_string())?.join(", ")
                } else {
                    d2.launch(id, app).map_err(|e| e.to_string())?
                };
                println!("{}: launch {launched}", v.name());
                Ok(v)
            })();
            match opened {
                Ok(v) => views.push(v),
                Err(e) => {
                    println!("{id}: {e}");
                    windowhost::quit();
                    return;
                }
            }
        }
        // Then what the options ask for is done, in this thread.
        if self_test {
            d2.set_auto_answer(Some(true));
            let ok = self_test_run(&d2, &views);
            println!("self-test: {}", if ok { "passed" } else { "FAILED" });
        } else if page_sound {
            page(&d2, &views[0], PLAYS);
            std::thread::sleep(Duration::from_secs(seconds));
            println!("{:?}", d2.speaker_seen(&views[0].id));
            crate::sound::report(&heard);
        } else if let Some(file) = picture {
            wait_for(60, || views[0].first_picture().map(|_| ()));
            // The command, the page and the steps come one after another, whichever are given.
            if let Some(text) = typed {
                command(&d2, &views[0], &text);
            }
            if let Some(html) = shown {
                // Each byte is percent-encoded, so that any page fits into a `data:` address.
                let html: String = html.bytes().map(|b| format!("%{b:02X}")).collect();
                page(
                    &d2,
                    &views[0],
                    &format!("data:text/html;charset=utf-8,{html}"),
                );
            }
            if let Some(steps) = steps {
                walk(&views[0], &steps);
            }
            std::thread::sleep(Duration::from_secs(seconds));
            for round in 1..=pauses {
                if let Err(e) = paused_and_back(&d2, &mut views[0], round, &file) {
                    println!("round {round}: FAILED: {e}");
                    break;
                }
            }
            match save(&views[0], &file) {
                Ok(()) => println!("{}", file.display()),
                Err(e) => println!("no picture: {e}"),
            }
        } else {
            std::thread::sleep(Duration::from_secs(seconds));
        }
        print_feed(&d2);
        // `lock_all` tries every Space and has already printed what failed.
        let _ = d2.lock_all();
        windowhost::quit();
    });
    windowhost::run();
    Ok(())
}

/// Saves what the first window of `v` shows as a PNG in `file`. Fails if nothing has been drawn
/// yet.
fn save(v: &SpaceView, file: &std::path::Path) -> Result<(), Error> {
    let (width, height, px) = v.first_picture().ok_or("nothing drawn")?;
    let rgb: Vec<u8> = px
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    let mut out = png::Encoder::new(std::fs::File::create(file)?, width, height);
    out.set_color(png::ColorType::Rgb);
    out.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

/// A page that plays a tone once it is clicked. A browser plays no sound before a click.
const PLAYS: &str = "data:text/html,<body style='height:90vh' onclick=\"\
        a=new AudioContext();o=a.createOscillator();g=a.createGain();g.gain.value=.25;\
        o.connect(g).connect(a.destination);o.start()\">click";

/// Opens the address `page` in the browser of `v` and clicks in the page, with the keys a user
/// would press.
fn page(d: &Desktop, v: &SpaceView, page: &str) {
    use sealedoff_platform_macos::{apps, tomac};
    let Some(w) = wait_for(60, || v.windows().first().copied()) else {
        return println!("no window");
    };
    // The browser gets time to start. Then ⌘L goes to the address bar, ⌘V pastes the address,
    // Return opens it, and a click lands in the page.
    std::thread::sleep(Duration::from_secs(8));
    d.set_auto_answer(Some(true));
    apps::simulate_shortcut(w, 0x25);
    std::thread::sleep(Duration::from_millis(500));
    tomac::put(page.as_bytes(), 1);
    apps::simulate_shortcut(w, 0x09);
    std::thread::sleep(Duration::from_secs(1));
    apps::simulate_key(w, 0x24);
    std::thread::sleep(Duration::from_secs(2));
    apps::simulate_click(w, 600, 600, false);
}

/// Pastes `text` into the terminal of `v` and presses Return. A terminal pastes with ⇧⌘V.
fn command(d: &Desktop, v: &SpaceView, text: &str) {
    use sealedoff_platform_macos::{apps, tomac};
    let Some(w) = wait_for(60, || v.windows().first().copied()) else {
        return println!("no window");
    };
    std::thread::sleep(Duration::from_secs(1));
    d.set_auto_answer(Some(true));
    tomac::put(text.as_bytes(), 1);
    apps::simulate_shift_shortcut(w, 0x09);
    std::thread::sleep(Duration::from_secs(1));
    apps::simulate_key(w, 0x24);
}

/// Does in the window of `v` what `steps` lists, one step on each line:
///
/// - `keys nihongo` types letters, digits and spaces.
/// - `key 36` presses one key, by its Mac key code, and `cmd 0` presses it with ⌘.
/// - `click 1381 63` clicks at a pixel of the window.
/// - `wait 500` waits that many milliseconds.
/// - `run <command>` runs a shell command on the Mac.
/// - `picture <file>` saves the window as a picture.
fn walk(v: &SpaceView, steps: &str) {
    use sealedoff_platform_macos::apps;
    /// The Mac key codes of a to z on an ABC keyboard.
    const LETTERS: [u16; 26] = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
    ];
    /// The Mac key codes of 0 to 9.
    const DIGITS: [u16; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    wait_for(60, || v.first_picture().map(|_| ()));
    for line in steps.lines() {
        let Some(&w) = v.windows().first() else {
            return println!("no window");
        };
        let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
        let code = || rest.parse().unwrap_or(0);
        match what {
            "keys" => {
                for b in rest.bytes() {
                    let code = match b {
                        b'a'..=b'z' => LETTERS[(b - b'a') as usize],
                        b'0'..=b'9' => DIGITS[(b - b'0') as usize],
                        b' ' => 49,
                        _ => continue,
                    };
                    apps::simulate_key(w, code);
                    pause(120);
                }
            }
            "key" => apps::simulate_key(w, code()),
            "cmd" => apps::simulate_shortcut(w, code()),
            "click" => {
                let mut at = rest.split(' ').filter_map(|n| n.parse().ok());
                if let (Some(x), Some(y)) = (at.next(), at.next()) {
                    apps::simulate_click(w, x, y, false);
                }
            }
            "wait" => pause(code().into()),
            "run" => {
                // Whether the command succeeds does not matter to the steps after it.
                let _ = std::process::Command::new("/bin/sh")
                    .args(["-c", rest])
                    .status();
            }
            "picture" => {
                if let Err(e) = save(v, std::path::Path::new(rest)) {
                    println!("no picture: {e}");
                }
            }
            _ => println!("not a step: {line}"),
        }
        pause(150);
    }
}

/// Calls `f` every 5 ms until it returns something, for at most `secs` seconds. Returns `None` when
/// the time is over.
fn wait_for<T>(secs: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if let Some(t) = f() {
            return Some(t);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

/// Copies a text in the first Space, pastes it in the second, then checks that the paste is refused
/// once the first Space is locked down. Returns whether everything was as it must be, and prints
/// what was not.
fn self_test_run(d: &Desktop, views: &[Arc<SpaceView>]) -> bool {
    // The check app must have drawn in both Spaces before keys are sent.
    let (a, b) = (&views[0], &views[1]);
    let Some(((ga, _), (gb, _))) = wait_for(30, || Some((a.first_pixels()?, b.first_pixels()?)))
    else {
        println!("self-test: the check app did not draw in both Spaces");
        return false;
    };
    std::thread::sleep(Duration::from_millis(500));
    // The check app reports a pasted text as its length and hash, in pixels 1 and 2.
    let from_a = Endpoint::Space(a.id.clone());
    let expect = (
        sealedoff_guest_check::CHECK_TEXT.len() as u32,
        sealedoff_guest_check::fnv1a(sealedoff_guest_check::CHECK_TEXT.as_bytes()),
    );

    // 1. ⌘C in the first Space. The engine learns that something was copied and of which types, but
    //    not the text.
    let t = Instant::now();
    windowhost::simulate_shortcut(ga, 0x08);
    let offered = wait_for(3, || {
        let eng = d.engine.lock().unwrap();
        eng.clipboard_latest()
            .filter(|c| c.from == from_a)
            .map(|c| c.mime_types.clone())
    });
    let Some(types) = offered else {
        println!("self-test: ⌘C in {} offered nothing", a.name());
        return false;
    };
    println!(
        "self-test: ⌘C in {} → offer {:?} in {:.1} ms",
        a.name(),
        types,
        t.elapsed().as_secs_f64() * 1e3
    );

    // 2. ⌘V in the second Space. The policy asks, the test's automatic answer allows the paste, and
    //    the text must arrive unchanged.
    let t = Instant::now();
    windowhost::simulate_shortcut(gb, 0x09);
    let pasted = wait_for(5, || {
        let (_, px) = b.first_pixels()?;
        ((px[1], px[2]) == expect).then_some(())
    });
    if pasted.is_none() {
        println!("self-test: {} did not receive the text intact", b.name());
        return false;
    }
    println!(
        "self-test: ⌘V in {} → {} bytes, hash {:08x}: intact ({:.1} ms from the key)",
        b.name(),
        expect.0,
        expect.1,
        t.elapsed().as_secs_f64() * 1e3
    );

    // 3. The first Space is locked down while it runs. Its text may no longer leave, and the second
    //    Space must not even see a key.
    let applied = d.engine.lock().unwrap().set_level(&a.id, Level::LockedDown);
    println!(
        "self-test: {} → Strict while running: {applied:?}",
        a.name()
    );
    windowhost::simulate_shortcut(ga, 0x08);
    std::thread::sleep(Duration::from_millis(500));
    let before = b.first_pixels().map(|(_, px)| px[0]);
    windowhost::simulate_shortcut(gb, 0x09);
    std::thread::sleep(Duration::from_millis(1000));
    let after = b.first_pixels().map(|(_, px)| px[0]);
    // Pixel 0 counts the keys. ⌘ alone sends none, and a refused paste must not send Ctrl+V.
    if before != after {
        println!("self-test: {} received keys for a refused paste", b.name());
        return false;
    }
    println!(
        "self-test: Strict {} → {}: refused, nothing reached {}",
        a.name(),
        b.name(),
        b.name()
    );
    // The first Space gets back the preset it had at the start of this test. A failure here says
    // nothing about what was tested.
    let _ = d.engine.lock().unwrap().set_level(&a.id, Level::AskFirst);
    to_the_mac(d, a, ga)
}

/// Copies the text of Space `a` to the Mac's clipboard and checks each step of it (PO-10). Returns
/// whether all were right.
///
/// This is part 4 of the self-test. It runs five times, for the timings, on the test's own
/// clipboard. Each round goes through what the user sees: the dot on the menu bar icon, the line
/// that offers the text, the panel that shows it, the yes, and the text's removal.
fn to_the_mac(d: &Desktop, a: &SpaceView, window: u32) -> bool {
    use sealedoff_desktop_macos::to_mac::Icon;
    use sealedoff_platform_macos::tomac::{press, seen, Kind, Press};
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    let there = || tomac::pasteboard_text().as_deref() == Some(sealedoff_guest_check::CHECK_TEXT);
    let card = |kind| wait_for(3, || seen().filter(|s| s.kind == kind));
    for round in 1..=5 {
        // A new copy in the Space puts a dot on the menu bar icon.
        d.test_come_back();
        let t = Instant::now();
        windowhost::simulate_shortcut(window, 0x08);
        if wait_for(3, || matches!(d.icon(), Icon::Copied(_)).then_some(())).is_none() {
            println!("self-test: no dot after ⌘C in {}", a.name());
            return false;
        }
        let dot = ms(t);
        // Going to a Mac app brings up the line, which must not show the text. Nothing is on the
        // clipboard yet.
        let t = Instant::now();
        d.test_go_to_mac();
        let line = card(Kind::Line);
        let to_line = ms(t);
        std::thread::sleep(Duration::from_millis(400));
        if line.is_none_or(|l| !l.text.is_empty()) || there() || !press(Press::Open) {
            println!("self-test: the line was not right");
            return false;
        }
        // The panel shows the whole text and asks.
        let asked = card(Kind::Question);
        std::thread::sleep(Duration::from_millis(400));
        if asked.is_none_or(|q| q.text != sealedoff_guest_check::CHECK_TEXT) {
            println!("self-test: the panel did not show the text");
            return false;
        }
        // Only the yes puts the text on the clipboard.
        let t = Instant::now();
        if !press(Press::Yes) || wait_for(3, || there().then_some(())).is_none() {
            println!("self-test: the text did not reach the clipboard");
            return false;
        }
        let given = ms(t);
        // It is then taken off, as when the Mac locks, and the icon is plain again.
        d.off_the_mac();
        if tomac::pasteboard_text().is_some() {
            println!("self-test: the text was not taken off again");
            return false;
        }
        if wait_for(3, || (d.icon() == Icon::Plain).then_some(())).is_none() {
            println!("self-test: the icon still says something is there");
            return false;
        }
        println!(
            "self-test: {} → the Mac, {round}: dot {dot:.1} ms after ⌘C, line {to_line:.1} ms \
             after the move, on the clipboard {given:.1} ms after the yes, off again",
            a.name()
        );
    }
    true
}

/// Prints the ten latest entries of the activity feed from the last hour.
fn print_feed(d: &Desktop) {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.as_secs().saturating_sub(3600))
        .unwrap_or(0);
    let feed = d.engine.lock().unwrap().activity(since);
    println!(
        "{} ({} in the last hour):",
        d.strings.t("today", &[]),
        feed.len()
    );
    for e in feed.iter().rev().take(10).rev() {
        let (from, to) = (d.name_of(&e.from), d.name_of(&e.to));
        println!(
            "  · {}",
            d.strings.t(&e.key, &[("from", &from), ("to", &to)])
        );
    }
}

/// Pauses the Space of `v` and resumes it, and fails if its windows are not what they were. In the
/// first round a picture is saved before.
fn paused_and_back(
    d: &Arc<Desktop>,
    v: &mut Arc<SpaceView>,
    round: u32,
    file: &std::path::Path,
) -> Result<(), Error> {
    let id = v.id.clone();
    let was = v.open_items();
    if round == 1 {
        save(v, &file.with_file_name("before.png"))?;
    }
    let t = Instant::now();
    d.pause(&id)?;
    let paused = t.elapsed();
    let bytes = {
        let eng = d.engine.lock().unwrap();
        eng.paused(&id).ok_or("not paused")?.bytes
    };
    let t = Instant::now();
    *v = d.open(&id).map_err(|e| e.to_string())?;
    let back = t.elapsed();
    if let Some(apps) = d.fresh(&id) {
        return Err(format!("started fresh; {} had been open", apps.join(", ")).into());
    }
    let now = v.open_items();
    println!(
        "round {round}: paused {:.1} s, {} MB on the disk, back with its windows {:.1} s: {now:?}",
        paused.as_secs_f64(),
        bytes >> 20,
        back.as_secs_f64()
    );
    if now.len() != was.len() || now.iter().zip(&was).any(|(a, b)| a.0 != b.0) {
        return Err(format!("its windows were {was:?}").into());
    }
    std::thread::sleep(Duration::from_secs(3));
    Ok(())
}
