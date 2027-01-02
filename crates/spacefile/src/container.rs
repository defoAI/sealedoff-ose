// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Reads and writes the file as a whole: a first line that anyone can read, a head, and then the
//! parts.
//!
//! ```text
//! SealedOff Space file. Open it with SealedOff: https://sealedoff.app\n
//! "SOSF"  format u16  lock u8         0: not locked   1: locked with a password
//!         cost u8  salt 16  check 32  only when locked
//! then, sealed as one body when locked (seal.rs):
//!   kind u8  length u64  bytes        1 card   2 mark   3 programs   4 files
//! ```
//!
//! Numbers are little-endian. The card is the first part and names the size and hash of the
//! programs and the files. The mark, if there is one, comes directly after the card. The file ends
//! where its last part ends. No part is ever skipped: a kind that this format does not know refuses
//! the whole file.
//!
//! How it works:
//! 1. [`Session::begin`] reads the head and tries the password.
//! 2. [`Session::check`] reads everything: the card and its rules, the mark, and the size and hash
//!    of each part. Only then does anything in the file count.
//! 3. [`write()`] writes a Space file from a card, a mark and its parts.
//!
//! Where it fits:
//! - The engine and the maker's tool open every Space file here. `source.rs` writes a maker's.
//! - The card is read by `card.rs`, the mark by `mark.rs`, and `seal.rs` seals and opens the body.

use crate::card::{Card, PartKind, MAX_CARD, NEWEST};
use crate::code::{Code, Refusal, Where};
use crate::hex;
use crate::mark::{Mark, MAX_MARK};
use crate::seal::{self, Cost, Keys, Opener, Sealer, CHECK, SALT};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Seek, SeekFrom, Write};

/// The first line of every Space file, for someone who opens it as text.
pub const FIRST_LINE: &[u8] =
    b"SealedOff Space file. Open it with SealedOff: https://sealedoff.app\n";
/// The bytes after the first line.
pub const MAGIC: &[u8; 4] = b"SOSF";

/// The kinds of part, as their first byte says.
pub(crate) const CARD: u8 = 1;
pub(crate) const MARK: u8 = 2;
pub(crate) const PROGRAMS: u8 = 3;
pub(crate) const FILES: u8 = 4;
/// 5 is kept for a licence. The start-up script comes before the files, whatever its number is.
pub(crate) const STARTUP: u8 = 6;
/// How much of the first line a file must have to count as a Space file that was cut off: the
/// product's name. Many files begin with fewer of these bytes.
const CUT_AFTER: usize = b"SealedOff".len();
/// Returns whether this kind is reserved for later formats (5 is a licence). Such a part needs a newer
/// SealedOff, and is no damage.
fn kept(kind: u8) -> bool {
    (5..=31).contains(&kind) && kind != STARTUP
}

/// Returns the byte that stands for this kind of part.
fn kind_byte(k: PartKind) -> u8 {
    match k {
        PartKind::Programs => PROGRAMS,
        PartKind::Startup => STARTUP,
        PartKind::Files => FILES,
    }
}

/// The head of a Space file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Head {
    pub format: u16,
    /// How the file is locked; `None` if it is not.
    pub locked: Option<Locked>,
    /// Every byte before the body. Each sealed piece is bound to them.
    pub bytes: Vec<u8>,
}

/// What the head of a locked file says: how the password is stretched, and the value that
/// recognises a wrong one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Locked {
    pub cost: Cost,
    pub salt: [u8; SALT],
    pub check: [u8; CHECK],
}

