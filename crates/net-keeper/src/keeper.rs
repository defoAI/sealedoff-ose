// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The engine's side of a Space's network process: decides, connects, and cuts.
//!
//! The process has the same rules, so that a website which is stopped looks to the Space as if it
//! did not exist. What counts is the decision here. The process may ask for anything, in any order
//! and as often as it likes.
//!
//! How it works:
//! - A name is looked up only if a rule could let the Space reach it. The addresses that come back
//!   are remembered with it for [`NAME_LASTS`].
//! - A connection is judged before it is made and again when it is there, in one step with being
//!   noted down. So a rule that changes meanwhile either stops it or finds it and cuts it.
//! - The engine keeps a second handle on each connection. New rules cut what they no longer allow
//!   through it, whether the process helps or not. A connection that has ended is let go of.
//! - A Space has a limited number of connections and open questions, and all Spaces together too.
//!
//! Where it fits: `apart.rs` starts it with its process.

use crate::message::{answer, Ask, Report, MAX_ADDRESSES, MAX_ASK};
use crate::rights::{receive, send};
use sealedoff_firewall::{lets_out, Reach, Rules};
use sealedoff_netbroker::{
    clean_host_name, is_benchmark_range, is_forbidden, may_ask, Connector, Counters, FlowView,
    Recent, Resolver, Serve, GATEWAY, GIT_PORT, MAX_CLOSED, MAX_CONNECTING, MAX_FLOWS,
    MAX_FLOWS_TOTAL, MAX_GIT, MAX_NAMES_PER_ADDRESS, MAX_REMEMBERED_NAMES, RECENT_REFUSED,
};
use std::collections::VecDeque;
use std::net::{Ipv4Addr, Shutdown, SocketAddrV4, TcpStream};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long an address belongs to a name after it was last given for it. An address can pass to
/// somebody else, and what was allowed for the name must not hold for them for ever.
pub const NAME_LASTS: Duration = Duration::from_secs(6 * 3600);

/// The most questions of one Space that are being answered. Each uses a thread.
const MAX_ASKS: usize = MAX_CONNECTING + 8;

/// How many connections all Spaces have.
static TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Looks names up for the engine.
pub type Names = Arc<dyn Resolver + Send + Sync>;
/// Makes connections for the engine.
pub type Reaches = Arc<dyn Connector + Send + Sync>;

/// What is known about an address.
#[derive(Default)]
struct Known {
    /// The names it was given for, and when; the last one at the end.
    names: Vec<(String, Instant)>,
    /// Whether it is a made-up address of a proxy app on the Mac, which leads to a website.
    proxy: bool,
}

/// A connection that the process was given.
struct Given {
    to: SocketAddrV4,
    /// The names it is judged by. They stay with it, whatever is forgotten elsewhere.
    names: Vec<String>,
    /// The engine's handle on it. For Git it is one end of a pair of sockets.
    end: TcpStream,
    git: bool,
}

impl Given {
    /// Ends the connection for everybody who holds it.
    fn cut(&self) {
        let _ = self.end.shutdown(Shutdown::Both);
    }

    /// Returns whether both directions have ended: nothing can be sent any more, and nothing is left
    /// to read. `poll` doesn't tell this from one direction that has ended.
    fn is_over(&self) -> bool {
        let fd = self.end.as_raw_fd();
        let mut one = 0u8;
        // SAFETY: an open socket. Nothing is sent, and one byte is looked at but not taken.
        let (sent, read) = unsafe {
            let at = (&raw mut one).cast();
            (
                libc::send(fd, at, 0, libc::MSG_DONTWAIT),
                libc::recv(fd, at, 1, libc::MSG_PEEK | libc::MSG_DONTWAIT),
            )
        };
        let waits = std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock;
        sent < 0 && (read == 0 || (read < 0 && !waits))
    }
}

