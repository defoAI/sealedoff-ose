// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Reads and writes Space files (`.sealedoff`): a Space as one file.
//!
//! A Space file holds a card (how the Space looks, which apps to build, what it asks for, its
//! maker's questions). It may also hold its maker's mark, the maker's own programs and a Space's
//! files. It never holds a key, a disk or an image: whoever adds one gets a Space under a key made
//! on their own Mac.
//!
//! The app, the Space's agent and the maker's tool all use this crate, so that a Space file means
//! the same thing in each. It has no engine, starts no VM and uses no network.
//! docs/space-file-format.md describes the format for other readers and writers.
//!
//! The files beside this one:
//!
//! - [`container`]: the file itself, and the check of all of it before any of it counts.
//! - [`card`]: the card, and the one list of what a Space file may ask for.
//! - [`words`]: which texts and website names a card may hold.
//! - [`seal`]: the password that locks a Space file.
//! - [`mark`]: the maker's signature.
//! - [`archive`]: packing files as files, and the one unpacker; `at.rs` has its system calls.
//! - [`code`]: the reasons to refuse a Space file, with the same codes and sentences everywhere.
//! - [`sheet`]: the lines that the app's Add sheet shows about a Space file.
//! - [`source`]: a maker's folder, which is packed and marked.
//! - [`link`]: a Space file that is small enough to be a link.
//! - `breaks.rs` and `testing.rs`: bad Space files on purpose, and helpers, for tests.
//!
//! Where it fits:
//! - The engine adds and saves Spaces with it (`crates/engine/src/spacefile.rs`), the agent unpacks
//!   a Space's files (`crates/guest-agent/src/home.rs`), and `crates/tool` is the maker's tool.
//! - Another program needs [`open`], [`Session`], the [`card`], the [`mark`],
//!   [`source::read_folder`] and the [`code`]s. What only SealedOff uses is public too and says so;
//!   it may change with SealedOff.
//!
//! Reading a Space file:
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut file = std::fs::File::open("Wiki.sealedoff")?;
//! // All of it is checked here: the card's rules, the mark, every part's hash.
//! let space = sealedoff_spacefile::open(&mut file, None)?;
//! println!("{} {}", space.card.name, space.card.version);
//! match &space.mark {
//!     Some(mark) => println!("marked by {}", mark.key.text()),
//!     None => println!("not marked"),
//! }
//! # Ok(())
//! # }
//! ```

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]
#![warn(missing_docs)]

#[cfg(not(unix))]
compile_error!("Space files are packed and unpacked with calls only macOS and Linux have");

pub mod archive;
#[doc(hidden)]
pub mod at;
#[cfg(feature = "breaks")]
pub mod breaks;
pub mod card;
pub mod code;
pub mod container;
pub mod link;
pub mod mark;
pub mod seal;
pub mod sheet;
pub mod source;
pub mod words;

pub use card::{Card, Part, PartKind, CONTRACT, FORMAT, NEWEST};
pub use code::{Code, Refusal, Said, Where};
pub use container::{open, Opened, Session};
pub use mark::{Key, Mark, SecretKey, WebsiteFile};

/// The file name ending of a Space file.
pub const ENDING: &str = "sealedoff";

/// Returns the SHA-256 of `bytes`, in hex as this format writes a hash.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(bytes))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(any(test, feature = "breaks"))]
mod testing;
