// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries the network traffic of every virtual machine (NW-2).
//!
//! A VM's network device is one end of a socket pair, and the engine has the other. Each such
//! *link* has a thread here that receives every Ethernet frame the VM sends and decides where the
//! frame goes. The VM has no other way out, so this is where a Space's rules take hold.
//!
//! How it works: a link's thread sends the VM's frames to one of three places ([`Upstream`]).
//! - **A process of its own**: it reads the Space's frames, and asks the engine for each name and
//!   connection (`shut_in.rs`). This is for a Space without appliances.
//! - **The broker**: the engine's own network stack makes the connections from the Mac. This is for
//!   the last appliance of a chain, which may reach only what its kind needs.
//! - **A chain**: the frames go to the Space's first appliance. On the way they pass a
//!   [filter](sealedoff_netbroker::filter) and the [`Gate`]. ARP always passes. DNS to the gateway
//!   passes unless the gate is closed, and TCP only if it is open, or, while the network is being
//!   checked, if it looks like a probe. Other UDP, ICMP and IPv6 never pass. DHCP is answered here.
//! - **Nothing**: for *No internet*, or while the appliances are not connected yet. Every frame is
//!   dropped except DHCP, so that the VM has its address when a way out appears.
//!
//! The place can change while the VM runs ([`NetHandle::set_upstream`]), so that turning Tor on or
//! the internet off takes effect at once. The DHCP answer is the same everywhere, so the VM keeps
//! its address.
//!
//! Where it fits:
//! - `start.rs`, `macs.rs` and `appliances/chain.rs` start links. The guard in
//!   `appliances/guard.rs` opens and closes the gate.
//! - The broker and the filter are in `crates/netbroker`. `packets.rs` records the frames that pass
//!   here, and `netview.rs` shows the connections.

#![deny(clippy::undocumented_unsafe_blocks)]

use crate::firewall::Rules;
use crate::shut_in::{ShutIn, State};
use sealedoff_netbroker::filter::{arp_answer, classify, Class, PROBE_TARGET};
use sealedoff_netbroker::frames::FramedLink;
use sealedoff_netbroker::{Bell, Broker, Counters, Policy, Ringer, MAX_FRAMES_PER_PASS};
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

/// How long the thread sleeps at most before it looks at everything again. The gate and what the
/// broker waits for don't wake it.
const LONGEST_SLEEP: Duration = Duration::from_millis(200);

/// Where a link's frames go.
pub enum Upstream {
    ShutIn(Box<ShutIn>),
    Broker(Box<Broker>),
    Chain(FramedLink<UnixStream>),
    Nothing,
}

/// What the filter lets through towards a chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Gate {
    /// Everything that the filter allows.
    Open = 0,
    /// The network is being checked: DNS passes, and TCP only from the probe ports to
    /// [`PROBE_TARGET`].
    Probes = 1,
    /// No TCP and no DNS, because a check failed or an appliance is not ready.
    Closed = 2,
}

impl Gate {
    /// Reads a gate from the number it is stored as. An unknown number counts as closed.
    fn from_u8(v: u8) -> Gate {
        match v {
            0 => Gate::Open,
            1 => Gate::Probes,
            _ => Gate::Closed,
        }
    }
}

/// How many frames the filter or the gate dropped, by kind. The leak check reads this before and
/// after its probe, whose packets must show up here.
#[derive(Debug, Default)]
pub struct Dropped {
    pub udp: AtomicU64,
    pub icmp: AtomicU64,
    pub ipv6: AtomicU64,
    pub other: AtomicU64,
    /// TCP and DNS that the gate held back.
    pub gated: AtomicU64,
    /// Everything that was dropped while the link carried nothing (*No internet*).
    pub nothing: AtomicU64,
}

impl Dropped {
    /// Returns how many packets tried to get around the gateway: UDP, ICMP, IPv6 and anything else.
    pub fn around(&self) -> u64 {
        self.udp.load(Ordering::Relaxed)
            + self.icmp.load(Ordering::Relaxed)
            + self.ipv6.load(Ordering::Relaxed)
            + self.other.load(Ordering::Relaxed)
    }
}

/// What the rest of the engine asks of a link's thread.
enum Cmd {
    Upstream(Upstream),
    /// Let the broker of a chain's last appliance reach this from now on.
    Policy(Policy),
    /// Judge by these rules from now on.
    Rules(Box<Rules>),
    /// Start the Space's network process again, if it is not running.
    TryAgain,
    /// Reset the connection with this id.
    Close(u64),
    /// Let this take the Space's connections to Git, or nobody.
    Git(Option<sealedoff_netbroker::Serve>),
}

