// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What runs in a Space's network process: the broker, with everything it needs from the engine.
//!
//! How it works: the broker looks names up and connects through [`Asks`], which asks the engine and
//! waits for its answer. A second thread takes the engine's orders. A third reports what the screen
//! shows, four times a second at most.
//!
//! Where it fits: `crates/net-macos` calls [`serve`] once it has no rights left.

use crate::message::{read_answer, read_line, write_line, Ask, Order, Report, MAX_ASK, MAX_ORDER};
use crate::rights::{receive, send};
use crate::Ends;
use sealedoff_netbroker::{Broker, Connector, Counters, Policy, PolicySwitch, Resolver};
use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long an answer may take. A lookup on the Mac gives up sooner.
const ANSWER: Duration = Duration::from_secs(60);
/// How often the screen's list is reported.
const REPORT: Duration = Duration::from_millis(250);

type Answer = (Vec<Ipv4Addr>, Option<OwnedFd>);

/// Asks the engine for names and connections.
#[derive(Clone)]
pub struct Asks {
    to: Arc<UnixDatagram>,
    next: Arc<AtomicU32>,
    waiting: Arc<Mutex<HashMap<u32, SyncSender<Answer>>>>,
}

impl Asks {
    /// Starts reading the engine's answers.
    pub fn new(to: UnixDatagram) -> io::Result<Asks> {
        let a = Asks {
            to: Arc::new(to),
            next: Default::default(),
            waiting: Default::default(),
        };
        let me = a.clone();
        std::thread::Builder::new()
            .name("answers".into())
            .spawn(move || {
                let mut buf = [0; MAX_ASK];
                while let Ok((n @ 1.., mut fds)) = receive(&me.to, &mut buf) {
                    let Some((id, ips)) = read_answer(&buf[..n]) else {
                        continue;
                    };
                    if let Some(w) = me.waiting.lock().unwrap().remove(&id) {
                        let _ = w.send((ips, fds.pop()));
                    }
                }
            })?;
        Ok(a)
    }

    /// Asks, and waits for the answer.
    fn ask(&self, what: &Ask) -> Option<Answer> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = sync_channel(1);
        self.waiting.lock().unwrap().insert(id, tx);
        let got = send(&self.to, &what.bytes(id), None)
            .ok()
            .and_then(|()| rx.recv_timeout(ANSWER).ok());
        self.waiting.lock().unwrap().remove(&id);
        got
    }
}

impl Resolver for Asks {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        self.ask(&Ask::Name(name.to_string()))
            .map_or(Vec::new(), |(ips, _)| ips)
    }
}

impl Connector for Asks {
    fn connect(&self, to: SocketAddrV4) -> io::Result<TcpStream> {
        let what = match sealedoff_netbroker::is_git(to) {
            true => Ask::Git,
            false => Ask::Connect(to),
        };
        match self.ask(&what) {
            Some((_, Some(fd))) => Ok(TcpStream::from(fd)),
            _ => Err(io::ErrorKind::ConnectionRefused.into()),
        }
    }
}

/// Carries out the engine's orders until there are no more.
fn follow(mut line: UnixStream, switch: &PolicySwitch) {
    while let Ok(order) = read_line::<Order>(&mut line, MAX_ORDER) {
        // An order that can't be read comes from no engine of this version.
        let Some(order) = order else { return };
        if let Some(r) = order.rules {
            switch.rules(r);
        }
        if let Some(on) = order.git {
            switch.git(on);
        }
        for id in order.close {
            switch.close(id);
        }
    }
}

/// Reports the counters until the engine is gone.
fn report(mut line: UnixStream, c: &Counters) {
    let mut last = Report::default();
    loop {
        std::thread::sleep(REPORT);
        let n = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
        let now = Report {
            up: n(&c.up),
            down: n(&c.down),
            open: n(&c.open),
            refused: n(&c.refused),
            opened: n(&c.opened),
            names: n(&c.names),
            recent: c.recent_refused.lock().unwrap().iter().cloned().collect(),
            flows: c.flows.lock().unwrap().iter().map(Into::into).collect(),
        };
        if now != last {
            if write_line(&mut line, &now).is_err() {
                return;
            }
            last = now;
        }
    }
}

/// Serves a Space's network over the three sockets, until the engine closes one of them.
pub fn serve(ends: Ends) -> io::Result<()> {
    let frames = UnixStream::from(ends.frames);
    let asks = Asks::new(UnixDatagram::from(ends.asks))?;
    let mut line = UnixStream::from(ends.line);
    // Nothing is served before the rules are known.
    let first = read_line::<Order>(&mut line, MAX_ORDER)?;
    let Some((rules, git)) = first.and_then(|o| Some((o.rules?, o.git))) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let mut b = Broker::new(
        Policy::Direct,
        Box::new(asks.clone()),
        Arc::new(asks.clone()),
    );
    b.set_rules(rules);
    b.git_by_connector(git == Some(true));
    let counters = Arc::new(Counters::default());
    b.set_counters(counters.clone());
    let (switch, orders) = (b.switch(), line.try_clone()?);
    let stop = frames.try_clone()?;
    std::thread::Builder::new()
        .name("orders".into())
        .spawn(move || {
            follow(orders, &switch);
            // Without the engine there is nothing to serve.
            let _ = stop.shutdown(std::net::Shutdown::Both);
        })?;
    std::thread::Builder::new()
        .name("report".into())
        .spawn(move || report(line, &counters))?;
    b.run_framed(frames)
}
