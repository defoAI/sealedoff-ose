// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the programs inside a running Space: its agent, its compositor and how it handles too
//! little memory.
//!
//! Each check talks to the guest over the same channels as the app, but without the app's own code
//! around them, and prints what it measured.
//!
//! Where it fits:
//! - `main.rs` calls [`ping`], [`windows`], [`memory_check`] and [`guard`] for the commands of
//!   those names.
//! - [`session`] and [`try_probe`] are also used by `network.rs`, `vpn.rs`, `show.rs` and
//!   `sound.rs`.
//! - The programs at the other end are `crates/guest-agent` and `crates/guest-compositor`. The apps
//!   that use up memory are in the agent's `checks.rs`, and only in an image built with `--checks`.

use crate::{Args, Done, Error};
use sealedoff_engine::session::{Session, CONTROL_PORT};
use sealedoff_engine::SpaceManager;
use sealedoff_protocol::{GuestMsg, HostMsg, Probe};
use std::io::{Read, Write};

/// The vsock port on which the compositor in a Space listens.
pub const WINDOWS_PORT: u32 = 1025;

/// Opens a control session with the agent of Space `id`, which must be running.
pub fn session(m: &mut SpaceManager, id: &str) -> Result<Session, Error> {
    Ok(Session::open(m.connect(id, CONTROL_PORT)?, 1)?)
}

/// Has the agent try `probe` from inside its Space. Returns whether the probe found what it should,
/// and what it saw.
pub fn try_probe(s: &mut Session, probe: Probe) -> Result<(bool, String), Error> {
    s.send(&HostMsg::NetProbe { probe })?;
    loop {
        if let GuestMsg::Probed { ok, detail } = s.recv()? {
            return Ok((ok, detail));
        }
    }
}

/// Prints how many bytes a Space says it has room for, and what its home takes on the Mac:
/// `room <space>`.
pub fn room(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?.to_string();
    let began = std::time::Instant::now();
    m.start(&id)?;
    let free = session(m, &id)?.room()?;
    println!("up after {} ms", began.elapsed().as_millis());
    println!("room {free}");
    m.lock(&id)?;
    println!("on the Mac {}", m.volume_bytes(&id));
    Ok(())
}

/// Starts an app that uses up a Space's memory: `memory-check <space> [seconds] [tasks]`.
///
/// The app takes memory without end or, with `tasks`, starts other programs without end. The Space
/// must get more memory, then close the app, and answer all the while.
pub fn memory_check(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?.to_string();
    let secs: u64 = args.word(2).unwrap_or("45").parse()?;
    let app = match args.word(3) {
        Some("tasks") => "dev.sealedoff.tasks-check",
        _ => "dev.sealedoff.memory-check",
    };
    use_up_memory(m, &id, secs, app)?;
    Ok(())
}