impl Drop for Given {
    fn drop(&mut self) {
        TOTAL.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What the decisions are made from. All of it is behind one lock.
struct State {
    rules: Rules,
    known: Recent<Known>,
    given: Vec<Given>,
    git: Option<Serve>,
    /// Where connections went lately, for checking what the process reports.
    lately: VecDeque<SocketAddrV4>,
    ended: bool,
}

/// Decides for one Space.
pub struct Keeper {
    state: Mutex<State>,
    resolver: Names,
    connector: Reaches,
    /// Tells whether an address is the Mac's own or near it.
    near: fn(Ipv4Addr) -> bool,
    asks: AtomicUsize,
    /// Turns false when the process ends, which gives up the connections that are being made.
    wanted: AtomicBool,
}

impl Keeper {
    /// Makes the engine's side for a Space with these rules.
    pub fn new(
        rules: Rules,
        resolver: Names,
        connector: Reaches,
        near: fn(Ipv4Addr) -> bool,
    ) -> Arc<Keeper> {
        Arc::new(Keeper {
            state: Mutex::new(State {
                rules,
                known: Recent::new(MAX_REMEMBERED_NAMES),
                given: Vec::new(),
                git: None,
                lately: VecDeque::new(),
                ended: false,
            }),
            resolver,
            connector,
            near,
            asks: AtomicUsize::new(0),
            wanted: AtomicBool::new(true),
        })
    }

    /// Returns the state. A panic elsewhere while it was held doesn't leave the Space without its
    /// rules.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sets the rules, and cuts every connection that they don't allow.
    pub fn set_rules(&self, rules: Rules) {
        let mut s = self.state();
        s.rules = rules;
        let State { given, rules, .. } = &mut *s;
        given.retain(|g| {
            let stays = match g.git {
                true => rules.reach != Reach::Nothing,
                false => lets_out(rules, &g.names, *g.to.ip(), g.to.port()),
            };
            if !stays {
                g.cut();
            }
            stays
        });
    }

    /// Lets `serve` take the connections to Git, or nobody. Those that are open end.
    pub fn set_git(&self, serve: Option<Serve>) {
        let mut s = self.state();
        s.git = serve;
        s.given.retain(|g| {
            if g.git {
                g.cut();
            }
            !g.git
        });
    }

    /// Ends every connection. Nothing is allowed from now on.
    pub fn end(&self) {
        self.wanted.store(false, Ordering::SeqCst);
        let mut s = self.state();
        s.ended = true;
        s.git = None;
        for g in s.given.drain(..) {
            g.cut();
        }
    }

    /// Lets go of the connections that have ended.
    pub fn sweep(&self) {
        self.state().given.retain(|g| !g.is_over());
    }

    /// Returns how many connections the Space has.
    pub fn open(&self) -> usize {
        self.state().given.len()
    }

    /// Answers the process until it is gone.
    pub(crate) fn answer_all(self: &Arc<Self>, asks: UnixDatagram) {
        let asks = Arc::new(asks);
        let mut buf = [0; MAX_ASK];
        // The process has no reason to send a descriptor. Any that comes is closed at once.
        while let Ok((n, _)) = receive(&asks, &mut buf) {
            if n == 0 {
                break;
            }
            let (id, ask) = match Ask::read(&buf[..n]) {
                Some((id, Some(ask))) => (id, ask),
                // No question, so it takes no place from one.
                Some((id, None)) => {
                    if send(&asks, &answer(id, &[]), None).is_err() {
                        break;
                    }
                    continue;
                }
                None => continue,
            };
            let busy = self.asks.fetch_add(1, Ordering::SeqCst) >= MAX_ASKS;
            let (me, to) = (self.clone(), asks.clone());
            let work = move || {
                me.answer_one(&to, id, ask);
                me.asks.fetch_sub(1, Ordering::SeqCst);
            };
            let started = !busy
                && std::thread::Builder::new()
                    .name("so-ask".into())
                    .stack_size(256 * 1024)
                    .spawn(work)
                    .is_ok();
            if !started {
                self.asks.fetch_sub(1, Ordering::SeqCst);
                if send(&asks, &answer(id, &[]), None).is_err() {
                    break;
                }
            }
        }
        self.end();
    }

    /// Answers one question. What is not allowed gets an empty answer, as what doesn't exist does.
    fn answer_one(&self, to: &UnixDatagram, id: u32, ask: Ask) {
        let (ips, fd) = match ask {
            Ask::Name(n) => (self.look_up(&n), None),
            Ask::Connect(d) => (Vec::new(), self.connect(d)),
            Ask::Git => (Vec::new(), self.git()),
        };
        // If the process doesn't read, its connection closes here and is swept.
        if send(to, &answer(id, &ips), fd.as_ref().map(|f| f.as_fd())).is_err() {
            if let Some(fd) = fd {
                let _ = TcpStream::from(fd).shutdown(Shutdown::Both);
            }
        }
    }

    /// Looks `name` up if the rules let the Space reach it. Addresses on the local network and of the
    /// Mac are left out.
    fn look_up(&self, name: &str) -> Vec<Ipv4Addr> {
        if !may_ask(name) || !self.state().rules.may_look_up(name) {
            return Vec::new();
        }
        let mut ips = self.resolver.resolve_a(name);
        ips.retain(|ip| !(self.near)(*ip) && (!is_forbidden(*ip) || is_benchmark_range(*ip)));
        ips.truncate(MAX_ADDRESSES);
        let mut s = self.state();
        if s.ended || !s.rules.may_look_up(name) {
            return Vec::new();
        }
        for ip in &ips {
            let k = s.known.answered(*ip);
            k.proxy |= is_benchmark_range(*ip);
            k.names.retain(|(n, _)| n != name);
            if k.names.len() >= MAX_NAMES_PER_ADDRESS {
                k.names.remove(0);
            }
            k.names.push((name.to_string(), Instant::now()));
        }
        ips
    }

    /// Connects to `to` if the rules allow it.
    fn connect(&self, to: SocketAddrV4) -> Option<OwnedFd> {
        let names = {
            let s = self.state();
            let known = s.known.get(to.ip());
            let proxy = known.is_some_and(|k| k.proxy);
            if s.ended || (self.near)(*to.ip()) || (is_forbidden(*to.ip()) && !proxy) {
                return None;
            }
            let names: Vec<String> = known
                .into_iter()
                .flat_map(|k| &k.names)
                .filter(|(_, at)| at.elapsed() < NAME_LASTS)
                .map(|(n, _)| n.clone())
                .collect();
            // A made-up address means nothing without its name.
            if (proxy && names.is_empty()) || !lets_out(&s.rules, &names, *to.ip(), to.port()) {
                return None;
            }
            names
        };
        let end = self.connector.connect_while(to, &self.wanted).ok()?;
        self.give(to, names, end, false)
    }

    /// Makes a connection to what serves Git to this Space.
    fn git(&self) -> Option<OwnedFd> {
        let serve = self.state().git.clone()?;
        let (ours, theirs) = UnixStream::pair().ok()?;
        let to = SocketAddrV4::new(GATEWAY, GIT_PORT);
        let end = TcpStream::from(OwnedFd::from(ours));
        let fd = self.give(to, Vec::new(), end, true)?;
        serve(theirs.into());
        Some(fd)
    }

    /// Notes a connection down and returns the process's handle on it, unless the rules have changed
    /// or there are too many. All of that is one step.
    fn give(
        &self,
        to: SocketAddrV4,
        names: Vec<String>,
        end: TcpStream,
        git: bool,
    ) -> Option<OwnedFd> {
        let theirs = end.try_clone().ok()?;
        let mut s = self.state();
        if s.given.len() >= MAX_FLOWS {
            s.given.retain(|g| !g.is_over());
        }
        let allowed = match git {
            true => {
                s.git.is_some()
                    && s.rules.reach != Reach::Nothing
                    && s.given.iter().filter(|g| g.git && !g.is_over()).count() < MAX_GIT
            }
            false => lets_out(&s.rules, &names, *to.ip(), to.port()),
        };
        if s.ended || !allowed || s.given.len() >= MAX_FLOWS {
            return None;
        }
        // From here on `Given` gives the place back.
        if TOTAL.fetch_add(1, Ordering::SeqCst) >= MAX_FLOWS_TOTAL {
            TOTAL.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        s.given.push(Given {
            to,
            names,
            end,
            git,
        });
        s.lately.push_back(to);
        if s.lately.len() > 2 * MAX_FLOWS {
            s.lately.pop_front();
        }
        Some(theirs.into())
    }

    /// Puts what the process reports into `counters`, for the screen. What can't be so is left out: a
    /// connection that the engine never made, and a name that it never looked up for the address.
    /// `before` is what earlier processes of this Space counted.
    pub(crate) fn shown(&self, r: Report, before: &Report, counters: &Counters) {
        let s = self.state();
        let flows = r.flows.into_iter().take(MAX_FLOWS + MAX_CLOSED);
        let flows = flows
            .filter(|f| f.connecting || s.lately.contains(&f.to))
            .map(|f| {
                let known = s.known.get(f.to.ip());
                let given = |n: &String| known.is_some_and(|k| k.names.iter().any(|(k, _)| k == n));
                FlowView {
                    id: f.id,
                    name: f.name.filter(given),
                    dst: f.to,
                    up: f.up,
                    down: f.down,
                    opened: f.opened,
                    connecting: f.connecting,
                    local_port: None,
                    closed: f.closed,
                }
            })
            .collect();
        drop(s);
        *counters.flows.lock().unwrap() = flows;
        let plain = |t: &String| {
            clean_host_name(t).is_some()
                || t.parse::<Ipv4Addr>().is_ok()
                || t.parse::<SocketAddrV4>().is_ok()
        };
        let recent = r.recent.into_iter().filter(plain).take(RECENT_REFUSED);
        *counters.recent_refused.lock().unwrap() = recent.collect();
        for (to, n, b) in [
            (&counters.up, r.up, before.up),
            (&counters.down, r.down, before.down),
            (&counters.refused, r.refused, before.refused),
            (&counters.opened, r.opened, before.opened),
            (&counters.names, r.names, before.names),
            (&counters.open, r.open, 0),
        ] {
            to.store(b.saturating_add(n), Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
#[path = "keeper_tests.rs"]
mod tests;
