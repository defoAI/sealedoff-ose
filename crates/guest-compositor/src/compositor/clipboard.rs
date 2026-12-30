// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries the clipboard between this Space's apps and the host (PO-1).
//!
//! Copying and pasting inside the Space does not involve the host, which is told only which types
//! of data were copied. The text leaves the Space when the host asks for it.
//!
//! How it works:
//! - Out of the Space: an app copies and the host is told the types. If the host asks for the text,
//!   it is read from the app on a thread of its own and sent in pieces.
//! - Into the Space: the host sends text in pieces. Once it is complete, the compositor offers it
//!   to the apps as if an app had copied it, and writes it to each app that pastes.
//!
//! An app at the other end of a pipe may be slow or may never answer, so the main loop never waits
//! for one.
//!
//! Where it fits:
//! - `handle_host` in `input.rs` calls [`App::clipboard_request`] and [`App::clipboard_set`].
//! - The main loop in `compositor.rs` sends what the reading threads have finished.
//! - Whether a text may cross at all is decided on the Mac, in `crates/engine/src/crossings.rs`.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The most pastes that may be written to apps at the same time, each on a thread of its own.
const MAX_PASTES: usize = 16;
/// How long a paste waits for an app that has stopped reading, before it is given up.
const PASTE_WAITS: Duration = Duration::from_secs(10);

/// Writes `data` into an app's pipe. Fails if the app reads nothing for as long as `wait`.
fn hand_over(mut to: File, data: &[u8], wait: Duration) -> std::io::Result<()> {
    // SAFETY: the descriptor is open, and the other arguments are numbers.
    if unsafe { libc::fcntl(to.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut left = data;
    while !left.is_empty() {
        let mut ready = libc::pollfd {
            fd: to.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        // SAFETY: the pointer is to one `pollfd`, and the count is 1.
        if unsafe { libc::poll(&mut ready, 1, wait.as_millis() as i32) } <= 0 {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        let n = to.write(left)?;
        left = &left[n..];
    }
    Ok(())
}

/// What Smithay asks for when an app copies, and when an app pastes text that came from the host.
impl SelectionHandler for App {
    /// The text from the host that the compositor offers to the apps.
    type SelectionUserData = Arc<Vec<u8>>;

    /// Tells the host which types of data an app has just copied.
    ///
    /// Types with an empty or overlong name are left out. The size is not known before the text is
    /// read, so it is given as 0.
    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        if ty != SelectionTarget::Clipboard {
            return;
        }
        let Some(source) = source else { return };
        let mut mime_types: Vec<String> = source
            .mime_types()
            .into_iter()
            .filter(|m| !m.is_empty() && m.len() <= 128 && !m.chars().any(char::is_control))
            .collect();
        mime_types.truncate(sealedoff_protocol::MAX_MIME_TYPES);
        if !mime_types.is_empty() {
            self.send(&GuestMsg::ClipboardOffer {
                mime_types,
                bytes: 0,
            });
        }
    }

    /// Writes the text that came from the host to an app that pastes it.
    ///
    /// This happens on a thread of its own, since an app that never reads must not stall the
    /// compositor. When [`MAX_PASTES`] are already under way the pipe is closed, and the app gets
    /// an empty paste.
    fn send_selection(
        &mut self,
        _ty: SelectionTarget,
        _mime_type: String,
        fd: std::os::fd::OwnedFd,
        _seat: Seat<Self>,
        data: &Arc<Vec<u8>>,
    ) {
        static PASTES: AtomicUsize = AtomicUsize::new(0);
        if PASTES.fetch_add(1, Ordering::SeqCst) >= MAX_PASTES {
            PASTES.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let data = data.clone();
        let started = std::thread::Builder::new().spawn(move || {
            // An error means that the app stopped reading, and there is nothing more to do for it.
            let _ = hand_over(File::from(fd), &data, PASTE_WAITS);
            PASTES.fetch_sub(1, Ordering::SeqCst);
        });
        if started.is_err() {
            PASTES.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl App {
    /// Reads this Space's clipboard as the type `mime`, for the host's request number `request`.
    ///
    /// The app that copied writes into a pipe, which a thread reads to its end. The main loop then
    /// sends the text. The answer is empty if no app owns the clipboard or the reading cannot
    /// start.
    pub(super) fn clipboard_request(&mut self, request: u32, mime: String) {
        let mut fds = [0; 2];
        // SAFETY: the array has room for the two descriptors that the call writes.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return self.clipboard_reply(request, Vec::new());
        }
        // SAFETY: both descriptors were just made, and nothing else owns them.
        let (read, write) = unsafe {
            (
                File::from_raw_fd(fds[0]),
                std::os::fd::OwnedFd::from_raw_fd(fds[1]),
            )
        };
        if request_data_device_client_selection(&self.seat, mime, write).is_err() {
            // No app owns the clipboard, or it holds text that the host itself pasted in.
            return self.clipboard_reply(request, Vec::new());
        }
        let done = self.clip_done.0.clone();
        let started = std::thread::Builder::new().spawn(move || {
            // An app that writes more than the protocol allows is cut off at the limit.
            let mut data = Vec::new();
            let _ = read
                .take(sealedoff_protocol::MAX_CLIPBOARD as u64)
                .read_to_end(&mut data);
            let _ = done.send((request, data));
        });
        if started.is_err() {
            self.clipboard_reply(request, Vec::new());
        }
    }

    /// Sends the host the text it asked for, in pieces no larger than the protocol allows. An empty
    /// text is sent as one empty piece.
    pub(super) fn clipboard_reply(&mut self, request: u32, data: Vec<u8>) {
        let chunks: Vec<&[u8]> = data
            .chunks(sealedoff_protocol::MAX_CLIPBOARD_CHUNK)
            .collect();
        if chunks.is_empty() {
            return self.send(&GuestMsg::ClipboardData {
                request,
                data: Vec::new(),
                last: true,
            });
        }
        let n = chunks.len();
        for (i, c) in chunks.into_iter().enumerate() {
            self.send(&GuestMsg::ClipboardData {
                request,
                data: c.to_vec(),
                last: i + 1 == n,
            });
        }
    }

    /// Takes the next part of a text that is pasted into this Space. Once the text is complete, the
    /// clipboard offers it to the apps as `mime_types`.
    pub(super) fn clipboard_set(
        &mut self,
        request: u32,
        mime_types: Vec<String>,
        data: Vec<u8>,
        last: bool,
    ) {
        let Some(text) = self.clip_in.add(request, &data, last) else {
            return;
        };
        let dh = self.dh.clone();
        set_data_device_selection(&dh, &self.seat, mime_types, Arc::new(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text longer than a pipe holds arrives complete, and a paste that no app reads ends with a
    /// timeout.
    #[test]
    fn a_paste_comes_whole_and_one_nobody_reads_is_given_up() {
        let pipe = || {
            let mut fds = [0; 2];
            // SAFETY: the array has room for the two descriptors that the call writes.
            assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
            // SAFETY: both descriptors were just made, and nothing else owns them.
            unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) }
        };
        // This is more than a pipe holds, so the writer has to wait for the reader.
        let text = vec![7u8; 1 << 20];
        let (mut read, write) = pipe();
        let sent = text.clone();
        let paste = std::thread::spawn(move || hand_over(write, &sent, PASTE_WAITS));
        let mut got = Vec::new();
        read.read_to_end(&mut got).unwrap();
        paste.join().unwrap().unwrap();
        assert!(got == text);
        let (_held, write) = pipe();
        let e = hand_over(write, &text, Duration::from_millis(100)).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
    }
}