/// Opens a Space with services, and waits until each runs or has said why not: `services <space> [--run]
/// [--empty docker|postgres] [--pause] [--cut]`.
///
/// Prints how they are doing and after how long. `--run` then runs the script `projects/check/run.sh` of
/// its home and prints what it said, and `--empty` deletes what a service kept. `--pause` pauses the
/// Space and brings it back, and asks for the services and the script again. At the end the Space is closed as the app closes one or, with `--cut`, stopped as if the power went.
pub fn services(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_protocol::{encode, Decoder, Service, ServiceState};
    use std::time::{Duration, Instant};
    let id = args.space()?.to_string();
    let words = args.rest(2);
    let has = |w: &str| words.iter().any(|x| x == w);
    let empty = words
        .iter()
        .position(|w| w == "--empty")
        .map(|i| match words.get(i + 1).map(String::as_str) {
            Some("docker") => Ok(Service::Docker),
            Some("postgres") => Ok(Service::Postgres),
            _ => Err("--empty docker|postgres"),
        })
        .transpose()?;
    m.start(&id)?;
    let began = Instant::now();
    let mut session = session(m, &id)?;
    let mut events = std::os::unix::net::UnixStream::from(m.connect_fd(&id, CONTROL_PORT)?);
    events.set_read_timeout(Some(Duration::from_millis(200)))?;
    events.write_all(&encode(&HostMsg::HelloAck { session: 2 })?)?;
    events.write_all(&encode(&HostMsg::Watch)?)?;
    let count = m.services_of(&id).len();
    if session.can(sealedoff_protocol::ABILITY_SERVICES)? {
        session.send(&m.services_message(&id))?;
    }
    // Reads what the Space says about them, until `done` or a minute and a half have passed.
    let mut decoder = Decoder::<GuestMsg>::new();
    let mut follow = |m: &mut SpaceManager, done: &dyn Fn(&SpaceManager) -> bool| -> Done {
        let until = Instant::now() + Duration::from_secs(90);
        let mut buf = [0u8; 4096];
        while !done(m) {
            if Instant::now() > until {
                return Err("the services did not get there in time".into());
            }
            match events.read(&mut buf) {
                Ok(0) => return Err("the Space closed the connection".into()),
                Ok(n) => decoder.push(&buf[..n]),
                Err(_) => continue,
            }
            while let Some(msg) = decoder.next_msg()? {
                if let GuestMsg::Services { list } = msg {
                    if m.services_said(&id, list) {
                        println!(
                            "{:5.1} s: {:?}",
                            began.elapsed().as_secs_f64(),
                            m.services(&id)
                        );
                    }
                }
            }
        }
        Ok(())
    };
    let settled = |m: &SpaceManager| {
        let all = m.services(&id);
        all.len() == count && all.iter().all(|s| s.state != ServiceState::Starting)
    };
    follow(m, &settled)?;
    if has("--run") {
        println!("{}", session.run_check_script()?);
    }
    if let Some(service) = empty {
        println!("emptied: {}", session.service_empty(service)?);
        follow(m, &settled)?;
    }
    if has("--pause") {
        // The connections end with the pause, so what follows is asked on new ones.
        drop((session, events));
        crate::pause::aside(m, &id)?;
        crate::pause::back(m, &id)?;
        println!("paused and back");
        return services_after_a_pause(m, &id, has("--run"));
    }
    let asked = Instant::now();
    if !has("--cut") {
        session.send(&HostMsg::Shutdown)?;
        while m.state(&id) == sealedoff_hypervisor::VmState::Running
            && asked.elapsed() < Duration::from_secs(12)
        {
            std::thread::sleep(Duration::from_millis(50));
        }
        let clean = m.state(&id) != sealedoff_hypervisor::VmState::Running;
        m.ended_by_itself(&id, clean);
        println!(
            "closed in {:.1} s, by itself: {clean}",
            asked.elapsed().as_secs_f64()
        );
    }
    m.lock(&id)?;
    Ok(())
}

/// Waits until the services of Space `id` run after a pause, and has the script use them again.
fn services_after_a_pause(m: &mut SpaceManager, id: &str, run: bool) -> Done {
    use sealedoff_protocol::{encode, Decoder, ServiceState};
    use std::time::{Duration, Instant};
    let mut events = std::os::unix::net::UnixStream::from(m.connect_fd(id, CONTROL_PORT)?);
    events.set_read_timeout(Some(Duration::from_secs(20)))?;
    events.write_all(&encode(&HostMsg::HelloAck { session: 3 })?)?;
    events.write_all(&encode(&HostMsg::Watch)?)?;
    let (mut decoder, mut buf) = (Decoder::<GuestMsg>::new(), [0u8; 4096]);
    let began = Instant::now();
    let all = 'said: loop {
        let n = events.read(&mut buf)?;
        if n == 0 {
            return Err("the Space closed the connection".into());
        }
        decoder.push(&buf[..n]);
        while let Some(msg) = decoder.next_msg()? {
            if let GuestMsg::Services { list } = msg {
                break 'said list;
            }
        }
    };
    println!("{} ms: {all:?}", began.elapsed().as_millis());
    if all.is_empty() || all.iter().any(|s| s.state != ServiceState::Running) {
        return Err("a service does not run after the pause".into());
    }
    if run {
        println!("{}", session(m, id)?.run_check_script()?);
    }
    Ok(m.lock(id)?)
}

