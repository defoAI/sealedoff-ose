// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Names everything SealedOff downloads from outside Alpine's repositories, and how each is
//! checked.
//!
//! A repository is held to its signing key, a download to its size and SHA-256. A builder refuses
//! anything else, so it also refuses a file that its publisher changed without changing the
//! address.
//!
//! To pin another version: download it from its address, run `shasum -a 256` and `stat -f %z` on
//! it, and compare with what the publisher lists, if it lists anything. Say here which of the two
//! was done, and when.
//!
//! Where it fits:
//! - `kits.rs` names these for the kits that need them, and `templates/prepare.rs` hands them to a
//!   build. The builder's agent downloads and checks them inside the builder VM.

use sealedoff_protocol::FetchForm;

/// A second apk repository. A builder reaches it only for a template that holds its kit. It is
/// tagged, so only the packages that a kit asks for by the tag (`name@tag`) can come from it.
pub struct Repo {
    /// The tag a kit writes after a package's name to take it from here.
    pub tag: &'static str,
    /// The address of the repository.
    pub url: &'static str,
    /// The one host name a builder may reach for this repository.
    pub host: &'static str,
    /// The key's file name in `/etc/apk/keys` (apk matches it to the index's signature).
    pub key_name: &'static str,
    /// The public key that signs the repository's index.
    pub key: &'static str,
    /// The key's SHA-256 as its publisher documents it (kits/README.md). A test compares the key
    /// with it.
    pub key_sha256: &'static str,
}

/// Anthropic's signed apk repository for Claude Code, its steady channel (about a week behind
/// the newest build, without builds with bad faults). Checked 2026-12-21: the index is signed
/// with this key, and packages come from this host without a redirect.
pub const ANTHROPIC: Repo = Repo {
    tag: "anthropic",
    url: "https://downloads.claude.ai/claude-code/apk/stable",
    host: "downloads.claude.ai",
    key_name: "claude-code.rsa.pub",
    key: include_str!("../kits/claude-code.rsa.pub"),
    key_sha256: "395759c1f7449ef4cdef305a42e820f3c766d6090d142634ebdb049f113168b6",
};

/// The hosts GitHub serves a release's files from: `github.com` redirects to one of the other two,
/// whichever it chooses. On 2026-12-21 that was `release-assets`; `objects` is the older one, kept
/// so that a build does not fail if GitHub uses it again.
const GITHUB_RELEASE: &[&str] = &[
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];

/// A file a kit downloads: one release, from one address, held to its size and SHA-256. A builder
/// reaches the hosts named here only for a template that holds the kit.
pub struct Fetch {
    /// The name the builder keeps the file under.
    pub name: &'static str,
    /// The one address it comes from.
    pub url: &'static str,
    /// The hash and the size in bytes that the download must have.
    pub sha256: &'static str,
    pub size: u64,
    /// The host names a builder may reach for this file: the address's own, and those it redirects
    /// to.
    pub hosts: &'static [&'static str],
    /// What the file is: an archive to unpack, a program, or data.
    pub form: FetchForm,
}

/// VSCodium's server for Alpine on Arm (musl), the web build: VS Code's open code without
/// Microsoft's marks, telemetry or marketplace (extensions come from Open VSX). Checked
/// 2026-12-21: release 1.143.17232 of 2026-10-28; the `.sha256` file beside it, by its publisher,
/// and this download agree.
pub const VSCODIUM: Fetch = Fetch {
    name: "vscodium",
    url: "https://github.com/VSCodium/vscodium/releases/download/1.143.17232/vscodium-reh-web-alpine-arm64-1.143.17232.tar.gz",
    sha256: "bfb155fb897a3162913b4a27c1710952191500a1e53cc0454364171d1b936581",
    size: 102_550_126,
    hosts: GITHUB_RELEASE,
    form: FetchForm::Archive,
};

/// Pi-hole's own resolver, as its makers release it: one static program. Checked
/// 2026-12-24: release v6.9.1 of 2026-12-20, the digest GitHub lists and this download agree.
pub const PIHOLE_FTL: Fetch = Fetch {
    name: "pihole-ftl",
    url: "https://github.com/pi-hole/FTL/releases/download/v6.9.1/pihole-FTL-arm64",
    sha256: "eb8be626d709ccf0398ee444a277c292c9c49d77d4925fbcf64ee0d95b38728d",
    size: 29_959_529,
    hosts: GITHUB_RELEASE,
    form: FetchForm::Program,
};

/// The layout of Pi-hole's database: a file of the `pi-hole` repository, at its tag v6.7 (its
/// releases are numbered apart from the resolver's). Pinned 2026-12-24 with the resolver above. It
/// was not compared with a digest from the publisher: this is the hash of the file as it was
/// downloaded then.
pub const PIHOLE_SCHEMA: Fetch = Fetch {
    name: "pihole-schema",
    url: "https://raw.githubusercontent.com/pi-hole/pi-hole/v6.7/advanced/Templates/gravity.db.sql",
    sha256: "e068c931bcc2600438b63479fcd4f2a8d57d94b7c492b83da740459abb07e788",
    size: 8_151,
    hosts: &["raw.githubusercontent.com"],
    form: FetchForm::Data,
};

/// The list Pi-hole starts with everywhere, StevenBlack's (MIT), release 3.16.138 of 2026-12-18:
/// names of ads, trackers and known malware. Pinned 2026-12-24. It was not compared with a digest
/// from the publisher: this is the hash of the file as it was downloaded then.
pub const PIHOLE_LIST: Fetch = Fetch {
    name: "pihole-list",
    url: "https://raw.githubusercontent.com/StevenBlack/hosts/3.16.138/hosts",
    sha256: "28f17709a4aaa2de035dc7f8e33d7bb504c32364ef599ce0d1d2c87174571c1a",
    size: 2_768_677,
    hosts: &["raw.githubusercontent.com"],
    form: FetchForm::Data,
};

impl Fetch {
    /// Returns this download as the message that a builder gets.
    pub fn message(&self) -> sealedoff_protocol::KitFetch {
        sealedoff_protocol::KitFetch {
            name: self.name.into(),
            url: self.url.into(),
            sha256: self.sha256.into(),
            size: self.size,
            form: self.form,
        }
    }
}
