// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads the languages, the region and the time zone that the user has set on the Mac.
//!
//! The languages are the list in *Language & Region*, with the language the user chose for this app
//! under *Applications* first. The region says how numbers and times are written.
//!
//! Where it fits:
//! - The app calls [`follow_the_mac`] as it starts, and all its text is then in that language
//!   (`crates/words`).
//! - [`own`] is what the engine tells the apps in a Space, unless the Space is set otherwise. The
//!   app and the CLI pass it on.
//! - This file calls Core Foundation directly and has no Objective-C half, except for the direction
//!   of the windows (`statusicon.m`).

use sealedoff_words::Region;
use std::ffi::{c_char, c_void};

/// A reference to a Core Foundation object.
type Ref = *const c_void;

// SAFETY: Core Foundation's own declarations. A `Copy` or `Create` gives something to release once;
// a `Get` lends what its owner keeps alive.
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFLocaleCopyPreferredLanguages() -> Ref;
    fn CFLocaleCopyCurrent() -> Ref;
    fn CFLocaleGetValue(locale: Ref, key: Ref) -> Ref;
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, at: isize) -> Ref;
    fn CFStringGetCString(s: Ref, to: *mut c_char, cap: isize, encoding: u32) -> u8;
    fn CFStringCreateWithBytes(a: Ref, b: *const u8, n: isize, encoding: u32, ext: u8) -> Ref;
    fn CFDateFormatterCreateDateFormatFromTemplate(a: Ref, t: Ref, o: usize, l: Ref) -> Ref;
    fn CFTimeZoneCopySystem() -> Ref;
    fn CFTimeZoneGetName(zone: Ref) -> Ref;
    fn CFRelease(r: Ref);
    static kCFLocaleCountryCode: Ref;
    static kCFLocaleDecimalSeparator: Ref;
    static kCFLocaleGroupingSeparator: Ref;
}

// SAFETY: `statusicon.m`'s. Main thread, before the app has a window.
unsafe extern "C" {
    fn so_right_to_left();
}

/// `kCFStringEncodingUTF8`.
const UTF8: u32 = 0x0800_0100;

/// Returns the day of the moment `at`, in seconds since 1970, as SealedOff's language writes it: "29 December 2026".
pub fn long_date(at: u64) -> String {
    date(at, "dMMMMy")
}

/// Returns the day of the moment `at` without its year: "29 December".
pub fn day_month(at: u64) -> String {
    date(at, "dMMMM")
}

/// Returns the day of `at` with the parts that `parts` names, in the order of the language.
fn date(at: u64, parts: &str) -> String {
    let words = sealedoff_words::Words::load();
    let (tag, parts) = (crate::cstr::cstr(words.tag()), crate::cstr::cstr(parts));
    // SAFETY: C strings that outlive the call. The answer is a string from `malloc` that nobody else has.
    unsafe { crate::cstr::taken(so_date(at as f64, tag.as_ptr(), parts.as_ptr())) }
        .unwrap_or_default()
}

// SAFETY: this function is in `secret.m`, with the same types.
unsafe extern "C" {
    fn so_date(
        at: f64,
        tag: *const std::ffi::c_char,
        parts: *const std::ffi::c_char,
    ) -> *mut std::ffi::c_char;
}

/// Returns the text of a CFString that something else keeps alive. Returns `None` for null, and for
/// a text of 256 bytes or more.
///
/// # Safety
///
/// `s` is null, or a CFString that lives to the end of the call.
unsafe fn text(s: Ref) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let mut buf = [0u8; 256];
    if CFStringGetCString(s, buf.as_mut_ptr().cast(), buf.len() as isize, UTF8) == 0 {
        return None;
    }
    let end = buf.iter().position(|b| *b == 0)?;
    String::from_utf8(buf[..end].to_vec()).ok()
}

/// Returns the user's languages for this app, best first, as the Mac names them.
pub fn preferred() -> Vec<String> {
    // SAFETY: the list is this function's until it releases it, and keeps what is in it alive.
    unsafe {
        let list = CFLocaleCopyPreferredLanguages();
        if list.is_null() {
            return Vec::new();
        }
        let all = (0..CFArrayGetCount(list))
            .filter_map(|i| text(CFArrayGetValueAtIndex(list, i)))
            .collect();
        CFRelease(list);
        all
    }
}

