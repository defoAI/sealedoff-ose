// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests real window processes: they are started, named, drawn in, crashed, ended and brought to
//! the front.
//!
//! AppKit needs the main thread, so this is a program with a `main` of its own (`harness = false`)
//! and not a set of `#[test]` functions. It prints a line for each check and stops at the first one
//! that fails.
//!
//! Under `cargo test` the program is quiet (`src/quiet.rs`): no window is shown, and SealedOff's
//! own record says which app is in front. What only macOS can tell, the Dock and the real front, is
//! then skipped. `scripts/apps-test.sh` runs the program with real windows, while nobody touches
//! the Mac.
//!
//! How it works:
//! 1. `main` starts the window host and the time limit, and runs AppKit.
//! 2. `run` goes through all checks, one after the other, on a thread of its own.
//!
//! Where it fits:
//! - It tests `src/apps/`, `src/helper.rs` and `src/windowhost.rs` together, and the clipboard's
//!   card and panel (`src/tomac.rs`) as far as the front is concerned.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main()
}

#[cfg(target_os = "macos")]
mod mac {
    use sealedoff_hypervisor::process::DisplayMemory;
    use sealedoff_platform_macos::alerts;
    use sealedoff_platform_macos::apps::{self, Face, Picture};
    use sealedoff_platform_macos::quiet;
    use sealedoff_platform_macos::windowhost::{self, Focus, Look};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// The size of each Space's display memory, in bytes.
    const LEN: usize = 16384 * 64;
    /// The size of a test window, in pixels.
    const W: u32 = 320;
    const H: u32 = 200;

    /// What a Space would have been told: a key (window, evdev code, pressed), a paste, or a closed
    /// window.
    #[derive(Debug, Clone, PartialEq)]
    enum Seen {
        Key(u32, u32, bool),
        Paste(u32),
        Closed(u32),
    }
    /// Everything reported so far.
    static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

