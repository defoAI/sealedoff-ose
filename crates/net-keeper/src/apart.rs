// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts a Space's network process and holds it.
//!
//! How it works: [`Apart::start`] makes the three sockets, hands one end of each to a [`Host`], and
//! starts three threads: one answers the process, one writes the engine's orders, one reads its
//! reports. If the process stops reading its orders, grows too large or ends, everything of it is
//! ended, and the frames' socket closes. The owner sees that and starts another.
//!
//! Where it fits: `crates/engine/src/net.rs` owns one for each Space without appliances.

use crate::keeper::Keeper;
use crate::message::{read_line, write_line, Order, Report, MAX_REPORT};
use sealedoff_firewall::Rules;
use sealedoff_netbroker::{Counters, Serve};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the process may take to read an order.
const READS: Duration = Duration::from_secs(5);
/// How often connections that have ended are let go of, and the process's size is looked at.
const ROUND: Duration = Duration::from_secs(1);
/// The most memory the process may use. With 256 connections its buffers take about 100 MB.
const MOST_MEMORY: u64 = 512 << 20;

/// The process's ends of the three sockets.
pub struct Ends {
    pub frames: OwnedFd,
    pub asks: OwnedFd,
    pub line: OwnedFd,
}

/// A process that was started. Dropping it ends the process.
pub trait Process: Send {
    /// Returns how much memory it uses, in bytes, if that is known.
    fn memory(&self) -> Option<u64> {
        None
    }
}

/// Starts network processes.
pub trait Host: Send + Sync {
    fn start(&self, ends: Ends) -> io::Result<Box<dyn Process>>;
}

/// The program that ships with the engine.
pub struct Program {
    pub path: PathBuf,
    /// Returns how much memory a process uses.
    pub memory: fn(u32) -> Option<u64>,
}

/// A running [`Program`].
struct Runs(Child, fn(u32) -> Option<u64>);

impl Host for Program {
    fn start(&self, ends: Ends) -> io::Result<Box<dyn Process>> {
        // The sockets take the places of its input, output and errors, so it has nothing else. The
        // rules come over one of them: other people on the Mac can read a program's arguments.
        let child = Command::new(&self.path)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(ends.frames))
            .stdout(Stdio::from(ends.asks))
            .stderr(Stdio::from(ends.line))
            .spawn()?;
        Ok(Box::new(Runs(child, self.memory)))
    }
}

impl Process for Runs {
    fn memory(&self) -> Option<u64> {
        (self.1)(self.0.id())
    }
}

