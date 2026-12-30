// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks the user for files and folders in the Mac's own panels, and does what else SealedOff needs
//! with files: opening, printing, the Bin, and the recovery key's page.
//!
//! This is the Rust half of `files.m`. The functions that show a panel must be called on the main
//! thread, and return when the user has answered.
//!
//! How it works:
//! - The recovery key: [`key_page`] draws it, [`print_pdf`] prints it, [`ask_where_to_save`] and
//!   [`place`] save it, and [`ask_for_file`] and [`pdf_text`] read it back.
//! - A Space file: [`ask_for_file_ending`] opens one and [`ask_where_to_save_as`] saves one. A
//!   panel that an assistant asked for is taken away with [`end_save_panel`] when the assistant
//!   goes.
//! - Everything else: [`ask_for_folder`], [`open`] and [`trash`].
//!
//! Where it fits:
//! - The app calls this from its `waysin.rs` (the recovery key), `spacefile.rs`, `control/` (what
//!   assistants ask for) and `engine/projects.rs` (a project to bring in).
//! - `crates/desktop-macos/src/sends` shows files that arrived and moves files to the Bin.

use crate::cstr::{cstr, taken};
use std::ffi::c_char;
use std::path::{Path, PathBuf};
use zeroize::Zeroize;

/// What kind of place a file is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// A disk that can be taken out, such as a USB stick.
    Stick,
    /// iCloud Drive. Desktop and Documents are part of it when the user keeps them there.
    Icloud,
    /// A disk of this Mac.
    Mac,
    /// A file server.
    Server,
}

/// Returns the path a panel answered with; `None` if the user chose nothing.
///
/// # Safety The same as for [`taken`].
unsafe fn chosen(p: *mut c_char) -> Option<PathBuf> {
    taken(p).map(PathBuf::from)
}