    /// Records a report.
    fn saw(s: Seen) {
        SEEN.lock().unwrap().push(s)
    }
    /// Waits until `f` is true, for 8 seconds at most, and prints `what`. Ends the program if it
    /// does not become true.
    fn until(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while !f() {
            if Instant::now() > end {
                fail(&format!(
                    "{what}: not within 8 s; saw {:?}",
                    SEEN.lock().unwrap()
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        println!("ok   {what}");
    }
    /// Goes from a Space's app (process `a`) to Finder. The move is reported, and neither the
    /// clipboard's line nor its panel takes the front from Finder.
    fn to_a_mac_app(a: i32) {
        use sealedoff_platform_macos::tomac::{self, Card, Kind, Press};
        static MOVES: Mutex<Vec<(i32, i32, Instant)>> = Mutex::new(Vec::new());
        static PRESSED: Mutex<Vec<(Press, u64)>> = Mutex::new(Vec::new());
        tomac::listen(
            |p, id| PRESSED.lock().unwrap().push((p, id)),
            |from, to| MOVES.lock().unwrap().push((from, to, Instant::now())),
        );
        // Bring Finder to the front, or have SealedOff believe so.
        if quiet::on() {
            let out = std::process::Command::new("/usr/bin/pgrep")
                .args(["-x", "Finder"])
                .output()
                .unwrap();
            let finder = String::from_utf8_lossy(&out.stdout).trim().parse();
            quiet::front(finder.unwrap_or_else(|_| fail("Finder does not run")));
        } else {
            let opened = std::process::Command::new("/usr/bin/open")
                .args(["-b", "com.apple.finder"])
                .status();
            check("Finder asked for", opened.is_ok_and(|s| s.success()));
        }
        until("Finder is in front", || {
            front() != a && !apps::is_ours(front())
        });
        let finder = front();
        until("the move from the Space to it was heard", || {
            let moves = MOVES.lock().unwrap();
            moves
                .iter()
                .any(|(f, t, _)| *f == a && apps::is_ours(*f) && *t == finder)
        });
        // Show the line and then the panel, and look at who has the keyboard and the front.
        let card = |id, kind, text| {
            tomac::show(&Card {
                id,
                kind,
                look: look("briefcase"),
                title: "Copied in Work",
                text,
                count: "",
                hidden: false,
                body: "",
                yes: "Yes",
                no: "No",
                show: "",
                hide: "",
                hidden_label: "",
                spoken: "Copied in Work",
                at_mouse: false,
                quiet: false,
                bare: false,
                more: None,
            });
            std::thread::sleep(Duration::from_millis(500));
        };
        card(1, Kind::Line, None);
        let line = tomac::seen();
        check(
            "the line is there without the keyboard, and Finder stays in front",
            line.is_some_and(|l| !l.has_keyboard) && front() == finder,
        );
        card(2, Kind::Question, Some("text"));
        let panel = tomac::seen();
        check(
            "the panel has the keyboard, and Finder stays in front",
            panel.is_some_and(|p| p.has_keyboard && p.text == "text") && front() == finder,
        );
        check("a press counts", tomac::press(Press::Yes));
        check(
            "and is heard once",
            *PRESSED.lock().unwrap() == [(Press::Yes, 2)],
        );
        tomac::close(2);
        check("the panel is gone", tomac::seen().is_none());
        the_other_sections(finder);
    }

    /// Tests the panel around the clipboard's card.
    ///
    /// A number that changes leaves the rows as they are. A press is reported by the button's name.
    /// A button that has just changed under the pointer cannot be pressed yet. When nothing was
    /// copied, no card is drawn.
    fn the_other_sections(finder: i32) {
        use sealedoff_platform_macos::tomac::{self, Card, Kind, Panel, Row, SoundAll};
        static HEARD: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
        tomac::listen_more(|key, id| HEARD.lock().unwrap().push((key.into(), id)));
        // A panel with a switch for the sound and one Space in it.
        let mut p = Panel {
            name: "SealedOff".into(),
            status: "1 Space open".into(),
            ..Default::default()
        };
        p.foot.open = "Open".into();
        p.foot.more = "More".into();
        p.foot.quit = "Quit".into();
        p.running.sound = Some(SoundAll {
            heading: "Sound".into(),
            title: "Sound from your Spaces".into(),
            on: true,
            ..Default::default()
        });
        p.running.rows = vec![Row {
            id: "work".into(),
            name: "Work".into(),
            sub: "Quiet".into(),
            say: "Work. Quiet".into(),
            symbol: "briefcase".into(),
            on: true,
            top: true,
            meter: 1,
            button: "Open".into(),
            button_key: "open:work".into(),
            enabled: true,
            ..Default::default()
        }];
        tomac::show(&Card {
            id: 3,
            kind: Kind::Said,
            look: look("briefcase"),
            title: "SealedOff",
            text: None,
            count: "",
            hidden: false,
            body: "",
            yes: "",
            no: "",
            show: "",
            hide: "",
            hidden_label: "",
            spoken: "SealedOff",
            at_mouse: false,
            quiet: false,
            bare: true,
            more: Some(&p),
        });
        check(
            "a press at once does not count",
            !tomac::press_more("open:work"),
        );
        let wait = || std::thread::sleep(Duration::from_millis(500));
        wait();
        let says = |key: &str| {
            let seen = tomac::more_seen().unwrap_or_default();
            seen[key].as_str().unwrap_or_default().to_string()
        };
        check(
            "with nothing copied there is no card, only what is open",
            tomac::seen().is_some_and(|c| c.title.is_empty() && c.body.is_empty())
                && says("status") == "1 Space open",
        );
        p.running.rows[0].sub = "Busy".into();
        p.running.rows[0].meter = 5;
        p.status = "2 Spaces open".into();
        tomac::more(3, &p);
        check("a row says how it is now", says("sub:work") == "Busy");
        check(
            "and the line beside the name",
            says("status") == "2 Spaces open",
        );
        check("and can still be pressed", tomac::press_more("open:work"));
        check(
            "the switch says every Space's sound is on, and is pressed by its name",
            says("sound-toggle") == "on" && tomac::press_more("sound-toggle"),
        );
        p.running.sound.as_mut().unwrap().on = false;
        tomac::more(3, &p);
        check("then says what is true now", says("sound-toggle") == "off");
        p.running.rows[0].button = "Start".into();
        tomac::more(3, &p);
        check("a new button waits for a new press", {
            says("open:work") == "Start" && !tomac::press_more("open:work")
        });
        wait();
        check("then counts", tomac::press_more("open:work"));
        check(
            "More is one press away",
            says("more") == "More" && tomac::press_more("more"),
        );
        check(
            "each press is heard once, by its name",
            *HEARD.lock().unwrap()
                == ["open:work", "sound-toggle", "open:work", "more"].map(|k| (k.to_string(), 3)),
        );
        check("Finder stays in front", front() == finder);
        tomac::close(3);
        check("all of it is gone", tomac::more_seen().is_none());
    }

    /// Prints the failed check and ends the program.
    fn fail(what: &str) -> ! {
        println!("FAIL {what}");
        std::process::exit(1)
    }
    /// Prints the check `what`, and ends the program when it is not `ok`.
    fn check(what: &str, ok: bool) {
        if !ok {
            fail(what)
        }
        println!("ok   {what}");
    }
    /// Checks that process `pid` comes to the front and is still there half a second later.
    fn stays_in_front(what: &str, pid: i32) {
        until(what, || front() == pid);
        std::thread::sleep(Duration::from_millis(500));
        let f = front();
        check(
            &format!("{what}, and stays (now {f}, wanted {pid})"),
            f == pid,
        );
    }
    /// Returns whether something was reported.
    fn has(s: Seen) -> bool {
        SEEN.lock().unwrap().contains(&s)
    }
    /// Returns a blue look with the given symbol.
    fn look(symbol: &str) -> Look<'_> {
        Look {
            light: [30, 90, 200],
            dark: [120, 160, 240],
            symbol,
            forgets: false,
        }
    }
    /// Returns an app's face with a globe for its icon.
    fn face(id: &str, name: &str) -> Face {
        Face {
            id: id.into(),
            name: name.into(),
            picture: Picture::Symbol("globe"),
        }
    }
    /// Returns the process of an app in the Space at `slot`, if it has one.
    fn pid(slot: u8, app: &str) -> Option<i32> {
        apps::processes(slot)
            .into_iter()
            .find(|(a, _)| a == app)
            .map(|(_, p)| p)
    }
    /// Returns what macOS has recorded about a process: its name, and whether it is in the Dock.
    fn registered(pid: i32) -> String {
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "lsappinfo info -only name,ApplicationType $(lsappinfo find pid={pid})"
            ))
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }
    /// Returns whether such a record says that the process is in the Dock. In a quiet run nothing
    /// is, so it always returns true.
    fn in_dock(registered: &str) -> bool {
        quiet::on() || registered.contains("Foreground")
    }
    /// Opens a test window in the process of `face`, and shows a first frame.
    fn open(window: u32, focus: Focus, face: &Face, space: &str) {
        apps::open(
            window,
            W,
            H,
            look("briefcase"),
            space,
            "a title",
            focus,
            face,
            space,
        );
        apps::present(window, 0, W, H, W * 4);
    }

    /// Starts everything the checks need, and then runs AppKit until they end the program.
    pub fn main() {
        // A panic on any thread ends the program, because AppKit would run on for ever. The time
        // limit below is no help then: it panics as well when nobody reads the output any more.
        let said = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |why| {
            said(why);
            std::process::exit(101);
        }));
        // Real windows are shown only for `scripts/apps-test.sh`, which starts this program with
        // `open`, so that macOS gives it the front.
        if std::env::var_os("APPS_TEST_FRONT").is_none() {
            quiet::start();
            println!(
                "skip the Dock and the Mac's own front (needs a screen: scripts/apps-test.sh)"
            );
        }
        // Record what the windows report.
        windowhost::init_host(|_| {});
        windowhost::set_keys(|w, c, p| saw(Seen::Key(w, c, p)));
        windowhost::on_paste(|w| saw(Seen::Paste(w)));
        windowhost::on_closed(|w| saw(Seen::Closed(w)));
        // Let apps draw in processes of their own.
        let program = std::env::var_os("SEALEDOFF_WINDOW_APP")
            .map(Into::into)
            .unwrap_or_else(|| std::path::PathBuf::from(env!("CARGO_BIN_EXE_sealedoff-window")));
        apps::start(program, std::array::from_fn(|i| format!("{i} {{app}}")));
        // The time limit for all checks together.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(50));
            fail("the whole run: not within 50 s");
        });
        std::thread::spawn(run);
        windowhost::run();
    }

    /// Tests that a Space can close at any moment: while a frame is on its way, and while a
    /// question waits for its answer.
    fn a_closing_space_waits_for_nothing(m: &DisplayMemory) {
        // A frame may arrive after the Space's memory is gone. Metal would end the app if an
        // encoder were begun for it and then released unfinished.
        let (slot, window) = (6, 0x0600_0001);
        windowhost::add_memory(slot, &m.read_only().unwrap(), LEN).unwrap();
        windowhost::open(window, W, H, look("house"), "Work", "", Focus::Behind);
        windowhost::present(window, 0, W, H, W * 4);
        windowhost::remove_memory(slot);
        windowhost::present(window, 0, W, H, W * 4);
        windowhost::close(window);

        // A question that nobody answers must not hold up a Space that closes, or the Space's key
        // would stay in memory. A lock answers the question with no, and the one behind it too.
        windowhost::add_memory(slot, &m.read_only().unwrap(), LEN).unwrap();
        let ask = || {
            std::thread::spawn(|| alerts::answer("Test question", "Ends by itself.", "Yes", "No"))
        };
        let (first, second) = (ask(), ask());
        std::thread::sleep(Duration::from_millis(800));
        check(
            "a question is up",
            !first.is_finished() || !second.is_finished(),
        );
        let t = Instant::now();
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(4));
            alerts::end_questions();
        });
        windowhost::remove_memory(slot);
        check(
            "a Space closes while a question is up",
            t.elapsed() < Duration::from_secs(2),
        );
        alerts::end_questions();
        until("a lock ends every question", || {
            first.is_finished() && second.is_finished()
        });
        check(
            "as nobody's answer",
            first.join().unwrap().is_none() && second.join().unwrap().is_none(),
        );
    }

    /// Tests that a yes counts only after a second, that its button is off until then, and that one
    /// press is enough once it is on, also when the question was brought to the front again.
    fn a_question_takes_the_first_yes_it_can() {
        let asked = std::thread::spawn(|| alerts::answer("Test question", "", "Yes", "No"));
        until("the question is up", || {
            alerts::question_yes(false).is_some()
        });
        let up = Instant::now();
        check(
            "yes is off at first",
            alerts::question_yes(true) == Some(false),
        );
        check("a press on it does nothing", !asked.is_finished());
        until("yes comes on", || alerts::question_yes(false) == Some(true));
        check("after a second", up.elapsed() > Duration::from_millis(800));
        alerts::show_question();
        check("it stays on", alerts::question_yes(true) == Some(true));
        until("one press is enough", || asked.is_finished());
        check("and it is a yes", asked.join().unwrap() == Some(true));
    }

    /// Tests that a Space decides only the size and the number of its window, and nothing else
    /// about its frame.
    fn a_frame_is_the_macs(m: &DisplayMemory) {
        let (slot, first) = (7, 0x0700_0001);
        windowhost::add_memory(slot, &m.read_only().unwrap(), LEN).unwrap();
        let before = windowhost::alive();
        let open = |window, side| {
            windowhost::open(window, side, side, look("house"), "Work", "", Focus::Behind)
        };
        open(first, 1);
        let small = windowhost::measure(first).unwrap();
        check(
            "the smallest window has room to say whose it is",
            small.name >= 100.0 && small.width > small.name && small.height > 24.0,
        );
        windowhost::resize(first, 1, 1);
        let smaller = windowhost::measure(first).unwrap();
        check(
            "and keeps it when its Space asks for less",
            (smaller.width, smaller.height) == (small.width, small.height),
        );
        // A Space could pick these numbers so that each window would lie exactly on the last one.
        let numbers = [first + 12, first + 24, first + 36];
        for w in numbers {
            open(w, 100);
        }
        let at = numbers.map(|w| windowhost::measure(w).unwrap().x);
        check(
            "where a window comes up is not the Space's to choose",
            at[0] != at[1] && at[1] != at[2] && at[0] != at[2],
        );
        // Frames for a window that is not looked at must not pile up.
        let t = Instant::now();
        for _ in 0..30 {
            windowhost::present(first, 0, 1, 1, 256);
        }
        windowhost::measure(first);
        check(
            "frames nobody looks at hold nothing up",
            t.elapsed() < Duration::from_secs(2),
        );

        // A window that opens while its Space is behind a lock is made, but not shown.
        windowhost::set_hidden(slot, true);
        open(first + 1, 100);
        check(
            "a window that comes while its Space is behind a lock is not shown",
            !windowhost::measure(first + 1).unwrap().shown,
        );
        windowhost::set_hidden(slot, false);
        check(
            "and is once it is open again",
            windowhost::measure(first + 1).unwrap().shown,
        );
        for w in [first, first + 1].into_iter().chain(numbers) {
            windowhost::close(w);
        }
        until("closed windows leave the memory", || {
            windowhost::alive() == before
        });
        windowhost::remove_memory(slot);
    }

    /// Tests that a press counts only for what the user aimed at, and not for a card that has just
    /// appeared under the pointer.
    fn a_press_that_came_too_soon() {
        use sealedoff_platform_macos::tomac::{self, Card, Kind, Press};
        static PRESSED: Mutex<u32> = Mutex::new(0);
        tomac::listen(|_, _| *PRESSED.lock().unwrap() += 1, |_, _| {});
        let pressed = || {
            tomac::press(Press::Yes);
            std::mem::take(&mut *PRESSED.lock().unwrap()) == 1
        };
        let card = |quiet| {
            tomac::show(&Card {
                id: 9,
                kind: Kind::Question,
                look: look("briefcase"),
                title: "Copied in Work",
                text: Some("text"),
                count: "",
                hidden: false,
                body: "",
                yes: "Yes",
                no: "No",
                show: "",
                hide: "",
                hidden_label: "",
                spoken: "",
                at_mouse: false,
                quiet,
                bare: false,
                more: None,
            })
        };
        card(false);
        check("a press at once does not answer a card", !pressed());
        std::thread::sleep(Duration::from_millis(400));
        check("a moment later it does", pressed());
        tomac::say(9, None, Some(("A newer copy", "Show it")), true);
        check("nor does one as the card changes", !pressed());
        card(true);
        std::thread::sleep(Duration::from_millis(400));
        check(
            "one that opened by itself waits longer",
            !pressed() && tomac::seen().is_some_and(|c| !c.has_keyboard),
        );
        std::thread::sleep(Duration::from_millis(700));
        check("and then counts", pressed());
        tomac::close(9);
    }

    /// Runs all checks in order, and ends the program.
    fn run() {
        // Two Spaces, each with display memory filled with grey: Work has slot 0, Banking slot 1.
        let memory = [(); 2].map(|()| DisplayMemory::create(LEN).unwrap());
        for (slot, m) in memory.iter().enumerate() {
            // SAFETY: `LEN` bytes of its own, which nothing else has yet.
            unsafe { m.as_ptr().write_bytes(0x80, LEN) };
            apps::add_memory(slot as u8, m.read_only().unwrap(), LEN).unwrap();
        }
        // A window of this program's own, as SealedOff has one: macOS takes the front away from an
        // app without a window.
        let own = 0x0500_0001;
        windowhost::open(own, W, H, look("house"), "Spaces", "", Focus::UserOpened);
        std::thread::sleep(Duration::from_millis(500));
        let me = std::process::id() as i32;
        if quiet::on() {
            quiet::front(me);
        }
        until("this program is in front", || front() == me);
        println!("     in front: {}, this: {me}", front());
        a_closing_space_waits_for_nothing(&memory[0]);
        a_question_takes_the_first_yes_it_can();
        a_frame_is_the_macs(&memory[0]);
        a_press_that_came_too_soon();
        // The same app in both Spaces, and the number of its window in each.
        let testapp = face("testapp", "Test app");
        let (work, bank) = (0x0000_0001, 0x0100_0001);

        // Each app in each Space has a place of its own in the Dock.
        let t = Instant::now();
        open(work, Focus::UserOpened, &testapp, "Work");
        until("Test app in Work is an app of its own", || {
            pid(0, "testapp").is_some_and(|p| {
                let r = registered(p);
                r.contains("Test app – Work") && in_dock(&r)
            })
        });
        println!("     {} ms, lsappinfo included", t.elapsed().as_millis());
        let a = pid(0, "testapp").unwrap();
        stays_in_front("what the user opened comes to the front", a);
        open(bank, Focus::Behind, &testapp, "Banking");
        until("Test app in Banking is another", || {
            pid(1, "testapp")
                .is_some_and(|p| p != a && registered(p).contains("Test app – Banking"))
        });
        let b = pid(1, "testapp").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let f = front();
        check(
            &format!("a window that opens by itself takes nothing (front {f}, asked {a}, new {b}, this {me})"),
            f == a,
        );
        check("the keyboard is Work's", apps::key_window() == Some(work));
        open(work + 1, Focus::SameSpace, &testapp, "Work");
        std::thread::sleep(Duration::from_millis(300));
        check(
            "an app's second window is in the same process",
            apps::processes(0).len() == 1,
        );
        open(work + 2, Focus::Behind, &Face::space(), "Work");
        until("a window nobody launched is the Space's own", || {
            pid(0, "").is_some_and(|p| registered(p).contains("\"Work\""))
        });

        // A key reaches the window it was typed in: pressed once, released once.
        apps::simulate_key(bank, 0x00);
        until("a key typed in Banking arrives as Banking's", || {
            has(Seen::Key(bank, 30, true)) && has(Seen::Key(bank, 30, false))
        });
        apps::simulate_shortcut(work, 0x08);
        until("⌘C arrives as Ctrl+C", || {
            has(Seen::Key(work, 29, true)) && has(Seen::Key(work, 46, true))
        });
        apps::simulate_shortcut(work, 0x09);
        until("⌘V is asked about, never typed", || {
            has(Seen::Paste(work))
        });
        check(
            "no V reached the Space by itself",
            !has(Seen::Key(work, 47, true)),
        );

        // The front goes from one Space's app to another's, to SealedOff, and back.
        let t = Instant::now();
        apps::focus(bank);
        while apps::key_window() != Some(bank) && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(2));
        }
        println!(
            "     {} ms from one app to the other",
            t.elapsed().as_millis()
        );
        until(
            "SealedOff brings another Space's app forward from the app in front",
            || front() == b && apps::key_window() == Some(bank),
        );
        apps::come_forward();
        stays_in_front("SealedOff comes forward from an app of its own", me);
        apps::focus(work);
        stays_in_front("and hands the front on", a);
        to_a_mac_app(a);
        if std::env::var_os("APPS_TEST_FRONT_ONLY").is_some() {
            println!("PASSED");
            std::process::exit(0);
        }

        // A Space is renamed, hidden behind a lock, and shown again.
        apps::restyle(1, look("key"), "Savings · no internet", "Savings");
        until("a renamed Space's app is renamed in the Dock", || {
            registered(b).contains("Test app – Savings")
        });
        apps::set_hidden(1, true);
        if !quiet::on() {
            until("a paused Space's app leaves the Dock", || {
                registered(b).contains("UIElement")
            });
        }
        apps::set_hidden(1, false);
        until("and comes back under its name", || {
            let r = registered(b);
            in_dock(&r) && r.contains("Test app – Savings")
        });

        // A crash opens the windows again; Force Quit closes them.
        //
        // This signal ends the process as a crash does, but macOS does not tell the user that an
        // app quit unexpectedly.
        // SAFETY: a system call; the number is of a process this test started.
        unsafe { libc::kill(a, libc::SIGUSR1) };
        until("after a crash its windows are in a new process", || {
            pid(0, "testapp").is_some_and(|p| p != a && in_dock(&registered(p)))
        });
        check("the Space heard of no close", !has(Seen::Closed(work)));
        SEEN.lock().unwrap().clear();
        apps::simulate_key(work + 1, 0x01);
        until("which still types", || has(Seen::Key(work + 1, 31, true)));
        // SAFETY: a system call; the number is of a process this test started.
        unsafe { libc::kill(pid(0, "").unwrap(), libc::SIGKILL) };
        until("Force Quit closes its windows", || {
            has(Seen::Closed(work + 2))
        });

        // The user closes one window, and then the Space closes the last one.
        apps::simulate_close(work);
        until("the close button is heard", || has(Seen::Closed(work)));
        std::thread::sleep(Duration::from_millis(2300));
        check(
            "an app with a window left stays",
            pid(0, "testapp").is_some(),
        );
        apps::close(work + 1);
        until("an app with none left leaves the Dock", || {
            pid(0, "testapp").is_none()
        });
        check(
            "a window the Space closed is not the user's close",
            !has(Seen::Closed(work + 1)),
        );

        // A process is ready before its window comes, and ends when none comes.
        apps::prepare(
            0,
            &face("other", "Other test app"),
            look("briefcase"),
            "Work",
        );
        std::thread::sleep(Duration::from_millis(2500));
        let g = pid(0, "other").unwrap_or_else(|| fail("a prepared process waits"));
        println!("     {}", registered(g).trim().replace('\n', " "));
        if !quiet::on() {
            check(
                "a prepared app is not in the Dock yet",
                !registered(g).contains("Foreground"),
            );
        }
        apps::let_go(0, "other");
        until("and goes when no window came", || pid(0, "other").is_none());

        // A Space that stops leaves no process behind that still has its display memory.
        let t = Instant::now();
        apps::remove_memory(1);
        check(
            "a stopped Space's processes are gone at once",
            // SAFETY: a system call; the number is of a process this test started.
            unsafe { libc::kill(b, 0) } != 0 && apps::processes(1).is_empty(),
        );
        println!("     {} ms", t.elapsed().as_millis());
        println!("PASSED");
        std::process::exit(0);
    }

    /// Returns the process in front, as another program sees it. In a quiet run SealedOff's own
    /// record is asked.
    fn front() -> i32 {
        if quiet::on() {
            return windowhost::front();
        }
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("lsappinfo info $(lsappinfo front)")
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        out.split_once("pid = ")
            .and_then(|(_, r)| r.split_whitespace().next()?.parse().ok())
            .unwrap_or(-1)
    }
}