/// Measures how fast the agent answers: `ping <space> [app]`.
///
/// Prints the time from the start to the first answer and the spread of a thousand pings, then
/// starts `app` (Firefox by default) and locks the Space.
pub fn ping(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?.to_string();
    let started = std::time::Instant::now();
    m.start(&id)?;
    let mut session = session(m, &id)?;
    println!(
        "{id}: {} answered {:.0} ms after start",
        session.agent,
        started.elapsed().as_secs_f64() * 1000.0
    );
    let mut rtts: Vec<f64> = (0..1000)
        .map(|i| session.ping(i).map(|d| d.as_secs_f64() * 1e6))
        .collect::<Result<_, _>>()?;
    rtts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "ping x1000: p50 {:.0} µs, p99 {:.0} µs",
        rtts[500], rtts[990]
    );
    println!(
        "launch: {}",
        session.launch(args.word(2).unwrap_or("org.mozilla.firefox"))?
    );
    m.lock(&id)?;
    Ok(())
}

/// Starts every Space, waits until the Mac locks, sleeps or switches user, and closes the Spaces
/// that ask before they open (SE-4). The others keep running. Prints which closed and which are
/// still open.
#[cfg(target_os = "macos")]
pub fn guard(m: &mut SpaceManager) -> Done {
    use sealedoff_platform_macos::{sleep_may_proceed, watch_locks, LockEvent};
    let ids: Vec<String> = m.spaces().map(|s| s.id.clone()).collect();
    for id in &ids {
        m.start(id)?;
    }
    println!(
        "guarding {} Spaces; lock the screen to close the ones that ask",
        ids.len()
    );
    // A Mac Space may take long to shut down. If the Mac is about to sleep, it is told to hurry.
    let event = watch_locks().recv()?;
    if event == LockEvent::SystemSleep {
        m.sleep_signal().announce();
    }
    let closed = m.close_asking(false);
    // The Mac has waited for this before it sleeps.
    sleep_may_proceed();
    m.sleep_signal().clear();
    let closed = closed?;
    let open: Vec<&String> = ids.iter().filter(|id| m.is_running(id)).collect();
    println!("{event:?}: closed {closed:?}, still open {open:?}");
    Ok(())
}

/// Checks a window from end to end without showing it: `windows <space>`.
///
/// The check app is started through the agent, and the compositor's messages are checked by
/// `crates/window-core`. The first pixels are read from the display memory that the engine shares
/// with the VM. Then a key is sent, and the window must be drawn again.
pub fn windows(m: &mut SpaceManager, args: Args) -> Done {
    use sealedoff_protocol::{encode, Decoder, KeyState};
    use sealedoff_window_core::{Change, Windows};
    let id = args.space()?.to_string();
    m.start(&id)?;
    let mut session = session(m, &id)?;
    let mut events = m.connect(&id, WINDOWS_PORT)?;
    println!("launch: {}", session.launch("dev.sealedoff.probe-client")?);
    let len = m.display(&id).ok_or("no display memory")?.len() as u64;
    let mut windows = Windows::new(len);
    let mut decoder = Decoder::<GuestMsg>::new();
    let mut buf = [0u8; 4096];
    // Reads events until a window has drawn at least `want_frames` frames. Returns that window and
    // its first two pixels.
    let mut wait = |windows: &mut Windows,
                    events: &mut Box<dyn sealedoff_hypervisor::Channel>,
                    want_frames: u64|
     -> Result<(u32, [u8; 8]), Error> {
        loop {
            while let Some(msg) = decoder.next_msg()? {
                match windows.apply(&msg)? {
                    Some(Change::Opened(w)) => {
                        let win = windows.get(w).unwrap();
                        println!(
                            "window {w} opened: {}x{} \"{}\"",
                            win.width, win.height, win.title
                        );
                    }
                    Some(Change::Damaged(w)) if windows.get(w).unwrap().frames >= want_frames => {
                        let (at, _) = windows.get(w).unwrap().frame();
                        let px = m.display(&id).unwrap().read(at as usize).unwrap();
                        return Ok((w, px));
                    }
                    _ => {}
                }
            }
            let n = events.read(&mut buf)?;
            if n == 0 {
                return Err("the compositor closed the channel".into());
            }
            decoder.push(&buf[..n]);
        }
    };
    // The check app counts keys in its first pixel. The count is printed before and after a key.
    let (w, px) = wait(&mut windows, &mut events, 1)?;
    println!(
        "first frame: key count {} (pixel 0), colour {:02x?} (pixel 1)",
        u32::from_le_bytes(px[..4].try_into()?),
        &px[4..]
    );
    // Code 30 is the letter A on a Linux keyboard.
    let t = std::time::Instant::now();
    events.write_all(&encode(&HostMsg::Key {
        window: w,
        code: 30,
        state: KeyState::Pressed,
    })?)?;
    let (_, px) = wait(&mut windows, &mut events, 2)?;
    println!(
        "after one key ({:.2} ms): key count {}",
        t.elapsed().as_secs_f64() * 1e3,
        u32::from_le_bytes(px[..4].try_into()?)
    );
    events.write_all(&encode(&HostMsg::Key {
        window: w,
        code: 30,
        state: KeyState::Released,
    })?)?;
    m.lock(&id)?;
    Ok(())
}