impl Head {
    /// Makes the head of a file without a password.
    pub(crate) fn clear(format: u16) -> Head {
        let mut bytes = FIRST_LINE.to_vec();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&format.to_le_bytes());
        bytes.push(0);
        Head {
            format,
            locked: None,
            bytes,
        }
    }

    /// Makes the head of a file with a password.
    pub(crate) fn locked(format: u16, cost: Cost, salt: [u8; SALT], check: [u8; CHECK]) -> Head {
        let mut bytes = FIRST_LINE.to_vec();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&format.to_le_bytes());
        bytes.push(1);
        bytes.push(cost.byte());
        bytes.extend_from_slice(&salt);
        bytes.extend_from_slice(&check);
        Head {
            format,
            locked: Some(Locked { cost, salt, check }),
            bytes,
        }
    }

    /// Reads a head. A file that is not a Space file and one that ends inside its head are refused
    /// with different codes.
    pub fn read(from: &mut impl Read) -> Result<Head, Refusal> {
        let no = |code| Refusal::new(code, Where::Head, "");
        let mut bytes = Vec::with_capacity(FIRST_LINE.len() + 7 + 1 + SALT + CHECK);
        let mut take = |n: usize, bytes: &mut Vec<u8>| -> Result<usize, Refusal> {
            let at = bytes.len();
            bytes.resize(at + n, 0);
            let mut got = 0;
            while got < n {
                match from.read(&mut bytes[at + got..]) {
                    Ok(0) => break,
                    Ok(k) => got += k,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return Err(no(Code::ReaderEnded)),
                }
            }
            bytes.truncate(at + got);
            Ok(got)
        };
        let n = take(FIRST_LINE.len() + MAGIC.len(), &mut bytes)?;
        let whole = [FIRST_LINE, MAGIC].concat();
        if bytes != whole {
            // If the bytes are right as far as they go, the file was cut off. Otherwise it is not a
            // Space file.
            let cut = n < whole.len() && n >= CUT_AFTER && whole.starts_with(&bytes);
            return Err(no(if cut {
                Code::CutOff
            } else {
                Code::NotASpaceFile
            }));
        }
        if take(3, &mut bytes)? != 3 {
            return Err(no(Code::CutOff));
        }
        let at = bytes.len() - 3;
        let format = u16::from_le_bytes([bytes[at], bytes[at + 1]]);
        if format == 0 {
            return Err(no(Code::NotASpaceFile));
        }
        if format > NEWEST {
            return Err(no(Code::NewerFormat));
        }
        let locked = match bytes[at + 2] {
            0 => None,
            1 => {
                if take(1 + SALT + CHECK, &mut bytes)? != 1 + SALT + CHECK {
                    return Err(no(Code::CutOff));
                }
                let rest = &bytes[at + 3..];
                let cost = Cost::from_byte(rest[0]).ok_or_else(|| no(Code::Cost))?;
                Some(Locked {
                    cost,
                    salt: rest[1..1 + SALT].try_into().expect("16 bytes"),
                    check: rest[1 + SALT..].try_into().expect("32 bytes"),
                })
            }
            // A later format could have another cost, so an unknown one has a code of its own.
            _ => return Err(no(Code::Cost)),
        };
        Ok(Head {
            format,
            locked,
            bytes,
        })
    }
}

// ---- writing ------------------------------------------------------------------------------

/// The body that is being written, sealed or not.
enum Body<W: Write> {
    Clear(W),
    Sealed(Box<Sealer<W>>),
}

impl<W: Write> Write for Body<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Body::Clear(w) => w.write(buf),
            Body::Sealed(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes the kind and the length of a part.
fn part_header(out: &mut impl Write, kind: u8, len: u64) -> io::Result<()> {
    out.write_all(&[kind])?;
    out.write_all(&len.to_le_bytes())
}

/// Writes a Space file.
///
/// `part` returns each part that the card promises, in the card's order. If a part has another
/// length or hash than the card says, writing fails and the file is not complete. With a password,
/// everything after the head is sealed under a new salt.
pub fn write<W: Write>(
    mut out: W,
    card: &Card,
    mark: Option<&Mark>,
    mut part: impl FnMut(PartKind) -> io::Result<Box<dyn Read>>,
    password: Option<(&str, Cost)>,
) -> io::Result<W> {
    // The head, and the way in which the body is written.
    let mut body = match password {
        None => {
            out.write_all(&Head::clear(card.format).bytes)?;
            Body::Clear(out)
        }
        Some((password, cost)) => {
            let mut salt = [0u8; SALT];
            getrandom::fill(&mut salt).map_err(|e| io::Error::other(e.to_string()))?;
            let keys = Keys::derive(password, &salt, cost);
            let head = Head::locked(card.format, cost, salt, keys.check);
            out.write_all(&head.bytes)?;
            Body::Sealed(Box::new(Sealer::new(out, &keys, &head.bytes)))
        }
    };
    // The card, and the mark directly after it.
    let bytes = card.to_bytes();
    part_header(&mut body, CARD, bytes.len() as u64)?;
    body.write_all(&bytes)?;
    if let Some(m) = mark {
        let bytes = m.to_bytes();
        part_header(&mut body, MARK, bytes.len() as u64)?;
        body.write_all(&bytes)?;
    }
    // The parts, each compared with what the card promises.
    for p in &card.parts {
        part_header(&mut body, kind_byte(p.kind), p.size)?;
        let mut from = part(p.kind)?;
        let mut hash = Sha256::new();
        let mut left = p.size;
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if n as u64 > left {
                return Err(io::Error::other("a part is longer than its card says"));
            }
            left -= n as u64;
            hash.update(&buf[..n]);
            body.write_all(&buf[..n])?;
        }
        if left != 0 || hex(&hash.finalize()) != p.sha256 {
            return Err(io::Error::other("a part is not what its card says"));
        }
    }
    match body {
        Body::Clear(mut w) => {
            w.flush()?;
            Ok(w)
        }
        Body::Sealed(s) => s.finish(),
    }
}