/// Opens a folder, a file or an address as a double click would, or shows it in Finder with `-R`
/// before it. Returns once the Mac was asked. If it can't be opened, the Mac tells the user itself.
pub fn open<S: AsRef<std::ffi::OsStr>>(what: impl IntoIterator<Item = S>) -> std::io::Result<()> {
    #[cfg(feature = "self-test")]
    if crate::quiet::on() {
        return Ok(());
    }
    let mut child = std::process::Command::new("/usr/bin/open")
        .args(what)
        .spawn()?;
    // The process must be waited for, or an entry of it would remain. That is done on another
    // thread, because this one may be the main thread.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Returns what kind of place `path` is in, and the name of its disk or folder as the user knows
/// it.
pub fn place(path: &Path) -> (Place, String) {
    let mut name = std::ptr::null_mut();
    // SAFETY: a C string that outlives the call; what comes back in `name` is made for it, or null.
    let (kind, name) = unsafe {
        let kind = so_file_place(cstr(&path.to_string_lossy()).as_ptr(), &mut name);
        (kind, taken(name))
    };
    let kind = match kind {
        1 => Place::Stick,
        2 => Place::Icloud,
        4 => Place::Server,
        _ => Place::Mac,
    };
    (kind, name.unwrap_or_default())
}

/// Asks where to save a PDF called `name`. Main thread only.
pub fn ask_where_to_save(name: &str, message: &str) -> Option<PathBuf> {
    // SAFETY: C strings that outlive the call; the answer is made for it, or null.
    unsafe { chosen(so_save_panel(cstr(name).as_ptr(), cstr(message).as_ptr())) }
}

/// Asks for a PDF or a text file. Main thread only.
pub fn ask_for_file(message: &str) -> Option<PathBuf> {
    // SAFETY: a C string that outlives the call; the answer is made for it, or null.
    unsafe { chosen(so_open_panel(cstr(message).as_ptr())) }
}

/// Asks where to save a file called `name` with the ending `ending`. Main thread only.
///
/// `ends` is for a panel that an assistant asked for: the value of [`save_panel_ends`] from before
/// the caller last checked that the assistant is still there. [`end_save_panel`] then takes the
/// panel away, also before it is shown. With `None` the panel stays until the user answers.
pub fn ask_where_to_save_as(
    name: &str,
    ending: &str,
    message: &str,
    ends: Option<u32>,
) -> Option<PathBuf> {
    // SAFETY: C strings that outlive the call; the answer is made for it, or null.
    unsafe {
        chosen(so_save_panel_as(
            cstr(name).as_ptr(),
            cstr(message).as_ptr(),
            cstr(ending).as_ptr(),
            ends.map_or(-1, i64::from),
        ))
    }
}

/// Returns how often [`end_save_panel`] was called so far.
pub fn save_panel_ends() -> u32 {
    so_save_panel_ends()
}

/// Takes away a save panel that an assistant asked for, if one is up. Any thread.
pub fn end_save_panel() {
    so_save_panel_end()
}

/// Asks for a file with the ending `ending`. Main thread only.
pub fn ask_for_file_ending(ending: &str, message: &str) -> Option<PathBuf> {
    // SAFETY: C strings that outlive the call; the answer is made for it, or null.
    unsafe {
        chosen(so_open_panel_for(
            cstr(message).as_ptr(),
            cstr(ending).as_ptr(),
        ))
    }
}

/// Asks for a folder. Main thread only.
pub fn ask_for_folder(message: &str) -> Option<PathBuf> {
    // SAFETY: a C string that outlives the call; the answer is made for it, or null.
    unsafe { chosen(so_open_folder(cstr(message).as_ptr())) }
}

/// Shows the Mac's print panel for a PDF. Returns whether it was sent to a printer. Main thread
/// only.
pub fn print_pdf(bytes: &[u8], title: &str) -> bool {
    // SAFETY: the bytes with their length, and a C string; all outlive the call.
    unsafe { so_print_pdf(bytes.as_ptr(), bytes.len() as u64, cstr(title).as_ptr()) != 0 }
}

/// Draws the recovery key's page as a PDF with the Mac's own fonts, for a language whose script is
/// not in the fonts every PDF reader has. The first argument is the language and whether it runs
/// right to left; `notes` holds one line for each note. The returned page contains the key, so the
/// caller has to wipe it; the buffers it passed through on the way from C are wiped here.
pub fn key_page(
    (language, rtl): (&str, bool),
    title: &str,
    made: &str,
    key: &str,
    notes: &str,
) -> Option<Vec<u8>> {
    let mut len = 0;
    let (words, key) = ([language, title, made, notes].map(cstr), cstr(key));
    let [language, title, made, notes] = &words;
    // SAFETY: C strings that outlive the call. The page comes back in memory made for it, `len`
    // bytes long, or as null; it is copied, wiped and freed once.
    let page = unsafe {
        let p = so_key_page(
            language.as_ptr(),
            rtl.into(),
            title.as_ptr(),
            made.as_ptr(),
            key.as_ptr(),
            notes.as_ptr(),
            &mut len,
        );
        (!p.is_null()).then(|| {
            let kept = std::slice::from_raw_parts_mut(p, len as usize);
            let out = kept.to_vec();
            kept.zeroize();
            libc::free(p.cast());
            out
        })
    };
    key.into_bytes().zeroize();
    page
}

/// Returns the text of a PDF's first three pages; `None` if it is no PDF or is locked.
pub fn pdf_text(bytes: &[u8]) -> Option<String> {
    // SAFETY: the bytes with their length outlive the call; the text is made for it, or null.
    unsafe { taken(so_pdf_text(bytes.as_ptr(), bytes.len() as u64)) }
}

/// Moves `path` to the Mac's Bin, from where the user can put it back. Returns false if that
/// failed.
pub fn trash(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_trash(c.as_ptr()) == 1 }
}

// SAFETY: these functions are in `files.m`, with the same types. A `safe` one takes no pointer it
// could use wrongly, and may be called on any thread.
unsafe extern "C" {
    fn so_trash(path: *const c_char) -> i32;
    fn so_file_place(path: *const c_char, name: *mut *mut c_char) -> i32;
    fn so_save_panel(name: *const c_char, message: *const c_char) -> *mut c_char;
    fn so_open_panel(message: *const c_char) -> *mut c_char;
    fn so_save_panel_as(
        name: *const c_char,
        message: *const c_char,
        ending: *const c_char,
        ends: i64,
    ) -> *mut c_char;
    safe fn so_save_panel_ends() -> u32;
    safe fn so_save_panel_end();
    fn so_open_panel_for(message: *const c_char, ending: *const c_char) -> *mut c_char;
    fn so_open_folder(message: *const c_char) -> *mut c_char;
    fn so_print_pdf(bytes: *const u8, len: u64, title: *const c_char) -> i32;
    fn so_key_page(
        language: *const c_char,
        rtl: i32,
        title: *const c_char,
        made: *const c_char,
        key: *const c_char,
        notes: *const c_char,
        len: *mut u64,
    ) -> *mut u8;
    fn so_pdf_text(bytes: *const u8, len: u64) -> *mut c_char;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that does not exist yet is placed by its folder. Bytes that are no PDF have no text.
    #[test]
    fn a_folder_of_this_mac_is_this_mac() {
        let (kind, name) = place(&std::env::temp_dir().join("not-there.pdf"));
        assert_eq!(kind, Place::Mac);
        assert!(!name.is_empty());
        assert_eq!(pdf_text(b"not a pdf"), None);
    }
}
