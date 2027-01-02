// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs `pause` and `pause-check`, which try pausing on a real Space.
//!
//! `pause-check <space> [rounds] [app]` pauses the Space and brings it back `rounds` times, and
//! prints how long each step took. It fails if anything did not come back as it was.
//!
//! How it works:
//! 1. The check app is opened. It shows how many keys it was given, as the colour of its window.
//! 2. A text that nobody else knows is pasted into the Space, so that it is in the Space's memory.
//!    While the Space is paused, that text is looked for in every file of the state folder.
//! 3. After each resume the window has to be the same, with the same number of keys. With another
//!    app given in `app`, only the window is compared.
//! 4. At the end the Space is stopped and started once more.
//!
//! Where it fits:
//! - `main.rs` calls [`pause`] and [`check`].
//! - `desktop.rs` tries the same through the app's own session, with `--pauses`.

use crate::{Args, Done, Error};
use sealedoff_engine::pause::Resumed;
use sealedoff_engine::session::Session;
use sealedoff_engine::SpaceManager;
use sealedoff_hypervisor::Channel;
use sealedoff_protocol::{encode, Decoder, GuestMsg, HostMsg, KeyState};
use sealedoff_window_core::{Change, Windows};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

/// The kind of text that is pasted.
const TEXT: &str = "text/plain;charset=utf-8";

/// The connection to the compositor in a Space, in place of the app's windows.
struct Screen {
    /// The channel to the compositor.
    events: Box<dyn Channel>,
    /// The windows it has announced.
    windows: Windows,
    /// Puts the messages together from what was read.
    decoder: Decoder<GuestMsg>,
}

impl Screen {
    /// Connects to the compositor of Space `id`.
    fn open(m: &mut SpaceManager, id: &str) -> Result<Self, Error> {
        let len = m.display(id).ok_or("no display memory")?.len() as u64;
        Ok(Screen {
            events: m.connect(id, 1025)?,
            windows: Windows::new(len),
            decoder: Decoder::new(),
        })
    }

    /// Waits until a window is drawn, and returns its number, its title and its first pixel.
    fn drawn(&mut self, m: &SpaceManager, id: &str) -> Result<(u32, String, u32), Error> {
        let mut buf = [0u8; 4096];
        loop {
            while let Some(msg) = self.decoder.next_msg()? {
                if let Some(Change::Damaged(w)) = self.windows.apply(&msg)? {
                    let win = self.windows.get(w).ok_or("no such window")?;
                    let (at, _) = win.frame();
                    let at = at as usize;
                    let px = m
                        .display(id)
                        .and_then(|d| d.read(at))
                        .ok_or("no picture there")?;
                    return Ok((w, win.title.clone(), u32::from_le_bytes(px)));
                }
            }
            match self.events.read(&mut buf)? {
                0 => return Err("the compositor closed the channel".into()),
                n => self.decoder.push(&buf[..n]),
            }
        }
    }

    /// Pastes `text` into the Space.
    fn paste(&mut self, text: &str) -> Result<(), Error> {
        let set = HostMsg::ClipboardSet {
            request: 1,
            mime_types: vec![TEXT.into()],
            data: text.into(),
            last: true,
        };
        Ok(self.events.write_all(&encode(&set)?)?)
    }

    /// Presses and releases a key in `window`.
    fn key(&mut self, window: u32) -> Result<(), Error> {
        for state in [KeyState::Pressed, KeyState::Released] {
            let key = HostMsg::Key {
                window,
                code: 30,
                state,
            };
            self.events.write_all(&encode(&key)?)?;
        }
        Ok(())
    }
}

/// Returns whether `mark` is anywhere in the files under `dir`, and how many bytes were read.
fn anywhere(dir: &Path, mark: &[u8]) -> Result<(bool, u64), Error> {
    let (mut found, mut seen) = (false, 0);
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let kind = e.file_type()?;
        if kind.is_dir() {
            let (f, n) = anywhere(&e.path(), mark)?;
            found |= f;
            seen += n;
        } else if kind.is_file() {
            let mut file = std::fs::File::open(e.path())?;
            // The end of each piece is kept in front of the next, so that a mark across two pieces
            // is found too.
            let mut buf = vec![0u8; 4 << 20];
            let mut kept = 0;
            loop {
                let n = file.read(&mut buf[kept..])?;
                if n == 0 {
                    break;
                }
                seen += n as u64;
                let all = kept + n;
                // Most of a disk's file is empty, and is skipped.
                found |= buf[..all].iter().any(|b| *b != 0)
                    && buf[..all].windows(mark.len()).any(|w| w == mark);
                kept = all.min(mark.len() - 1);
                buf.copy_within(all - kept..all, 0);
            }
        }
    }
    Ok((found, seen))
}