// ---- reading ------------------------------------------------------------------------------

/// A whole Space file that has been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    /// The card, which keeps every rule.
    pub card: Card,
    /// The card's bytes.
    pub card_bytes: Vec<u8>,
    /// The SHA-256 of those bytes, by which a Space's record remembers the card.
    pub card_sha256: String,
    /// The mark, which fits the card.
    pub mark: Option<Mark>,
    /// The cost of its password; `None` if it was not locked.
    pub locked: Option<Cost>,
    /// The size of the file in bytes.
    pub size: u64,
    /// The SHA-256 of the whole file.
    pub sha256: String,
}

/// A reader that hashes and counts everything that passes through it.
struct Hashed<R: Read> {
    /// The reader behind it.
    from: R,
    hash: Sha256,
    size: u64,
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(buf)?;
        self.hash.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }
}

/// The body that is being read, sealed or not.
enum Stream<R: Read> {
    Clear(R),
    Sealed(Box<Opener<R>>),
}

impl<R: Read> Read for Stream<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Clear(r) => r.read(buf),
            Stream::Sealed(o) => o.read(buf),
        }
    }
}

/// A Space file whose head was read and, if it is locked, whose password was right.
///
/// The password is stretched only once, when the session begins, so the file can be read again
/// quickly.
pub struct Session {
    pub(crate) head: Head,
    /// The keys that the password gave; `None` if the file is not locked.
    keys: Option<Keys>,
    /// Whether the file is about to be marked. Its card is then read as that of a marked file, and
    /// a mark that it already has is not checked, because it will be replaced.
    signing: bool,
}

/// What the body holds before the programs and the files.
struct Front {
    card_bytes: Vec<u8>,
    card: Card,
    mark: Option<Mark>,
    /// The header of the part after them, which was read already.
    next: Option<(u8, u64)>,
}

/// Fills `buf`, or refuses `part`.
fn read_exact(from: &mut impl Read, buf: &mut [u8], part: Where) -> Result<(), Refusal> {
    from.read_exact(buf).map_err(|e| seal::refusal_of(&e, part))
}

/// Reads the kind and the length of the next part. Returns `None` at the end of the file.
fn header(from: &mut impl Read, part: Where) -> Result<Option<(u8, u64)>, Refusal> {
    let mut kind = [0u8; 1];
    loop {
        match from.read(&mut kind) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(seal::refusal_of(&e, part)),
        }
    }
    let mut len = [0u8; 8];
    read_exact(from, &mut len, part)?;
    Ok(Some((kind[0], u64::from_le_bytes(len))))
}

/// Returns the refusal for a part that does not belong at its place: either it is from a later
/// format, or the file was put together wrongly.
fn stray(kind: u8, part: Where) -> Refusal {
    let code = if kept(kind) {
        Code::PartUnknown
    } else {
        Code::PartsOutOfOrder
    };
    Refusal::new(code, part, "")
}

impl Session {
    /// Reads the head of `from`, which must be at its start. For a locked file, stretches
    /// `password` and compares the result with the head.
    pub fn begin(from: &mut impl Read, password: Option<&str>) -> Result<Session, Refusal> {
        let head = Head::read(from)?;
        let keys = match (&head.locked, password) {
            (None, _) => None,
            (Some(_), None) => return Err(Refusal::new(Code::PasswordNeeded, Where::Head, "")),
            (Some(l), Some(p)) => {
                let keys = Keys::derive(p, &l.salt, l.cost);
                if !seal::same(&keys.check, &l.check) {
                    return Err(Refusal::new(Code::WrongPassword, Where::Head, ""));
                }
                Some(keys)
            }
        };
        Ok(Session {
            head,
            keys,
            signing: false,
        })
    }

    /// Begins like [`Self::begin`], for a file that is about to be marked. The card may then hold
    /// what only a marked file may have, and the present mark is not checked.
    pub fn begin_to_sign(from: &mut impl Read, password: Option<&str>) -> Result<Session, Refusal> {
        let mut s = Self::begin(from, password)?;
        s.signing = true;
        Ok(s)
    }