impl Drop for Runs {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs the process's side in a thread, for tests that have no program.
#[cfg(any(test, feature = "test-hooks"))]
pub struct InThread;

#[cfg(any(test, feature = "test-hooks"))]
impl Host for InThread {
    fn start(&self, ends: Ends) -> io::Result<Box<dyn Process>> {
        struct Thread;
        impl Process for Thread {}
        std::thread::spawn(move || crate::serve(ends));
        Ok(Box::new(Thread))
    }
}

/// A Space's network process, with the engine's side of it. Dropping it ends both.
pub struct Apart {
    keeper: Arc<Keeper>,
    orders: Sender<Order>,
    /// Ends of the sockets, for closing them.
    ends: Arc<Closes>,
    /// Shared with the thread that looks at its size.
    _process: Arc<Mutex<Option<Box<dyn Process>>>>,
}

/// Closes all that joins the engine to a process, once.
struct Closes {
    keeper: Arc<Keeper>,
    frames: UnixStream,
    asks: UnixDatagram,
    line: UnixStream,
}

impl Closes {
    fn close(&self) {
        use std::net::Shutdown::Both;
        self.keeper.end();
        let _ = self.asks.shutdown(Both);
        let _ = self.line.shutdown(Both);
        let _ = self.frames.shutdown(Both);
    }
}

impl Apart {
    /// Starts a process under `keeper`, which has the rules `rules`. Returns it, and the socket for
    /// the Space's frames. What it reports goes into `counters`, added to what is there.
    pub fn start(
        host: &dyn Host,
        keeper: Arc<Keeper>,
        rules: Rules,
        git: Option<Serve>,
        counters: Arc<Counters>,
    ) -> io::Result<(Apart, UnixStream)> {
        let (frames, f) = UnixStream::pair()?;
        let (asks, a) = UnixDatagram::pair()?;
        let (line, l) = UnixStream::pair()?;
        for s in [&asks, &a] {
            roomy(s)?;
        }
        line.set_write_timeout(Some(READS))?;
        let process = host.start(Ends {
            frames: f.into(),
            asks: a.into(),
            line: l.into(),
        })?;
        let process = Arc::new(Mutex::new(Some(process)));
        let ends = Arc::new(Closes {
            keeper: keeper.clone(),
            frames: frames.try_clone()?,
            asks: asks.try_clone()?,
            line: line.try_clone()?,
        });
        let (orders, waiting) = channel::<Order>();
        let _ = orders.send(Order {
            rules: Some(rules),
            git: Some(git.is_some()),
            close: Vec::new(),
        });
        keeper.set_git(git);
        let apart = Apart {
            keeper: keeper.clone(),
            orders,
            ends: ends.clone(),
            _process: process.clone(),
        };

        let (k, e) = (keeper.clone(), ends.clone());
        thread("net asks", move || {
            k.answer_all(asks);
            e.close();
        })?;
        let (k, e, mut reports) = (keeper.clone(), ends.clone(), line.try_clone()?);
        thread("net report", move || {
            let before = now(&counters);
            while let Ok(r) = read_line::<Report>(&mut reports, MAX_REPORT) {
                if let Some(r) = r {
                    k.shown(r, &before, &counters);
                }
            }
            e.close();
        })?;
        let mut line = line;
        thread("net orders", move || {
            loop {
                match waiting.recv_timeout(ROUND) {
                    Ok(o) if write_line(&mut line, &o).is_err() => break,
                    Ok(_) => {}
                    Err(RecvTimeoutError::Timeout) => {
                        keeper.sweep();
                        let p = process.lock().unwrap_or_else(|e| e.into_inner());
                        let size = p.as_ref().and_then(|p| p.memory());
                        if size.is_some_and(|n| n > MOST_MEMORY) {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            ends.close();
        })?;
        Ok((apart, frames))
    }

    /// Sets the rules: here at once, and then in the process.
    pub fn set_rules(&self, rules: Rules) {
        self.keeper.set_rules(rules.clone());
        self.order(Order {
            rules: Some(rules),
            ..Order::default()
        });
    }

    /// Lets `serve` take the Space's connections to Git from now on, or nobody.
    pub fn set_git(&self, serve: Option<Serve>) {
        let git = Some(serve.is_some());
        self.keeper.set_git(serve);
        self.order(Order {
            git,
            ..Order::default()
        });
    }

    /// Resets the connection that the list on the screen calls `id`.
    pub fn close(&self, id: u64) {
        self.order(Order {
            close: vec![id],
            ..Order::default()
        });
    }

    /// If the thread that writes has ended, so has the process, and the next one gets the rules.
    fn order(&self, o: Order) {
        let _ = self.orders.send(o);
    }
}

impl Drop for Apart {
    fn drop(&mut self) {
        self.ends.close();
        let p = self
            ._process
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(p);
    }
}

/// Starts a thread with this name.
fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map(|_| ())
}

/// Returns what `c` has counted so far.
fn now(c: &Counters) -> Report {
    Report {
        up: c.up.load(Ordering::Relaxed),
        down: c.down.load(Ordering::Relaxed),
        refused: c.refused.load(Ordering::Relaxed),
        opened: c.opened.load(Ordering::Relaxed),
        names: c.names.load(Ordering::Relaxed),
        ..Report::default()
    }
}

/// Gives a socket room for all questions that can be open. macOS has room for a few by default.
pub(crate) fn roomy(s: &UnixDatagram) -> io::Result<()> {
    let n: libc::c_int = 256 << 10;
    for option in [libc::SO_RCVBUF, libc::SO_SNDBUF] {
        // SAFETY: an open socket, and a number passed with its own length.
        let rc = unsafe {
            libc::setsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                option,
                (&raw const n).cast(),
                std::mem::size_of_val(&n) as libc::socklen_t,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