/// The engine's handle on a running link. Copies of it act on the same link.
#[derive(Clone)]
pub struct NetHandle {
    /// Sends commands to the link's thread.
    cmd: Sender<Cmd>,
    /// Wakes the thread for a command. `None` if there was no room for it; the thread then looks by
    /// itself.
    wake: Option<Ringer>,
    /// How many upstreams and policies were asked for and are not in place yet. The broker looks up
    /// no name meanwhile.
    asked: Arc<AtomicUsize>,
    /// The gate, as a number.
    gate: Arc<AtomicU8>,
    /// Whether the Space is set to *No internet*: nothing goes to or comes from a chain then,
    /// whatever the gate says. This is separate from the gate, which only the guard moves.
    offline: Arc<std::sync::atomic::AtomicBool>,
    /// What the link carried, counted by the broker or, for a chain, by this thread.
    pub counters: Arc<Counters>,
    /// What was dropped.
    pub dropped: Arc<Dropped>,
    /// The packet record of this link, while one is running.
    pub recorder: Arc<std::sync::Mutex<Option<Arc<crate::packets::Recorder>>>>,
    /// Follows what the Space does on this link, for captures and for what was stopped last.
    pub watch: Arc<std::sync::Mutex<crate::capture::Watch>>,
    /// Whether the connection to the chain broke. Nothing leaves any more then, and the guard must
    /// close the gate and show it.
    pub broken: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the Space's network process runs, as a number.
    shut_in: Arc<AtomicU8>,
}

impl NetHandle {
    /// Sends a command to the thread and wakes it.
    fn tell(&self, c: Cmd) {
        let _ = self.cmd.send(c);
        if let Some(w) = &self.wake {
            w.ring();
        }
    }

    /// Sends the frames to `up` from now on.
    pub fn set_upstream(&self, up: Upstream) {
        // A new way out is not broken. If the old one breaks before the new one is in place, that
        // is forgotten when the thread switches over.
        self.broken.store(false, Ordering::SeqCst);
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.tell(Cmd::Upstream(up));
    }

    /// Gives the broker of a chain's last appliance a new policy. Does nothing if the frames go
    /// elsewhere.
    pub fn set_policy(&self, p: Policy) {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.tell(Cmd::Policy(p));
    }

    /// Gives the Space's network process new rules. Does nothing if the frames go to a chain, whose
    /// firewall gets them from the guard.
    pub fn set_rules(&self, rules: Rules) {
        self.tell(Cmd::Rules(Box::new(rules)));
    }

    /// Returns whether the Space's network process runs. For a chain, the guard knows.
    pub fn shut_in(&self) -> State {
        State::of(&self.shut_in)
    }

    /// Starts the Space's network process again now, if it is not running.
    pub fn try_again(&self) {
        self.tell(Cmd::TryAgain);
    }

    /// Resets the connection `id`. Does nothing if the frames go elsewhere.
    pub fn close(&self, id: u64) {
        self.tell(Cmd::Close(id));
    }

    /// Lets `serve` take the Space's connections to Git from now on, or nobody. Does nothing if the frames
    /// go to a chain: with Tor, a VPN or Pi-hole there is no broker, and so no address for Git.
    pub fn serve_git(&self, serve: Option<sealedoff_netbroker::Serve>) {
        self.tell(Cmd::Git(serve));
    }

    /// Sets what goes on to a chain from now on.
    pub fn set_gate(&self, g: Gate) {
        self.gate.store(g as u8, Ordering::SeqCst);
    }

    /// Cuts the way to a chain, or joins it again. A broker has its policy for this.
    pub fn set_offline(&self, on: bool) {
        self.offline.store(on, Ordering::SeqCst);
    }

    /// Returns whether the way to a chain is cut ([`Self::set_offline`]).
    pub fn offline(&self) -> bool {
        self.offline.load(Ordering::SeqCst)
    }

    /// Returns what goes on to a chain now.
    pub fn gate(&self) -> Gate {
        Gate::from_u8(self.gate.load(Ordering::SeqCst))
    }
}

/// Starts the thread for `link`, the engine's end of a VM's network device. The thread ends when
/// the VM is gone. `name` is for the thread and the logs.
pub fn start(
    name: &str,
    link: UnixDatagram,
    up: Upstream,
    gate: Gate,
) -> std::io::Result<NetHandle> {
    let (tx, rx) = channel();
    let (bell, wake) = Bell::new().ok().unzip();
    let handle = NetHandle {
        cmd: tx,
        wake,
        asked: Default::default(),
        gate: Arc::new(AtomicU8::new(gate as u8)),
        offline: Default::default(),
        counters: Arc::new(Counters::default()),
        dropped: Arc::new(Dropped::default()),
        recorder: Default::default(),
        watch: Default::default(),
        broken: Default::default(),
        shut_in: Default::default(),
    };
    let h = handle.clone();
    std::thread::Builder::new()
        .name(format!("net {name}"))
        .spawn(move || {
            let recorder = h.recorder.clone();
            Link::new(link, up, rx, bell, h).run();
            let record = recorder.lock().unwrap().clone();
            if let Some(r) = record {
                r.stop(crate::packets::Ended::SpaceStopped);
            }
        })?;
    Ok(handle)
}