    /// Returns the bytes of one part, read from the file again, so that the Space file can be
    /// written anew. Call this only for a file that passed [`Self::check`].
    pub fn part<R: Read + Seek + 'static>(
        &self,
        mut from: R,
        card: &Card,
        kind: PartKind,
    ) -> io::Result<Box<dyn Read>> {
        from.seek(SeekFrom::Start(self.head.bytes.len() as u64))?;
        let mut body = self.body(from);
        // Go through the parts, and skip those before the one that is wanted.
        let skip = |body: &mut Stream<R>, n: u64| -> io::Result<()> {
            if io::copy(&mut body.take(n), &mut io::sink())? != n {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            Ok(())
        };
        let next = |body: &mut Stream<R>| -> io::Result<(u8, u64)> {
            let mut h = [0u8; 9];
            body.read_exact(&mut h)?;
            Ok((
                h[0],
                u64::from_le_bytes(h[1..].try_into().expect("8 bytes")),
            ))
        };
        loop {
            let (k, len) = next(&mut body)?;
            if k == kind_byte(kind) {
                if card.part(kind).is_none_or(|p| p.size != len) {
                    return Err(io::Error::other("not the part the card promises"));
                }
                return Ok(Box::new(body.take(len)));
            }
            skip(&mut body, len)?;
        }
    }

    /// Returns the body of the file as a reader, which opens the seal if there is one.
    fn body<R: Read>(&self, from: R) -> Stream<R> {
        match &self.keys {
            None => Stream::Clear(from),
            Some(k) => Stream::Sealed(Box::new(Opener::new(from, k, &self.head.bytes))),
        }
    }

    /// Reads and checks the card and the mark.
    fn front(&self, body: &mut impl Read) -> Result<Front, Refusal> {
        match header(body, Where::Card)? {
            Some((CARD, len)) if len <= MAX_CARD as u64 && len > 0 => {
                let mut card_bytes = vec![0u8; len as usize];
                read_exact(body, &mut card_bytes, Where::Card)?;
                // The mark, if the next part is one.
                let mut next = header(body, Where::Card)?;
                let mut mark = None;
                if let Some((MARK, len)) = next {
                    if len > MAX_MARK as u64 || len == 0 {
                        return Err(Refusal::new(Code::MarkNotRead, Where::Mark, ""));
                    }
                    let mut bytes = vec![0u8; len as usize];
                    read_exact(body, &mut bytes, Where::Mark)?;
                    mark = Some(Mark::read(&bytes)?);
                    next = header(body, Where::Mark)?;
                }
                // The card's rules depend on whether there is a mark, so both are checked now.
                let card = Card::read(&card_bytes, mark.is_some() || self.signing)?;
                if card.format != self.head.format {
                    return Err(Refusal::new(Code::NewerFormat, Where::Card, "format"));
                }
                if let (Some(m), false) = (&mark, self.signing) {
                    m.check(&card_bytes, self.head.format, &card.id)?;
                }
                Ok(Front {
                    card_bytes,
                    card,
                    mark,
                    next,
                })
            }
            Some((CARD, _)) => Err(Refusal::new(Code::TooBig, Where::Card, "")),
            Some((kind, _)) => Err(stray(kind, Where::Card)),
            None => Err(Refusal::new(Code::CutOff, Where::Card, "")),
        }
    }

    /// Reads the parts that the card promises, up to the end of the file. Each must have the right
    /// kind, length and hash.
    ///
    /// `give` receives the bytes of a part as they are read. They only count once this function has
    /// returned without a refusal.
    fn parts(
        &self,
        body: &mut impl Read,
        front: &Front,
        mut give: impl FnMut(PartKind, &[u8]) -> io::Result<()>,
    ) -> Result<(), Refusal> {
        let mut next = front.next;
        let mut buf = vec![0u8; 64 << 10];
        for p in &front.card.parts {
            let part = p.kind.part();
            // The part must be the one that the card promises next, with the same length.
            match next {
                Some((kind, len)) if kind == kind_byte(p.kind) => {
                    if len != p.size {
                        return Err(Refusal::new(Code::PartDiffers, part, "size"));
                    }
                }
                Some((kind, _)) => return Err(stray(kind, part)),
                None => return Err(Refusal::new(Code::CutOff, part, "")),
            }
            // Pass its bytes on, and compare their hash at the end.
            let mut hash = Sha256::new();
            let mut left = p.size;
            while left > 0 {
                let want = (buf.len() as u64).min(left) as usize;
                read_exact(body, &mut buf[..want], part)?;
                hash.update(&buf[..want]);
                give(p.kind, &buf[..want])
                    .map_err(|_| Refusal::new(Code::ReaderEnded, part, ""))?;
                left -= want as u64;
            }
            if hex(&hash.finalize()) != p.sha256 {
                return Err(Refusal::new(Code::PartDiffers, part, "sha256"));
            }
            next = header(body, part)?;
        }
        match next {
            None => Ok(()),
            Some((kind, _)) => Err(stray(kind, Where::File)),
        }
    }

    /// Checks the whole Space file: the card and its rules, the mark, the size and hash of every
    /// part, and that nothing follows. The file is read from its start.
    pub fn check<R: Read + Seek>(&self, from: &mut R) -> Result<Opened, Refusal> {
        self.read(from, |_, _| Ok(()))
    }

    /// Checks the file like [`Self::check`], and passes the bytes of each part to `give` as they
    /// are read. They only count if this returns without a refusal.
    pub fn read<R: Read + Seek>(
        &self,
        from: &mut R,
        give: impl FnMut(PartKind, &[u8]) -> io::Result<()>,
    ) -> Result<Opened, Refusal> {
        let ended = |_| Refusal::file(Code::ReaderEnded);
        from.seek(SeekFrom::Start(0)).map_err(ended)?;
        let mut all = Hashed {
            from,
            hash: Sha256::new(),
            size: 0,
        };
        // Read the head again. It is part of the file's hash, and it must still be the same.
        let head = Head::read(&mut all)?;
        if head != self.head {
            return Err(Refusal::file(Code::FileChanged));
        }
        let front;
        {
            let mut body = self.body(&mut all);
            front = self.front(&mut body)?;
            self.parts(&mut body, &front, give)?;
        }
        Ok(Opened {
            card_sha256: hex(&Sha256::digest(&front.card_bytes)),
            card: front.card,
            card_bytes: front.card_bytes,
            mark: front.mark,
            locked: self.head.locked.map(|l| l.cost),
            size: all.size,
            sha256: hex(&all.hash.finalize()),
        })
    }
}

