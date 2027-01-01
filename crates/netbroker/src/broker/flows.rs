// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The guest's TCP connections: opens each one again from the Mac, moves its bytes, and closes it.
//!
//! How it works:
//! 1. [`Broker::open_flow`] makes a listening socket in the stack for the guest's SYN, and a thread
//!    that connects from the Mac. The guest's handshake completes meanwhile.
//! 2. [`Broker::pump_flows`] looks at every flow in each turn. It takes the Mac's connection when
//!    it is ready, moves bytes in both directions, and passes the end of one direction on.
//! 3. When both sides are done, or one is broken, the flow is removed. The app's list shows it a
//!    little longer.
//!
//! Where it fits:
//! - Called by `mod.rs`, which checks the policy before a flow is opened.
//! - The Mac's connection is made by a [`Connector`] (`../connect.rs`, or `../names.rs` for Tor).

use super::*;

impl Drop for Flow {
    fn drop(&mut self) {
        self.end_host();
    }
}

impl Flow {
    /// Ends the Mac's connection. The engine may hold a second handle on it, so closing this one would
    /// not end it.
    fn end_host(&mut self) {
        if let Some(h) = self.host.take() {
            let _ = h.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Returns whether the flow is over and can be removed.
    fn ended(&self, sock: &tcp::Socket) -> bool {
        // A closed socket is only removed once smoltcp has nothing left to send: an aborted socket
        // keeps its remote endpoint until its RST is out. Removing it sooner would leave the
        // guest's connection open forever.
        let closed = sock.state() == tcp::State::TimeWait
            || (sock.state() == tcp::State::Closed && sock.remote_endpoint().is_none());
        // A guest that never finishes its handshake can't keep a flow, and its Mac socket, for
        // good. (An RST in SynReceived sends smoltcp's socket back to Listen.)
        let waiting = matches!(sock.state(), tcp::State::Listen | tcp::State::SynReceived);
        (self.connecting.is_none() && closed)
            || (waiting && self.opened_at.elapsed() > HANDSHAKE_TIMEOUT)
    }

    /// Takes the Mac's connection once it is made.
    ///
    /// Returns false if it could not be made. The guest's side is open already, so it is reset, or
    /// the guest would wait forever.
    fn connected(&mut self, sock: &mut tcp::Socket) -> bool {
        let Some(rx) = &self.connecting else {
            return true;
        };
        let (host, why) = match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return true,
            Ok(Ok(s)) => (Some(s), None),
            Ok(Err(e)) => (None, Some(e.kind())),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => (None, None),
        };
        self.connecting = None;
        self.host = host;
        if self.host.is_some() {
            sealedoff_devlog::took("net", &whose(), self.opened_at, SLOW_CONNECT, || {
                "a connection opened".into()
            });
            return true;
        }
        sealedoff_devlog::took("net", &whose(), self.opened_at, Duration::ZERO, || {
            why.map_or("a connection failed".into(), |k| {
                format!("a connection failed: {k:?}")
            })
        });
        sock.abort();
        false
    }

    /// Moves the bytes that are waiting, in each direction as far as the other side takes them. An
    /// error comes from the Mac's connection, which can't be used any more.
    fn carry(
        &mut self,
        sock: &mut tcp::Socket,
        buf: &mut [u8],
        counters: &Counters,
    ) -> std::io::Result<()> {
        // From the guest: first into the buffer, then on to the Mac's socket.
        while sock.can_recv() && self.to_host.len() < TCP_BUF {
            match sock.recv_slice(buf) {
                Ok(n) if n > 0 => self.to_host.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        let Some(host) = self.host.as_mut() else {
            return Ok(());
        };
        if !self.to_host.is_empty() {
            if let Some(n) = now_or_later(host.write(&self.to_host))? {
                self.up += n as u64;
                counters.up.fetch_add(n as u64, Ordering::Relaxed);
                self.to_host.drain(..n);
            }
        }
        // To the guest: read no more than the guest's socket has room for.
        let room = (sock.send_capacity() - sock.send_queue()).min(buf.len());
        if !self.host_eof && room > 0 && sock.may_send() {
            match now_or_later(host.read(&mut buf[..room]))? {
                Some(0) => {
                    self.host_eof = true;
                    sock.close();
                }
                Some(n) => {
                    self.down += n as u64;
                    counters.down.fetch_add(n as u64, Ordering::Relaxed);
                    let _ = sock.send_slice(&buf[..n]);
                }
                None => {}
            }
        }
        // The guest has finished sending: pass the half-close on to the Mac's connection.
        if !sock.may_recv()
            && self.to_host.is_empty()
            && sock.state() != tcp::State::Listen
            && sock.state() != tcp::State::SynReceived
        {
            let _ = host.shutdown(std::net::Shutdown::Write);
        }
        Ok(())
    }
}

/// Returns how many bytes were moved, or `None` if the socket is not ready and the call would have
/// had to wait.
fn now_or_later(done: std::io::Result<usize>) -> std::io::Result<Option<usize>> {
    match done {
        Ok(n) => Ok(Some(n)),
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e),
    }
}

impl Broker {
    /// Opens a flow to `dst`. Returns false if that would pass a limit or fails, and the guest then
    /// gets a reset.
    pub(super) fn open_flow(&mut self, src_port: u16, dst: SocketAddrV4) -> bool {
        let connecting = self.flows.iter().filter(|f| f.connecting.is_some()).count();
        if connecting >= MAX_CONNECTING {
            return false;
        }
        let connector = self.connector.clone();
        let wanted = self.wanted.clone();
        self.add_flow(src_port, dst, |tx| {
            // Connect from the Mac in the background, while the guest's handshake completes. If the
            // thread can't start, the connection is refused and the engine goes on.
            std::thread::Builder::new()
                .name("so-connect".into())
                .stack_size(64 * 1024)
                .spawn(move || {
                    let made = connector
                        .connect_while(dst, &wanted)
                        .and_then(|s| s.set_nonblocking(true).map(|_| s));
                    // The guest gave up meanwhile. Whoever else holds the connection learns it.
                    if let Err(std::sync::mpsc::SendError(Ok(s))) = tx.send(made) {
                        let _ = s.shutdown(std::net::Shutdown::Both);
                    }
                })
                .is_ok()
        })
    }

    /// Opens a flow to [`GIT_PORT`], whose other end goes to whoever serves it and not to the network.
    /// Returns false if there are too many of them already, or nobody serves it.
    pub(super) fn open_git(&mut self, src_port: u16, dst: SocketAddrV4) -> bool {
        if self.flows.iter().filter(|f| f.dst == dst).count() >= MAX_GIT {
            return false;
        }
        if self.git_asked {
            return self.open_flow(src_port, dst);
        }
        let Some(serve) = self.git.clone() else {
            return false;
        };
        self.add_flow(src_port, dst, |tx| {
            let Ok((ours, theirs)) = std::os::unix::net::UnixStream::pair() else {
                return false;
            };
            // A flow reads, writes and shuts down its socket, which is the same for both kinds.
            let ours = TcpStream::from(std::os::fd::OwnedFd::from(ours));
            let ready = ours.set_nonblocking(true).is_ok() && tx.send(Ok(ours)).is_ok();
            if ready {
                serve(theirs.into());
            }
            ready
        })
    }

    /// Adds a flow to `dst`. `connect` gets the place where the Mac's end is to arrive, and returns whether
    /// it will.
    fn add_flow(
        &mut self,
        src_port: u16,
        dst: SocketAddrV4,
        connect: impl FnOnce(Sender<std::io::Result<TcpStream>>) -> bool,
    ) -> bool {
        if self.flows.len() >= MAX_FLOWS {
            return false;
        }
        let Some(slot) = FlowSlot::take() else {
            return false;
        };
        // The guest's end: a socket that listens at the destination's address and answers the SYN.
        let mut sock = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; TCP_BUF]),
            tcp::SocketBuffer::new(vec![0; TCP_BUF]),
        );
        if sock
            .listen(IpListenEndpoint {
                addr: Some(IpAddress::Ipv4(*dst.ip())),
                port: dst.port(),
            })
            .is_err()
        {
            return false;
        }
        let (tx, rx) = channel();
        if !connect(tx) {
            return false;
        }
        let handle = self.sockets.add(sock);
        self.counters.opened.fetch_add(1, Ordering::Relaxed);
        self.next_flow += 1;
        let name = self.names_of.get(dst.ip()).cloned();
        self.flows.push(Flow {
            _slot: slot,
            id: self.next_flow,
            name,
            opened: unix_now(),
            handle,
            src_port,
            opened_at: std::time::Instant::now(),
            dst,
            host: None,
            connecting: Some(rx),
            to_host: Vec::new(),
            host_eof: false,
            up: 0,
            down: 0,
        });
        true
    }

    /// Does the work for every connection once: removes the ended ones, moves bytes for the others,
    /// and updates the list that the app shows.
    pub(super) fn pump_flows(&mut self) {
        let mut buf = vec![0u8; 64 * 1024];
        let mut ended = Vec::new();
        for (i, f) in self.flows.iter_mut().enumerate() {
            let sock = self.sockets.get_mut::<tcp::Socket>(f.handle);
            if f.ended(sock) {
                ended.push(i);
            } else if f.connected(sock) && f.carry(sock, &mut buf, &self.counters).is_err() {
                // The Mac's side is broken, so the guest's side is reset.
                sock.abort();
            }
        }
        for i in ended.into_iter().rev() {
            self.forget_flow(i);
        }
        self.counters
            .open
            .store(self.flows.len() as u64, Ordering::Relaxed);
        // The list for the app is updated four times a second at most.
        if self
            .published_flows
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(250))
        {
            self.published_flows = Some(std::time::Instant::now());
            *self.counters.flows.lock().unwrap() = self.flows();
        }
    }

    /// Removes the flow at index `i`. The app's list shows it a little longer, marked as closed.
    fn forget_flow(&mut self, i: usize) {
        let f = self.flows.remove(i);
        let mut gone = Self::view(&f, true);
        gone.connecting = false;
        self.recently_closed
            .push_back((std::time::Instant::now(), gone));
        while self.recently_closed.len() > MAX_CLOSED
            || self
                .recently_closed
                .front()
                .is_some_and(|(at, _)| at.elapsed() >= KEEP_CLOSED)
        {
            self.recently_closed.pop_front();
        }
        self.sockets.remove(f.handle);
        self.syns_seen.remove(&(f.src_port, f.dst));
    }

    /// Returns how many connections are open.
    pub fn open_flows(&self) -> usize {
        self.flows.len()
    }

    /// Returns how many connections the Mac is still making for this Space.
    pub fn connecting_flows(&self) -> usize {
        self.flows.iter().filter(|f| f.connecting.is_some()).count()
    }

    /// Returns how many SYNs are remembered. Each one opened a flow, so there are never more than
    /// open flows.
    pub fn remembered_syns(&self) -> usize {
        self.syns_seen.len()
    }

    /// Resets the connection `id`; returns false if there is none.
    pub fn close_flow(&mut self, id: u64) -> bool {
        let Some(f) = self.flows.iter_mut().find(|f| f.id == id) else {
            return false;
        };
        self.sockets.get_mut::<tcp::Socket>(f.handle).abort();
        f.end_host();
        f.connecting = None;
        true
    }

    /// Lists the connections that closed a moment ago and then those that are open now, each oldest
    /// first.
    pub fn flows(&self) -> Vec<FlowView> {
        let mut v: Vec<FlowView> = self
            .recently_closed
            .iter()
            .filter(|(at, _)| at.elapsed() < KEEP_CLOSED)
            .map(|(_, f)| f.clone())
            .collect();
        v.extend(self.flows.iter().map(|f| Self::view(f, false)));
        v
    }

    /// Describes a flow for the app's list.
    fn view(f: &Flow, closed: bool) -> FlowView {
        FlowView {
            id: f.id,
            name: f.name.clone(),
            dst: f.dst,
            up: f.up,
            down: f.down,
            opened: f.opened,
            connecting: f.connecting.is_some(),
            local_port: f
                .host
                .as_ref()
                .and_then(|h| h.local_addr().ok())
                .map(|a| a.port()),
            closed,
        }
    }
}