/// Returns whether a frame of `class` may go on to a chain through `gate`.
pub fn passes(class: Class, gate: Gate) -> bool {
    match class {
        Class::Arp => true,
        // The probes look up names too, so names pass during the checks, also those that apps ask
        // for. They go to the gateway, whose only way on is the chain.
        Class::Dns => gate != Gate::Closed,
        Class::Tcp { src_port, dst_port } => match gate {
            Gate::Open => true,
            // Any process in the Space can use a probe port, but it gets no further than a probe.
            Gate::Probes => {
                sealedoff_protocol::PROBE_PORTS.contains(&src_port) && dst_port == PROBE_TARGET
            }
            Gate::Closed => false,
        },
        // DHCP is answered by the link itself. Nothing else may leave.
        _ => false,
    }
}

/// The VM is gone, so its link carries nothing more.
struct Gone;

/// The thread of one link. It carries what the VM sends to where [`Upstream`] says, and what comes
/// back to the VM.
struct Link {
    link: UnixDatagram,
    up: Upstream,
    /// The commands from the engine.
    rx: Receiver<Cmd>,
    /// Rings when there is a command.
    bell: Option<Bell>,
    /// The state shared with the engine: gate, counters, packet record.
    h: NetHandle,
    /// The packet record during this pass of the loop, while one is running.
    rec: Option<Arc<crate::packets::Recorder>>,
}

impl Link {
    /// Makes the state of a link's thread, with its frames going to `up`.
    fn new(
        link: UnixDatagram,
        up: Upstream,
        rx: Receiver<Cmd>,
        bell: Option<Bell>,
        h: NetHandle,
    ) -> Self {
        let _ = link.set_nonblocking(true);
        let mut l = Link {
            link,
            up: Upstream::Nothing,
            rx,
            bell,
            h,
            rec: None,
        };
        l.go_to(up);
        l
    }

    /// Runs the loop until the VM is gone. Each pass takes new commands, then the frames from the
    /// VM, then those to it, and sleeps until something happens.
    fn run(mut self) {
        let mut trace = Trace::new();
        loop {
            // Commands come first, so that a new upstream or policy applies before another frame
            // moves.
            self.follow_commands();
            let (gate, offline) = (self.h.gate(), self.h.offline());
            // A packet record gets every frame, in both directions, before anything is decided
            // about it.
            self.rec = self.h.recorder.lock().unwrap().clone().filter(|r| r.on());
            let passed = self
                .frames_out(gate, offline)
                .and_then(|()| self.frames_in(offline, &mut trace));
            match passed {
                Ok(delay) => self.wait(delay),
                Err(Gone) => return,
            }
        }
    }

    /// Sends the frames to `up` from now on.
    fn go_to(&mut self, mut up: Upstream) {
        if let Upstream::Broker(b) = &mut up {
            b.set_counters(self.h.counters.clone());
            b.set_asked(self.h.asked.clone());
        }
        self.h.shut_in.store(State::Runs as u8, Ordering::SeqCst);
        if let Upstream::ShutIn(s) = &mut up {
            s.connect(self.h.counters.clone(), self.h.shut_in.clone());
        }
        self.up = up;
    }

    /// Records that the way out broke. Nothing more leaves by it, and the guard will notice.
    fn broke(&mut self) {
        self.up = Upstream::Nothing;
        self.h.broken.store(true, Ordering::SeqCst);
    }

    /// Carries out the commands that are waiting.
    fn follow_commands(&mut self) {
        if let Some(b) = &mut self.bell {
            b.hush();
        }
        while let Ok(c) = self.rx.try_recv() {
            match (c, &mut self.up) {
                (Cmd::Upstream(up), _) => {
                    // The connections of the old broker end with it.
                    self.h.counters.flows.lock().unwrap().clear();
                    // A new way out counts as working until it breaks.
                    self.h.broken.store(false, Ordering::SeqCst);
                    self.go_to(up);
                    self.h.asked.fetch_sub(1, Ordering::SeqCst);
                }
                (Cmd::Policy(p), up) => {
                    if let Upstream::Broker(b) = up {
                        b.set_policy(p);
                    }
                    self.h.asked.fetch_sub(1, Ordering::SeqCst);
                }
                (Cmd::Rules(r), Upstream::ShutIn(s)) => s.set_rules(*r),
                (Cmd::TryAgain, Upstream::ShutIn(s)) => s.try_again(),
                (Cmd::Close(id), Upstream::ShutIn(s)) => s.close(id),
                (Cmd::Git(serve), Upstream::ShutIn(s)) => s.set_git(serve),
                (Cmd::Close(id), Upstream::Broker(b)) => {
                    b.close_flow(id);
                }
                (Cmd::Git(serve), Upstream::Broker(b)) => b.set_git(serve),
                (Cmd::Rules(_) | Cmd::TryAgain | Cmd::Close(_) | Cmd::Git(_), _) => {}
            }
        }
    }