/// Opens and checks a whole Space file in one step.
pub fn open<R: Read + Seek>(from: &mut R, password: Option<&str>) -> Result<Opened, Refusal> {
    from.seek(SeekFrom::Start(0))
        .map_err(|_| Refusal::file(Code::ReaderEnded))?;
    Session::begin(from, password)?.check(from)
}

/// Opens and checks a Space file like [`open`], for the maker's tool. Returns the session as well.
///
/// On failure it returns every rule that the card breaks. For a mistake in the file around the card
/// it returns only the first.
pub fn check_all<R: Read + Seek>(
    from: &mut R,
    password: Option<&str>,
) -> Result<(Session, Opened), Vec<Refusal>> {
    from.seek(SeekFrom::Start(0))
        .map_err(|_| vec![Refusal::file(Code::ReaderEnded)])?;
    let s = Session::begin(from, password).map_err(|r| vec![r])?;
    match s.check(from) {
        Ok(opened) => Ok((s, opened)),
        Err(first) if first.part != Where::Card => Err(vec![first]),
        Err(first) => {
            // The file was in order up to the card, so read the card again to find everything that
            // is wrong with it.
            let all = (|| {
                let body = s.head.bytes.len() as u64;
                from.seek(SeekFrom::Start(body)).ok()?;
                let mut body = s.body(&mut *from);
                let (_, len) = header(&mut body, Where::Card).ok()??;
                let mut bytes = vec![0u8; len.min(MAX_CARD as u64) as usize];
                body.read_exact(&mut bytes).ok()?;
                let marked = matches!(header(&mut body, Where::Card), Ok(Some((MARK, _))));
                Some(Card::read_all(&bytes, marked).1)
            })();
            Err(match all {
                Some(a) if !a.is_empty() => a,
                _ => vec![first],
            })
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::archive::{pack_dir, Times};
    use crate::card::tests::card;
    use crate::card::Part;
    use crate::mark::SecretKey;
    use crate::testing::Noise;
    use std::io::Cursor;

    /// The password of the locked files in these tests.
    pub(crate) const PASSWORD: &str = "correct horse battery staple fig";

    /// Makes a Space file with files in it, as the tool writes one.
    pub(crate) fn file_with(password: Option<&str>, marked: bool) -> (Vec<u8>, Card) {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("docs")).unwrap();
        std::fs::write(d.path().join("docs/note.txt"), vec![b'n'; 150_000]).unwrap();
        let (bytes, packed) = pack_dir(
            d.path(),
            Vec::new(),
            PartKind::Files,
            Times::Reproducible,
            &[],
        )
        .unwrap();
        let mut c = card();
        c.parts = vec![Part {
            kind: PartKind::Files,
            size: bytes.len() as u64,
            sha256: hex(&Sha256::digest(&bytes)),
            entries: packed.entries,
            bytes: packed.bytes,
        }];
        let mark = marked.then(|| SecretKey::from_seed(&[1; 32]).mark(&c.to_bytes(), c.format));
        let out = write(
            Vec::new(),
            &c,
            mark.as_ref(),
            |_| Ok(Box::new(Cursor::new(bytes.clone()))),
            password.map(|p| (p, Cost::Standard)),
        )
        .unwrap();
        (out, c)
    }

    fn code(bytes: &[u8], password: Option<&str>) -> Code {
        open(&mut Cursor::new(bytes), password).unwrap_err().code
    }

    #[test]
    fn a_space_file_reads_back_as_it_was_written() {
        let (bytes, c) = file_with(None, true);
        assert!(bytes.starts_with(b"SealedOff Space file. Open it with SealedOff: https://sealedoff.app\nSOSF\x01\x00\x00"));
        let o = open(&mut Cursor::new(&bytes), None).unwrap();
        assert_eq!(o.card, c);
        assert_eq!(o.mark.unwrap().key, SecretKey::from_seed(&[1; 32]).public());
        assert_eq!((o.size, o.locked), (bytes.len() as u64, None));
        assert_eq!(o.sha256, hex(&Sha256::digest(&bytes)));
        // A file without a mark, and one with nothing but a card.
        let (bytes, _) = file_with(None, false);
        assert!(open(&mut Cursor::new(&bytes), None).unwrap().mark.is_none());
        let small = write(Vec::new(), &card(), None, |_| unreachable!(), None).unwrap();
        assert_eq!(open(&mut Cursor::new(&small), None).unwrap().card, card());
    }

    #[test]
    fn a_locked_space_file_opens_only_with_its_password_and_shows_nothing_before() {
        let (bytes, c) = file_with(Some(PASSWORD), true);
        let o = open(&mut Cursor::new(&bytes), Some(PASSWORD)).unwrap();
        assert_eq!((o.card, o.locked), (c.clone(), Some(Cost::Standard)));
        assert_eq!(code(&bytes, None), Code::PasswordNeeded);
        assert_eq!(
            code(&bytes, Some("correct horse battery staple fog")),
            Code::WrongPassword
        );
        // Nothing of the card can be read in the file: not its name, id, apps or websites.
        let after_head = &bytes[FIRST_LINE.len() + 8 + SALT + CHECK..];
        for word in [
            &b"Acme"[..],
            b"example.acme",
            b"python3",
            b"api.acme",
            b"note.txt",
            b"\"format\"",
        ] {
            assert!(!after_head.windows(word.len()).any(|w| w == word));
        }
        // Locking the same Space file twice gives a new salt and so a new key, and no piece is the
        // same.
        let (again, _) = file_with(Some(PASSWORD), true);
        assert_ne!(
            bytes[FIRST_LINE.len() + 8..FIRST_LINE.len() + 8 + SALT],
            again[FIRST_LINE.len() + 8..FIRST_LINE.len() + 8 + SALT]
        );
        assert_ne!(bytes[bytes.len() - 64..], again[again.len() - 64..]);
    }

    #[test]
    fn what_is_not_a_space_file_is_said_as_that() {
        assert_eq!(code(b"", None), Code::NotASpaceFile);
        assert_eq!(
            code(b"PK\x03\x04 a zip archive, renamed", None),
            Code::NotASpaceFile
        );
        assert_eq!(code(&[0u8; 4096], None), Code::NotASpaceFile);
        let (bytes, _) = file_with(None, false);
        let mut other = bytes.clone();
        other[3] = b'X';
        assert_eq!(code(&other, None), Code::NotASpaceFile);
        let mut format0 = bytes.clone();
        format0[FIRST_LINE.len() + 4] = 0;
        assert_eq!(code(&format0, None), Code::NotASpaceFile);
        let mut newer = bytes.clone();
        newer[FIRST_LINE.len() + 4] = 2;
        assert_eq!(code(&newer, None), Code::NewerFormat);
        let mut lock = bytes.clone();
        lock[FIRST_LINE.len() + 6] = 7;
        assert_eq!(code(&lock, None), Code::Cost);
        let (locked, _) = file_with(Some(PASSWORD), false);
        let mut cost = locked.clone();
        cost[FIRST_LINE.len() + 7] = 0;
        assert_eq!(code(&cost, Some(PASSWORD)), Code::Cost);
        cost[FIRST_LINE.len() + 7] = 3;
        assert_eq!(code(&cost, Some(PASSWORD)), Code::Cost);
    }

    #[test]
    fn a_space_file_cut_off_anywhere_is_incomplete_or_refused() {
        let (bytes, _) = file_with(None, true);
        for cut in [
            9,
            40,
            FIRST_LINE.len(),
            FIRST_LINE.len() + 5,
            FIRST_LINE.len() + 7,
            FIRST_LINE.len() + 12,
            300,
            bytes.len() - 1,
        ] {
            assert_eq!(code(&bytes[..cut], None), Code::CutOff, "{cut}");
        }
        // Cut off after the card and the mark: the files that the card promises are missing.
        let no_files = write(Vec::new(), &card(), None, |_| unreachable!(), None).unwrap();
        let (with_files, _) = file_with(None, false);
        assert_eq!(code(&with_files[..no_files.len() + 80], None), Code::CutOff);
        let (locked, _) = file_with(Some(PASSWORD), true);
        for cut in [
            FIRST_LINE.len() + 20,
            FIRST_LINE.len() + 8 + SALT + CHECK,
            locked.len() - 1,
            locked.len() - 20,
        ] {
            let c = code(&locked[..cut], Some(PASSWORD));
            assert!(matches!(c, Code::CutOff | Code::SealBroken), "{cut}: {c:?}");
        }
    }

    #[test]
    fn a_byte_changed_anywhere_refuses_the_file() {
        let (clear, _) = file_with(None, true);
        let (locked, _) = file_with(Some(PASSWORD), true);
        for (bytes, password) in [(&clear, None), (&locked, Some(PASSWORD))] {
            // The password is stretched only once here. A changed salt or check is tried separately
            // below.
            let session = Session::begin(&mut Cursor::new(bytes), password).unwrap();
            let step = (bytes.len() / 97).max(1);
            for at in (0..bytes.len()).step_by(step).chain([bytes.len() - 1]) {
                let mut bad = bytes.to_vec();
                bad[at] ^= 0x20;
                assert!(session.check(&mut Cursor::new(&bad)).is_err(), "byte {at}");
            }
        }
        for at in [FIRST_LINE.len() + 8, FIRST_LINE.len() + 8 + SALT] {
            let mut bad = locked.clone();
            bad[at] ^= 1;
            assert_eq!(code(&bad, Some(PASSWORD)), Code::WrongPassword);
        }
    }

    #[test]
    fn parts_are_each_there_once_in_order_and_nothing_follows() {
        let (bytes, c) = file_with(None, false);
        let card_len = c.to_bytes().len();
        let files_at = FIRST_LINE.len() + 7 + 9 + card_len;
        let (front, files) = bytes.split_at(files_at);
        let with = |tail: &[u8]| [front, tail].concat();
        // The files part twice, bytes after the end, a part of a later format, and a second card.
        assert_eq!(
            code(&with(&[files, files].concat()), None),
            Code::PartsOutOfOrder
        );
        assert_eq!(
            code(&with(&[files, b"\0more than a header"].concat()), None),
            Code::PartsOutOfOrder
        );
        assert_eq!(
            code(&with(&[files, b"\0more"].concat()), None),
            Code::CutOff
        );
        assert_eq!(
            code(
                &with(&[files, &[5u8, 0, 0, 0, 0, 0, 0, 0, 0]].concat()),
                None
            ),
            Code::PartUnknown
        );
        let mut second_card = vec![CARD];
        second_card.extend_from_slice(&(card_len as u64).to_le_bytes());
        second_card.extend_from_slice(&c.to_bytes());
        assert_eq!(
            code(&with(&[&second_card[..], files].concat()), None),
            Code::PartsOutOfOrder
        );
        // Programs where the files should be, and a length other than the card's.
        let mut wrong_kind = files.to_vec();
        wrong_kind[0] = PROGRAMS;
        assert_eq!(code(&with(&wrong_kind), None), Code::PartsOutOfOrder);
        let mut longer = files.to_vec();
        longer[1] = longer[1].wrapping_add(1);
        assert_eq!(code(&with(&longer), None), Code::PartDiffers);
        // A file that does not begin with a card.
        let mut no_card = bytes.clone();
        no_card[FIRST_LINE.len() + 7] = FILES;
        assert_eq!(code(&no_card, None), Code::PartsOutOfOrder);
        let mut big = bytes.clone();
        big[FIRST_LINE.len() + 8..FIRST_LINE.len() + 16].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(code(&big, None), Code::TooBig);
    }

    #[test]
    fn a_card_changed_after_it_was_marked_is_said_as_changed() {
        let (bytes, c) = file_with(None, true);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(text.contains("Acme Terminal"));
        // Another name of the same length: every hash is still right, but the mark is not.
        let bad = bytes
            .windows(13)
            .position(|w| w == b"Acme Terminal")
            .map(|at| {
                let mut b = bytes.clone();
                b[at..at + 13].copy_from_slice(b"Acme Terminus");
                b
            })
            .unwrap();
        assert_eq!(code(&bad, None), Code::MarkBroken);
        // A Space file that needs a mark is refused when the mark is taken away.
        let mut needs = c.clone();
        needs.questions = vec![crate::card::Question {
            id: "token".into(),
            kind: crate::card::QuestionKind::Secret,
            label: "Your token".into(),
            help: None,
            default: None,
            choices: vec![],
            optional: false,
        }];
        needs.parts.clear();
        let unmarked = write(Vec::new(), &needs, None, |_| unreachable!(), None).unwrap();
        assert_eq!(code(&unmarked, None), Code::NeedsMark);
        // A mark that was made for another card.
        let other = SecretKey::from_seed(&[1; 32]).mark(b"another card", 1);
        let wrong = write(Vec::new(), &needs, Some(&other), |_| unreachable!(), None).unwrap();
        assert_eq!(code(&wrong, None), Code::MarkBroken);
    }

    #[test]
    fn a_part_that_is_not_what_the_card_says_is_never_written() {
        let mut c = card();
        c.parts = vec![Part {
            kind: PartKind::Files,
            size: 4,
            sha256: hex(&Sha256::digest(b"good")),
            entries: 0,
            bytes: 0,
        }];
        let try_with =
            |bytes: &'static [u8]| write(Vec::new(), &c, None, move |_| Ok(Box::new(bytes)), None);
        assert!(try_with(b"good").is_ok());
        assert!(try_with(b"evil").is_err());
        assert!(try_with(b"goo").is_err());
        assert!(try_with(b"goods").is_err());
    }

    #[test]
    fn a_maker_is_told_every_rule_a_card_breaks() {
        let mut c = card();
        c.name = "Vault".into();
        c.id = "X".into();
        c.asks.websites = vec!["com".into()];
        let bytes = write(Vec::new(), &c, None, |_| unreachable!(), None).unwrap();
        let all: Vec<Code> = check_all(&mut Cursor::new(&bytes), None)
            .err()
            .unwrap()
            .iter()
            .map(|r| r.code)
            .collect();
        assert_eq!(all, [Code::BadId, Code::Words, Code::Website]);
        let (good, _) = file_with(None, true);
        assert!(check_all(&mut Cursor::new(&good), None).is_ok());
        assert_eq!(
            check_all(&mut Cursor::new(&good[..50]), None)
                .err()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_file_swapped_between_the_password_and_the_check_adds_nothing() {
        let (a, _) = file_with(Some(PASSWORD), false);
        let (b, _) = file_with(Some(PASSWORD), false);
        let session = Session::begin(&mut Cursor::new(&a), Some(PASSWORD)).unwrap();
        assert_eq!(
            session.check(&mut Cursor::new(&b)).unwrap_err().code,
            Code::FileChanged
        );
        assert!(session.check(&mut Cursor::new(&a)).is_ok());
    }

    #[test]
    fn a_parts_bytes_are_handed_on_as_they_are_read() {
        let (bytes, c) = file_with(Some(PASSWORD), true);
        let session = Session::begin(&mut Cursor::new(&bytes), Some(PASSWORD)).unwrap();
        let mut got = Vec::new();
        session
            .read(&mut Cursor::new(&bytes), |kind, b| {
                assert_eq!(kind, PartKind::Files);
                got.extend_from_slice(b);
                Ok(())
            })
            .unwrap();
        assert_eq!(hex(&Sha256::digest(&got)), c.parts[0].sha256);
        let listed = crate::archive::list(&got[..], &c.parts[0]).unwrap();
        assert_eq!(listed.len(), 2);
    }

    #[test]
    fn rubbish_is_refused_and_never_ends_the_program() {
        let (good, _) = file_with(None, true);
        let mut noise = Noise(0x9E37_79B9_7F4A_7C15u64);
        let mut next = || noise.next();
        for _ in 0..20_000 {
            let mut bad = good.clone();
            match next() % 4 {
                0 => {
                    let at = (next() % bad.len() as u64) as usize;
                    bad[at] = next() as u8;
                }
                1 => bad.truncate((next() % bad.len() as u64) as usize),
                2 => {
                    let at = (next() % bad.len() as u64) as usize;
                    let n = (next() % 9) as usize;
                    bad.splice(at..at, (0..n).map(|_| 0xFFu8));
                }
                _ => {
                    let at = (next() % (bad.len() as u64 - 8)) as usize;
                    bad[at..at + 8].copy_from_slice(&next().to_le_bytes());
                }
            }
            if bad != good {
                assert!(open(&mut Cursor::new(&bad), None).is_err());
            }
        }
    }
}
