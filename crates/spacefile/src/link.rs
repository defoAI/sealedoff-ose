// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Puts a small Space file into a link, and reads it back.
//!
//! A link is `https://sealedoff.app/add#z1.` followed by the whole Space file, deflated and in
//! base64url. It can hold a card and a mark, but no programs or files. A browser does not send what
//! follows a `#` to the server.
//!
//! A link is not trusted more than a file: what it holds goes to the same reader, under the same
//! rules.
//!
//! Where it fits:
//! - Used by the maker's tool (`crates/tool/src/commands/share.rs`). The app does not open such
//!   links by itself yet.

use crate::code::{Code, Refusal, Where};
use data_encoding::BASE64URL_NOPAD;
use std::io::{Read, Write};

/// How a link begins. The page explains SealedOff to someone who does not have it.
pub const PAGE: &str = "https://sealedoff.app/add#";
/// How a link begins that opens an installed SealedOff directly.
pub const SCHEME: &str = "sealedoff://add#";
/// The version of the form that follows.
const FORM: &str = "z1.";
/// The longest link that is made, in characters. Some places where people paste links cut longer
/// ones off or refuse them.
pub const MAX_LINK: usize = 4096;
/// The largest Space file that a link may hold: a card, a mark and a head.
pub const MAX_FILE: u64 = (crate::card::MAX_CARD + crate::mark::MAX_MARK + 256) as u64;

/// Makes the link for the bytes of a Space file. If the link would be too long, returns by how many
/// characters; for a file that no link may hold, it is at least that many.
pub fn make(file: &[u8]) -> Result<String, usize> {
    if file.len() as u64 > MAX_FILE {
        return Err(file.len() - MAX_FILE as usize);
    }
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    z.write_all(file).expect("memory");
    let link = format!(
        "{PAGE}{FORM}{}",
        BASE64URL_NOPAD.encode(&z.finish().expect("memory"))
    );
    if link.len() > MAX_LINK {
        return Err(link.len() - MAX_LINK);
    }
    Ok(link)
}

/// Returns the bytes of the Space file in a link. They are not checked here, and must be read like
/// any other Space file.
pub fn read(link: &str) -> Result<Vec<u8>, Refusal> {
    let no = || Refusal::file(Code::NotASpaceFile);
    let link = link.trim();
    if link.len() > MAX_LINK {
        return Err(Refusal::new(Code::TooBig, Where::File, ""));
    }
    let rest = link
        .strip_prefix(PAGE)
        .or_else(|| link.strip_prefix(SCHEME))
        .ok_or_else(no)?;
    let packed = BASE64URL_NOPAD
        .decode(rest.strip_prefix(FORM).ok_or_else(no)?.as_bytes())
        .map_err(|_| no())?;
    let mut file = Vec::new();
    let mut z = flate2::read::DeflateDecoder::new(&packed[..]).take(MAX_FILE + 1);
    z.read_to_end(&mut file).map_err(|_| no())?;
    if file.len() as u64 > MAX_FILE {
        return Err(Refusal::new(Code::TooBig, Where::File, ""));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::tests::card;

    #[test]
    fn a_link_holds_a_space_file_and_reads_back() {
        let file =
            crate::container::write(Vec::new(), &card(), None, |_| unreachable!(), None).unwrap();
        let link = make(&file).unwrap();
        assert!(link.starts_with("https://sealedoff.app/add#z1.") && link.is_ascii());
        assert_eq!(read(&link).unwrap(), file);
        assert_eq!(read(&link.replace(PAGE, SCHEME)).unwrap(), file);
        assert_eq!(read(&format!("  {link}\n")).unwrap(), file);
    }

    #[test]
    fn what_is_not_a_link_or_too_much_for_one_is_refused() {
        for bad in [
            "",
            "https://sealedoff.app/add",
            "https://sealedoff.app.evil.example/add#z1.AAAA",
            "https://sealedoff.app/add#z2.AAAA",
            "https://sealedoff.app/add#z1.not base64!",
            "https://sealedoff.app/add#z1.AAAA",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        assert_eq!(
            read(&format!("{PAGE}{FORM}{}", "A".repeat(MAX_LINK)))
                .unwrap_err()
                .code,
            Code::TooBig
        );
        // A megabyte of zeros fits in about two thousand characters. It must not be inflated beyond
        // the size of a card.
        let zeros = crate::testing::deflated(&vec![0u8; 1 << 20]);
        let bomb = format!("{PAGE}{FORM}{}", BASE64URL_NOPAD.encode(&zeros));
        assert!(bomb.len() <= MAX_LINK, "{}", bomb.len());
        assert_eq!(read(&bomb).unwrap_err().code, Code::TooBig);
        // Random bytes that are too long for a link.
        let mut noise = crate::testing::Noise(0x2545_F491_4F6C_DD1D);
        let random: Vec<u8> = (0..4000).map(|_| noise.next() as u8).collect();
        assert!(make(&random).unwrap_err() > 0);
        // This file is small when deflated, but larger than what is read back from a link, so no
        // link is made.
        assert!(make(&vec![0u8; MAX_FILE as usize + 5]).is_err());
    }
}