/// Starts `app`, which uses up memory, in Space `id`, and watches the Space for `secs` seconds.
///
/// Prints how much memory the VM's process takes on the Mac at rest, each report from the Space,
/// each change of its size, and the longest time the agent took to answer.
fn use_up_memory(m: &mut SpaceManager, id: &str, secs: u64, app: &str) -> Done {
    use sealedoff_protocol::{encode, Decoder};
    use std::time::{Duration, Instant};
    m.start(id)?;
    let t0 = Instant::now();
    // One session starts the app and pings. A second connection receives the agent's reports about
    // memory; it stops waiting after 200 ms so that the pings go on.
    let mut session = session(m, id)?;
    let events = std::os::unix::net::UnixStream::from(m.connect_fd(id, CONTROL_PORT)?);
    events.set_read_timeout(Some(Duration::from_millis(200)))?;
    let (mut reader, mut writer) = (events.try_clone()?, events);
    writer.write_all(&encode(&HostMsg::HelloAck { session: 2 })?)?;
    writer.write_all(&encode(&HostMsg::Watch)?)?;
    // The memory of the VM's process on the Mac, in MB.
    let resident = |m: &SpaceManager| {
        m.monitor().sample();
        m.monitor()
            .snapshot()
            .iter()
            .find(|v| v.subject == id)
            .and_then(|v| v.history.last())
            .map_or(0, |s| s.memory >> 20)
    };
    let mut decoder = Decoder::<GuestMsg>::new();
    let mut buf = [0u8; 4096];
    let (mut worst, mut seq) = (Duration::ZERO, 0);
    let mut hog = false;
    let (mut told, mut most_used) = (None, 0);
    let mut last = (0, 0);
    while t0.elapsed() < Duration::from_secs(secs) {
        // The app starts after five seconds, so that the Space is seen at rest first.
        if !hog && t0.elapsed() > Duration::from_secs(5) {
            println!("at rest: {} MB on the Mac", resident(m));
            println!("{}", session.launch(app)?);
            hog = true;
        }
        match reader.read(&mut buf) {
            Ok(0) => return Err("the Space closed the connection".into()),
            Ok(n) => decoder.push(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e.into()),
        }
        while let Some(msg) = decoder.next_msg()? {
            let at = t0.elapsed().as_secs_f64();
            match msg {
                // The engine decides whether the Space gets more, and the agent is told of a new
                // size.
                GuestMsg::Memory {
                    total_mb,
                    available_mb,
                } => {
                    m.memory_said(id, total_mb.into(), available_mb.into());
                    let (size, used) = (m.hold(id), total_mb - available_mb);
                    if size != told {
                        if let Some(mb) = size {
                            println!("{at:6.1} s: held to {mb} MB, was {told:?}");
                            writer.write_all(&encode(&HostMsg::MemorySize { mb: mb as u32 })?)?;
                        }
                        told = size;
                    }
                    most_used = most_used.max(used);
                    if (total_mb, available_mb) != last {
                        println!(
                            "{at:6.1} s: has {total_mb} MB, {available_mb} left; {} MB on the Mac",
                            resident(m)
                        );
                        last = (total_mb, available_mb);
                    }
                }
                // The Space ran out of memory and closed a program, which the engine takes note of.
                GuestMsg::MemoryClosed { name } => {
                    m.memory_closed(id, &name);
                    println!(
                        "{at:6.1} s: closed {name:?}: {:?}",
                        m.size_view(id).and_then(|v| v.trouble)
                    );
                }
                _ => {}
            }
        }
        // Every round, the agent must still answer.
        seq += 1;
        worst = worst.max(session.ping(seq)?);
    }
    println!(
        "answered {seq} times, the slowest in {:.0} ms; {} MB on the Mac",
        worst.as_secs_f64() * 1e3,
        resident(m)
    );
    m.lock(id)?;
    Ok(())
}