/// Runs `pause <space>`: starts the Space and pauses it. The next `start` resumes it.
pub fn pause(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?;
    m.start(id)?;
    aside(m, id)
}

/// Pauses Space `id`, which runs, as the app does.
pub fn aside(m: &mut SpaceManager, id: &str) -> Done {
    Session::open(m.connect(id, 1024)?, 1)?.write_out()?;
    Ok(m.pause(id)?)
}

/// Brings the paused Space `id` back. Starting fresh is an error.
pub fn back(m: &mut SpaceManager, id: &str) -> Done {
    m.resume_in_steps();
    m.start(id)?;
    let done = m.take_resume(id).ok_or("nothing to resume")?.run();
    if !matches!(m.resume_end(done)?, Resumed::AsItWas(_)) {
        return Err("it started fresh".into());
    }
    Session::open(m.connect(id, 1024)?, 1)?.set_clock()?;
    Ok(())
}

/// Runs `pause-check`, for the engine `m` whose state is in the folder `dir`.
pub fn check(m: &mut SpaceManager, dir: &Path, args: Args) -> Done {
    let id = args.space()?;
    let rounds: u32 = args.word(2).unwrap_or("3").parse()?;
    let app = args.word(3);
    // A text that nobody else knows, so it can only be found where the Space's memory went.
    let mark = format!(
        "mark-{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH.elapsed()?.as_nanos()
    );
    let counts = app.is_none();
    let app = app.unwrap_or("dev.sealedoff.probe-client");
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
    m.start(id)?;
    let mut session = Session::open(m.connect(id, 1024)?, 1)?;
    let mut screen = Screen::open(m, id)?;
    println!("launch: {}", session.launch(app)?);
    let (window, title, _) = screen.drawn(m, id)?;
    println!("window {window} {title:?}");
    // The Space takes in the text before the next key, because both come in order.
    screen.paste(&mark)?;
    let mut keys = 0;
    let (mut pauses, mut resumes) = (Vec::new(), Vec::new());
    for round in 1..=rounds {
        if counts {
            screen.key(window)?;
            keys += 1;
            while screen.drawn(m, id)?.2 != keys {}
        } else {
            std::thread::sleep(Duration::from_secs(3));
        }
        // Pause it, as the app does.
        let t = Instant::now();
        session.write_out()?;
        let wrote = ms(t);
        drop((session, screen));
        let job = m.pause_begin(id, serde_json::Value::Null)?;
        let done = job.run();
        m.pause_end(done)?;
        let paused = ms(t);
        let bytes = m.paused(id).ok_or("not paused")?.bytes;
        // Look for the text in all files, once.
        if round == 1 {
            let (found, seen) = anywhere(dir, mark.as_bytes())?;
            if found {
                return Err("what the Space held in its memory is readable in the state".into());
            }
            println!(
                "a text in its memory: in none of {} MB of files",
                seen >> 20
            );
        }
        // Bring it back.
        let t = Instant::now();
        m.resume_in_steps();
        m.start(id)?;
        let done = m.take_resume(id).ok_or("nothing to resume")?.run();
        let how = m.resume_end(done)?;
        if !matches!(how, Resumed::AsItWas(_)) {
            return Err(format!("round {round}: started fresh").into());
        }
        let back = ms(t);
        // The Space answers again, and its window is what it was.
        session = Session::open(m.connect(id, 1024)?, 1)?;
        session.set_clock()?;
        let rtt = session.ping(u64::from(round))?;
        screen = Screen::open(m, id)?;
        let (w, title_now, px) = screen.drawn(m, id)?;
        let seen = ms(t);
        if w != window || title_now.is_empty() || (counts && px != keys) {
            return Err(format!(
                "round {round}: window {w} {title_now:?} says {px}, not {window} {title:?} {keys}"
            )
            .into());
        }
        println!(
            "{round}: written out {wrote:.0} ms, paused {paused:.0} ms, {} MB on the disk; back {back:.0} ms, its window {seen:.0} ms, ping {} µs",
            bytes >> 20,
            rtt.as_micros()
        );
        pauses.push(paused);
        resumes.push(seen);
    }
    for (what, all) in [("pause", &mut pauses), ("resume", &mut resumes)] {
        all.sort_by(f64::total_cmp);
        if let (Some(least), Some(most)) = (all.first(), all.last()) {
            println!(
                "{what}: {} times, {least:.0} to {most:.0} ms, half of them within {:.0} ms",
                all.len(),
                all[all.len() / 2]
            );
        }
    }
    drop((session, screen));
    let t = Instant::now();
    m.lock(id)?;
    println!("stopped in {:.0} ms", ms(t));
    // The home opens again, and what was written is there.
    m.start(id)?;
    let mut session = Session::open(m.connect(id, 1024)?, 1)?;
    session.ping(0)?;
    println!("starts again");
    drop(session);
    m.lock(id)?;
    Ok(())
}