    /// Returns what follows this link. A panic elsewhere while it was held does not end the link.
    fn watch(&self) -> std::sync::MutexGuard<'_, crate::capture::Watch> {
        self.h.watch.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Sends one frame to the VM.
    fn give(&self, frame: &[u8]) -> Result<(), Gone> {
        if let Some(r) = &self.rec {
            r.frame(frame);
        }
        self.watch().got(frame);
        match self.link.send(frame) {
            Ok(_) => Ok(()),
            // If the buffer is full, the frame is dropped, and TCP sends it again. Any other error
            // means that the VM is gone.
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.raw_os_error() == Some(libc::ENOBUFS) =>
            {
                Ok(())
            }
            Err(_) => Err(Gone),
        }
    }

    /// Takes frames from the VM and sends each where it belongs. The number in one pass is limited,
    /// so that a VM which sends without a pause cannot keep its broker from running.
    fn frames_out(&mut self, gate: Gate, offline: bool) -> Result<(), Gone> {
        let mut buf = [0u8; 65536];
        for _ in 0..MAX_FRAMES_PER_PASS {
            let n = match self.link.recv(&mut buf) {
                Ok(0) => return Err(Gone),
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => return Err(Gone),
            };
            let frame = &buf[..n];
            if let Some(r) = &self.rec {
                r.frame(frame);
            }
            self.watch().sent(frame);
            match &mut self.up {
                Upstream::Broker(b) => b.push_frame(frame.to_vec()),
                Upstream::ShutIn(s) => {
                    if let Some(reply) = s.send(frame) {
                        self.give(&reply)?;
                    }
                }
                // An address alone lets the VM reach nothing. Without an answer it would give up
                // asking, and have no network when its appliances are connected.
                Upstream::Nothing => match sealedoff_netbroker::dhcp_answer(frame) {
                    Some(reply) => self.give(&reply)?,
                    None => {
                        self.h.dropped.nothing.fetch_add(1, Ordering::Relaxed);
                    }
                },
                Upstream::Chain(_) => self.chain_gets(frame, gate, offline)?,
            }
        }
        Ok(())
    }

    /// Deals with one frame from a VM behind a chain: answers it here, carries it on, or drops and
    /// counts it.
    fn chain_gets(&mut self, frame: &[u8], gate: Gate, offline: bool) -> Result<(), Gone> {
        let class = classify(frame);
        let answer = match class {
            Class::Dhcp => sealedoff_netbroker::dhcp_answer(frame),
            // ARP is still answered, so that the Space finds the gateway, and what it sends around
            // the gateway is still counted for the leak check.
            Class::Arp if offline => arp_answer(frame),
            _ if offline && passes(class, Gate::Open) => {
                self.h.dropped.nothing.fetch_add(1, Ordering::Relaxed);
                None
            }
            _ if passes(class, gate) => {
                self.carry_on(frame);
                None
            }
            _ => {
                self.count_dropped(class);
                None
            }
        };
        answer.map_or(Ok(()), |reply| self.give(&reply))
    }

    /// Sends a frame on to the chain and counts it.
    fn carry_on(&mut self, frame: &[u8]) {
        let up = &self.h.counters.up;
        up.fetch_add(frame.len() as u64, Ordering::Relaxed);
        if let Upstream::Chain(c) = &mut self.up {
            if c.send(frame).is_err() {
                self.broke();
            }
        }
    }

    /// Counts a dropped frame by its kind.
    fn count_dropped(&self, class: Class) {
        let d = &self.h.dropped;
        let of = match class {
            Class::Udp => &d.udp,
            Class::Icmp => &d.icmp,
            Class::Ipv6 => &d.ipv6,
            // This was no attempt to go around the gateway. The gate held it back.
            Class::Tcp { .. } | Class::Dns => &d.gated,
            _ => &d.other,
        };
        of.fetch_add(1, Ordering::Relaxed);
    }