/// Returns how the Mac's region writes numbers and times, for text in the language `tag`. What the
/// Mac does not say is filled in with what is usual for that language.
pub fn region(tag: &str) -> Region {
    let mut r = Region::usual(tag);
    // SAFETY: each thing copied or created here is looked at for null, and released once, after its
    // text was copied; what the locale lends lives as long as the locale.
    unsafe {
        let locale = CFLocaleCopyCurrent();
        if locale.is_null() {
            return r;
        }
        // The signs in numbers.
        if let Some(s) = text(CFLocaleGetValue(locale, kCFLocaleDecimalSeparator)) {
            r.decimal = s;
        }
        if let Some(s) = text(CFLocaleGetValue(locale, kCFLocaleGroupingSeparator)) {
            r.group = s;
        }
        // SealedOff writes the digits 0 to 9 in every language. The separators of an Arabic region
        // belong to its own digits, so they are not used.
        if r.decimal == "٫" {
            (r.decimal, r.group) = (".".into(), ",".into());
        }
        if let Some(country) = text(CFLocaleGetValue(locale, kCFLocaleCountryCode))
            .filter(|c| c.len() == 2 && c.chars().all(|c| c.is_ascii_uppercase()))
        {
            // The language of the text goes with the region of the Mac: German text with Austrian
            // dates.
            let words: Vec<&str> = tag
                .split('-')
                .filter(|p| p.len() != 2 || p.chars().all(|c| c.is_ascii_lowercase()))
                .collect();
            r.locale = format!("{}-{country}", words.join("-"));
        }
        // Whether the user chose a clock of 12 or of 24 hours. The template "j" stands for the
        // user's hour: it becomes H or k for 24 hours, and h or K with an "a" for 12.
        let j = CFStringCreateWithBytes(std::ptr::null(), b"j".as_ptr(), 1, UTF8, 0);
        if !j.is_null() {
            let f = CFDateFormatterCreateDateFormatFromTemplate(std::ptr::null(), j, 0, locale);
            if !f.is_null() {
                if let Some(s) = text(f) {
                    r.hour24 = !s.contains('a') && !s.contains('b') && !s.contains('B');
                }
                CFRelease(f);
            }
            CFRelease(j);
        }
        CFRelease(locale);
    }
    r
}

/// Returns the name of the Mac's time zone, such as `Europe/Vienna`.
pub fn time_zone() -> Option<String> {
    // SAFETY: the zone is this function's until it releases it, after its name was copied.
    unsafe {
        let zone = CFTimeZoneCopySystem();
        if zone.is_null() {
            return None;
        }
        let name = text(CFTimeZoneGetName(zone));
        CFRelease(zone);
        name
    }
}

/// Returns what a Space's apps are told unless the Space is set otherwise: SealedOff's language,
/// the Mac's region in two letters (empty when it has none), and its time zone.
pub fn own() -> (&'static str, String, Option<String>) {
    let words = sealedoff_words::Words::load();
    let region = region(words.tag()).locale;
    let region = region
        .rsplit('-')
        .next()
        .filter(|c| c.len() == 2 && c.chars().all(|c| c.is_ascii_uppercase()))
        .unwrap_or_default()
        .to_string();
    (words.tag(), region, time_zone())
}

/// Sets SealedOff's language to the Mac's. Call it once, before any text is shown and before there
/// is a window.
pub fn follow_the_mac() {
    let tag = match sealedoff_words::asked_to_try() {
        Some(t) => t,
        None => sealedoff_words::choose(&preferred()).to_string(),
    };
    let region = region(&tag);
    sealedoff_words::speak(&tag, region);
    if sealedoff_words::Words::load().rtl() {
        // SAFETY: called before there is a window, as this function asks of its caller.
        unsafe { so_right_to_left() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mac_says_its_languages_and_its_region() {
        assert!(!preferred().is_empty());
        let r = region("de");
        assert!(r.locale.starts_with("de"), "{r:?}");
        assert!(!r.decimal.is_empty());
        let (tag, country, zone) = own();
        assert!(!tag.is_empty() && matches!(country.len(), 0 | 2));
        assert!(zone.is_some_and(|z| !z.is_empty()));
    }
}
