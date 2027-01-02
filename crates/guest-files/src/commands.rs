// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Builds the command lines that Files runs, both of them commands of the agent.
//!
//! Files never says where a file is to be sent. It asks the agent, the agent asks the Mac, and the
//! user picks the place there.
//!
//! Where it fits:
//! - Called by `app.rs`; `shell.rs` starts the commands.
//! - The agent's side is in `crates/guest-agent/src/sends.rs`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub use sealedoff_protocol::guest::AGENT;
use sealedoff_protocol::SendMode;

/// A program and its arguments. Paths keep their exact bytes, which need not be valid text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandLine {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

/// Returns `sealedoff-agent open-here <path>`, which opens the file with this Space's app for its
/// type.
pub fn open_here(path: &Path) -> CommandLine {
    CommandLine {
        program: AGENT.into(),
        args: vec!["open-here".into(), path.as_os_str().to_owned()],
    }
}

/// Returns `sealedoff-agent send --copy|--move <paths>…`, which offers the files and folders to the
/// Mac.
pub fn send(mode: SendMode, paths: &[PathBuf]) -> CommandLine {
    let mut args: Vec<OsString> = vec![
        "send".into(),
        match mode {
            SendMode::Copy => "--copy",
            SendMode::Move => "--move",
        }
        .into(),
    ];
    args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
    CommandLine {
        program: AGENT.into(),
        args,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paths are arguments of their own, whatever is in them: a space, or a leading dash.
    #[test]
    fn command_lines() {
        let o = open_here(Path::new("/home/user/Documents/a b.pdf"));
        assert_eq!(o.program, Path::new("/sbin/sealedoff-agent"));
        assert_eq!(o.args, ["open-here", "/home/user/Documents/a b.pdf"]);
        let s = send(
            SendMode::Move,
            &[
                "/home/user/x".into(),
                "/home/user/-rf".into(),
                "/home/user/y z".into(),
            ],
        );
        assert_eq!(
            s.args,
            [
                "send",
                "--move",
                "/home/user/x",
                "/home/user/-rf",
                "/home/user/y z"
            ]
        );
        assert_eq!(send(SendMode::Copy, &[]).args, ["send", "--copy"]);
    }

    /// A name that is not valid UTF-8 reaches the agent unchanged.
    #[cfg(target_os = "linux")]
    #[test]
    fn real_bytes_are_kept() {
        use std::os::unix::ffi::OsStrExt;
        let p = PathBuf::from(std::ffi::OsStr::from_bytes(b"/home/user/caf\xe9"));
        let s = send(SendMode::Copy, std::slice::from_ref(&p));
        assert_eq!(s.args[2].as_bytes(), b"/home/user/caf\xe9");
    }
}