    /// Takes frames from the broker or the chain and gives them to the VM. Returns how long the
    /// loop may sleep afterwards.
    fn frames_in(&mut self, offline: bool, trace: &mut Trace) -> Result<Duration, Gone> {
        let mut delay = LONGEST_SLEEP;
        let mut frames = Vec::new();
        match &mut self.up {
            Upstream::Broker(b) => {
                // Let the broker work on its connections, and take the frames it has for the VM.
                trace.say(b);
                b.poll();
                while let Some(f) = b.pop_frame() {
                    frames.push(f);
                }
                delay = delay.min(b.poll_delay());
            }
            Upstream::Chain(c) => {
                // Take what the chain has sent, unless the Space is offline, and send what is still
                // waiting to go out.
                let flushed = match c.recv() {
                    Ok(Some(got)) => {
                        if !offline {
                            let bytes: usize = got.iter().map(Vec::len).sum();
                            let down = &self.h.counters.down;
                            down.fetch_add(bytes as u64, Ordering::Relaxed);
                            frames = got;
                        }
                        c.flush().is_ok()
                    }
                    Ok(None) | Err(_) => false,
                };
                if !flushed {
                    self.broke();
                }
            }
            Upstream::ShutIn(s) => {
                s.look_after();
                frames = s.receive();
            }
            Upstream::Nothing => {}
        }
        for f in frames {
            self.give(&f)?;
        }
        Ok(delay)
    }

    /// Sleeps until there is something to do on either side, a timer is due, or a command may be
    /// waiting.
    fn wait(&self, delay: Duration) {
        use std::os::fd::AsRawFd;
        let entry = |fd, events| libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let mut fds = vec![entry(self.link.as_raw_fd(), libc::POLLIN)];
        fds.extend(self.bell.iter().map(|b| entry(b.fd(), libc::POLLIN)));
        match &self.up {
            // The broker's sockets to a VPN's servers wake the loop when replies arrive.
            Upstream::Broker(b) => {
                fds.extend(b.wait_fds().into_iter().map(|fd| entry(fd, libc::POLLIN)))
            }
            Upstream::Chain(c) if c.wants_write() => {
                fds.push(entry(c.fd(), libc::POLLIN | libc::POLLOUT))
            }
            Upstream::Chain(c) => fds.push(entry(c.fd(), libc::POLLIN)),
            Upstream::ShutIn(s) => fds.extend(s.waits().map(|(fd, write)| match write {
                true => entry(fd, libc::POLLIN | libc::POLLOUT),
                false => entry(fd, libc::POLLIN),
            })),
            Upstream::Nothing => {}
        }
        let ms = delay
            .clamp(Duration::from_millis(1), LONGEST_SLEEP)
            .as_millis() as i32;
        // The result of `poll` is not needed: nothing here blocks, so waking for no reason, or an
        // error, only means one more pass of the loop.
        // SAFETY: `fds` is that many initialised entries, not moved or freed during the call.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    }
}

/// Prints a broker's frames and connections every 2 seconds if `SEALEDOFF_NET_TRACE=1` is set, in a
/// build with the development log.
struct Trace {
    /// Whether the setting is on.
    on: bool,
    /// When the state was last printed.
    last: std::time::Instant,
}

impl Trace {
    /// Reads the setting, and starts counting the 2 seconds.
    fn new() -> Self {
        Trace {
            on: sealedoff_devlog::net_trace(),
            last: std::time::Instant::now(),
        }
    }

    /// Prints the state of the broker, if it is time for it.
    fn say(&mut self, b: &Broker) {
        if self.on && self.last.elapsed() >= Duration::from_secs(2) {
            self.last = std::time::Instant::now();
            let thread = std::thread::current();
            eprint!("[{}] {}", thread.name().unwrap_or("net"), b.trace());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_netbroker::frames::FramedLink;

    #[test]
    fn the_gate_lets_probes_through_while_checking_and_nothing_when_closed() {
        let tcp = |src_port, dst_port| Class::Tcp { src_port, dst_port };
        let app = tcp(40000, 80);
        let probe = tcp(61905, 80);
        assert!(passes(app, Gate::Open) && passes(probe, Gate::Open));
        assert!(!passes(app, Gate::Probes) && passes(probe, Gate::Probes));
        assert!(!passes(app, Gate::Closed) && !passes(probe, Gate::Closed));
        // A probe port reaches only the port that probes go to.
        for port in [22, 443, 8080, 61905] {
            assert!(!passes(tcp(61905, port), Gate::Probes), "{port}");
            assert!(passes(tcp(61905, port), Gate::Open));
        }
        assert!(!passes(tcp(61899, 80), Gate::Probes) && !passes(tcp(61916, 80), Gate::Probes));
        assert!(passes(Class::Dns, Gate::Open) && passes(Class::Dns, Gate::Probes));
        assert!(!passes(Class::Dns, Gate::Closed), "no name either");
        for g in [Gate::Open, Gate::Probes, Gate::Closed] {
            assert!(passes(Class::Arp, g));
            for c in [
                Class::Udp,
                Class::Icmp,
                Class::Ipv6,
                Class::Other,
                Class::Dhcp,
            ] {
                assert!(!passes(c, g), "{c:?} never goes on");
            }
        }
    }

    /// Makes an Ethernet frame from the guest: IPv4 `proto` to `dst` with `l4` as its payload.
    fn frame(proto: u8, dst: [u8; 4], l4: &[u8]) -> Vec<u8> {
        let mut f = vec![0x02, 0x73, 0x6f, 0, 0, 1, 2, 0, 0, 0, 0, 2, 0x08, 0x00];
        let total = 20 + l4.len();
        let mut ip = vec![
            0x45,
            0,
            (total >> 8) as u8,
            total as u8,
            0,
            0,
            0,
            0,
            64,
            proto,
            0,
            0,
        ];
        ip.extend([10, 88, 0, 2]);
        ip.extend(dst);
        f.extend(ip);
        f.extend(l4);
        f
    }

    fn ports(src: u16, dst: u16, len: usize) -> Vec<u8> {
        let mut p = vec![0u8; len];
        p[..2].copy_from_slice(&src.to_be_bytes());
        p[2..4].copy_from_slice(&dst.to_be_bytes());
        if len == 20 {
            p[12] = 5 << 4;
        } else {
            p[4..6].copy_from_slice(&(len as u16).to_be_bytes());
        }
        p
    }

    /// Waits up to a few seconds until `f` returns true, and returns whether it did.
    fn wait(mut f: impl FnMut() -> bool) -> bool {
        for _ in 0..200 {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Waits until the loop has certainly gone round once: it looks at everything again after 200
    /// ms at most. For things that give no sign of their own: a gate that was set, or a frame that
    /// must not arrive.
    fn a_pass() {
        std::thread::sleep(Duration::from_millis(400));
    }

    #[test]
    fn a_chained_link_carries_only_what_the_filter_and_gate_allow() {
        let (vm, engine) = UnixDatagram::pair().unwrap();
        let (to_chain, appliance) = UnixStream::pair().unwrap();
        let h = start(
            "test",
            engine,
            Upstream::Chain(FramedLink::new(to_chain).unwrap()),
            Gate::Probes,
        )
        .unwrap();
        let mut appliance = FramedLink::new(appliance).unwrap();
        let mut got = Vec::new();
        let tcp_app = frame(6, [9, 9, 9, 9], &ports(40000, 443, 20));
        let tcp_probe = frame(6, [9, 9, 9, 9], &ports(61900, 80, 20));
        let dns = frame(17, [10, 88, 0, 1], &ports(5000, 53, 12));
        let leak_dns = frame(17, [9, 9, 9, 9], &ports(61901, 53, 12));
        let ping = frame(1, [9, 9, 9, 9], &[8, 0, 0, 0, 0, 0, 0, 0]);
        for f in [&tcp_app, &tcp_probe, &dns, &leak_dns, &ping] {
            vm.send(f).unwrap();
        }
        assert!(wait(|| {
            got.extend(appliance.recv().unwrap().unwrap());
            got.len() >= 2
                && h.dropped.around() >= 2
                && h.dropped.gated.load(Ordering::Relaxed) >= 1
        }));
        assert_eq!(
            got,
            vec![tcp_probe.clone(), dns.clone()],
            "the probe and the gateway's DNS only"
        );
        assert_eq!(h.dropped.udp.load(Ordering::Relaxed), 1);
        assert_eq!(h.dropped.icmp.load(Ordering::Relaxed), 1);

        // While the gate is closed not even a name passes. That is counted as held back by the
        // gate, not as an attempt to go around it.
        let (around, gated) = (h.dropped.around(), h.dropped.gated.load(Ordering::Relaxed));
        h.set_gate(Gate::Closed);
        a_pass();
        for f in [&dns, &tcp_probe] {
            vm.send(f).unwrap();
        }
        assert!(wait(|| h.dropped.gated.load(Ordering::Relaxed) == gated + 2));
        assert!(appliance.recv().unwrap().is_none_or(|f| f.is_empty()));
        assert_eq!(h.dropped.around(), around);

        // After the checks the gate opens. The app's connection passes, and frames come back.
        h.set_gate(Gate::Open);
        vm.send(&tcp_app).unwrap();
        got.clear();
        assert!(wait(|| {
            got.extend(appliance.recv().unwrap().unwrap());
            !got.is_empty()
        }));
        assert_eq!(got, vec![tcp_app.clone()]);
        appliance.send(&dns).unwrap();
        let mut back = [0u8; 2048];
        vm.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let n = vm.recv(&mut back).unwrap();
        assert_eq!(&back[..n], &dns[..]);

        // With *No internet*, nothing passes in either direction even with the gate open. What the
        // VM sends around the gateway is still counted, and the gateway is still found.
        h.set_offline(true);
        a_pass();
        let around = h.dropped.around();
        let mut who = vec![0xff; 6];
        who.extend([2, 0, 0, 0, 0, 2, 0x08, 0x06]);
        who.extend([0, 1, 8, 0, 6, 4, 0, 1, 2, 0, 0, 0, 0, 2, 10, 88, 0, 2]);
        who.extend([0, 0, 0, 0, 0, 0, 10, 88, 0, 1]);
        for f in [&tcp_app, &tcp_probe, &dns, &leak_dns, &who] {
            vm.send(f).unwrap();
        }
        appliance.send(&dns).unwrap();
        let n = vm.recv(&mut back).unwrap();
        assert_eq!(&back[..14], b"\x02\0\0\0\0\x02\x02\x73\x6f\0\0\x01\x08\x06");
        assert_eq!(&back[20..32], b"\0\x02\x02\x73\x6f\0\0\x01\x0a\x58\0\x01");
        assert_eq!(n, 42);
        a_pass();
        vm.set_nonblocking(true).unwrap();
        assert!(vm.recv(&mut back).is_err(), "nothing comes in");
        vm.set_nonblocking(false).unwrap();
        assert!(appliance.recv().unwrap().is_none_or(|f| f.is_empty()));
        assert_eq!(h.dropped.around(), around + 1);
        h.set_offline(false);
        vm.send(&tcp_app).unwrap();
        got.clear();
        assert!(wait(|| {
            got.extend(appliance.recv().unwrap().unwrap());
            !got.is_empty()
        }));
        h.dropped.nothing.store(0, Ordering::Relaxed);

        // With nothing behind the link, nothing passes, at once.
        h.set_upstream(Upstream::Nothing);
        assert!(wait(|| h.asked.load(Ordering::SeqCst) == 0));
        vm.send(&tcp_app).unwrap();
        assert!(wait(|| h.dropped.nothing.load(Ordering::Relaxed) >= 1));
        a_pass();
        assert!(appliance.recv().unwrap().is_none_or(|f| f.is_empty()));
    }

    /// A slow DNS server: every lookup reports that it began and then waits until the test lets it
    /// go on.
    struct Slow(Sender<String>, std::sync::Mutex<Receiver<()>>);

    impl sealedoff_netbroker::Resolver for Slow {
        fn resolve_a(&self, name: &str) -> Vec<std::net::Ipv4Addr> {
            let _ = self.0.send(name.into());
            let _ = self.1.lock().unwrap().recv();
            Vec::new()
        }
    }

    /// A name that was asked for before a switch must not leave by the old way after it, nor against
    /// the new policy. One that the new policy allows waits for the switch and is answered then, so that
    /// the Space need not ask again.
    #[test]
    fn a_switch_holds_for_the_lookups_still_queued() {
        type Switch = fn(&NetHandle);
        let switches: [(Switch, Option<&str>); 3] = [
            (|h| h.set_upstream(Upstream::Nothing), None),
            (
                |h| h.set_policy(Policy::Allowlist(vec!["other".into()])),
                None,
            ),
            (
                |h| h.set_policy(Policy::Allowlist(vec!["n7.example".into()])),
                Some("n7.example"),
            ),
        ];
        for (switch, then) in switches {
            let (vm, engine) = UnixDatagram::pair().unwrap();
            // Ten questions wait on the link before its loop starts, so one pass takes all of them.
            for i in 0..10 {
                let q = sealedoff_netbroker::dns::query_a(&format!("n{i}.example"), i);
                let mut udp = ports(5000, 53, 8 + q.len());
                udp[8..].copy_from_slice(&q);
                let mut f = frame(17, [10, 88, 0, 1], &udp);
                let sum = !f[14..34]
                    .chunks(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]) as u32)
                    .fold(0, |s, w| (s + w) % 0xffff);
                f[24..26].copy_from_slice(&(sum as u16).to_be_bytes());
                vm.send(&f).unwrap();
            }
            let (began, asked) = channel();
            let (go, let_go) = channel();
            let broker = Broker::new(
                Policy::Direct,
                Box::new(Slow(began, std::sync::Mutex::new(let_go))),
                Arc::new(sealedoff_netbroker::DirectConnector),
            );
            let h = start(
                "test",
                engine,
                Upstream::Broker(Box::new(broker)),
                Gate::Open,
            )
            .unwrap();
            let soon = Duration::from_secs(5);
            assert_eq!(asked.recv_timeout(soon).unwrap(), "n0.example");
            go.send(()).unwrap();
            assert_eq!(asked.recv_timeout(soon).unwrap(), "n1.example");
            // The switch comes while the second lookup is under way, so that one is the last.
            switch(&h);
            for _ in 0..10 {
                let _ = go.send(());
            }
            let wait_for = Duration::from_millis(700);
            if let Some(name) = then {
                assert_eq!(asked.recv_timeout(wait_for).unwrap(), name);
            }
            let more = asked.recv_timeout(wait_for);
            assert!(more.is_err(), "{more:?} left after the switch");
            assert!(wait(|| h.asked.load(Ordering::SeqCst) == 0), "it was made");
        }
    }

    /// A packet record ends when its Space stops, and gives that as the reason.
    #[test]
    fn a_record_of_a_space_that_stopped_says_why_it_ended() {
        use crate::packets::{Ended, Recorder};
        let dir = tempfile::tempdir().unwrap();
        let (vm, engine) = UnixDatagram::pair().unwrap();
        let h = start("t", engine, Upstream::Nothing, Gate::Open).unwrap();
        let r = Recorder::create(&dir.path().join("t.pcap")).unwrap();
        *h.recorder.lock().unwrap() = Some(r.clone());
        vm.send(&frame(6, [9, 9, 9, 9], &ports(40000, 443, 20)))
            .unwrap();
        assert!(wait(|| r.info().frames == 1));
        drop(vm);
        assert!(wait(|| r.info().ended == Some(Ended::SpaceStopped)));
    }

    #[test]
    fn dhcp_is_answered_on_the_link_whatever_stands_behind_it() {
        // A link to a chain must not forward DHCP to the appliance. What the answer contains is
        // checked in the broker's own tests.
        let (vm, engine) = UnixDatagram::pair().unwrap();
        let (to_chain, appliance) = UnixStream::pair().unwrap();
        let _h = start(
            "t",
            engine,
            Upstream::Chain(FramedLink::new(to_chain).unwrap()),
            Gate::Open,
        )
        .unwrap();
        let mut appliance = FramedLink::new(appliance).unwrap();
        vm.send(&frame(17, [255, 255, 255, 255], &ports(68, 67, 300)))
            .unwrap();
        a_pass();
        assert!(appliance.recv().unwrap().is_none_or(|f| f.is_empty()));
    }

    #[test]
    fn a_link_that_carries_nothing_still_answers_dhcp_and_nothing_else() {
        let (vm, engine) = UnixDatagram::pair().unwrap();
        let h = start("t", engine, Upstream::Nothing, Gate::Open).unwrap();
        vm.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        // A DHCP DISCOVER as smoltcp's client builds it, from the broker's own test guest.
        let discover = {
            use smoltcp::wire::*;
            let repr = DhcpRepr {
                message_type: DhcpMessageType::Discover,
                transaction_id: 0x1234,
                secs: 0,
                client_hardware_address: EthernetAddress([2, 0, 0, 0, 0, 2]),
                client_ip: Ipv4Address::UNSPECIFIED,
                your_ip: Ipv4Address::UNSPECIFIED,
                server_ip: Ipv4Address::UNSPECIFIED,
                router: None,
                subnet_mask: None,
                relay_agent_ip: Ipv4Address::UNSPECIFIED,
                broadcast: false,
                requested_ip: None,
                client_identifier: Some(EthernetAddress([2, 0, 0, 0, 0, 2])),
                server_identifier: None,
                parameter_request_list: None,
                dns_servers: None,
                max_size: None,
                lease_duration: None,
                renew_duration: None,
                rebind_duration: None,
                additional_options: &[],
            };
            let mut dhcp = vec![0u8; repr.buffer_len()];
            repr.emit(&mut DhcpPacket::new_unchecked(&mut dhcp[..]))
                .unwrap();
            let mut udp = ports(68, 67, 8 + dhcp.len());
            udp[8..].copy_from_slice(&dhcp);
            frame(17, [255, 255, 255, 255], &udp)
        };
        vm.send(&discover).unwrap();
        let mut buf = [0u8; 2048];
        let n = vm.recv(&mut buf).expect("an offer");
        assert!(n > 240, "a DHCP offer came back");
        vm.send(&frame(6, [9, 9, 9, 9], &ports(40000, 443, 20)))
            .unwrap();
        assert!(wait(|| h.dropped.nothing.load(Ordering::Relaxed) == 1));
        vm.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        assert!(vm.recv(&mut buf).is_err(), "nothing else answers");
    }
}
