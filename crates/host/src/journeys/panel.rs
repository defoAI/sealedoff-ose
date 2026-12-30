// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads and presses the menu bar panel, and handles the clipboard and the app in front, for the
//! journeys.
//!
//! The journeys press the real buttons of the real panel and read back what it shows. Only the
//! clipboard is not the user's: the run has one of its own.
//!
//! Where it fits:
//! - The commands are called mostly by the Mac app's journeys and `25-menu-bar.js`.
//! - [`own_clipboard`] is called by `../engine/mod.rs` as the app starts.
//! - The panel is in `crates/platform-macos/src/tomac`, and what it shows is made in `../menubar/`.

use super::quiet::quiet;
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_platform_macos::apps::{self as windowhost};

/// Returns the text on the run's own clipboard, as another app would paste it.
#[command]
pub fn test_paste() -> Option<String> {
    windowhost::pasteboard_text()
}

/// What the Mac shows of something copied in a Space: the menu bar icon, the clipboard's card, and
/// what is on the run's clipboard.
#[derive(serde::Serialize)]
pub struct ToMacSeen {
    icon: String,
    card: Option<CardSeen>,
    clipboard: Option<String>,
    /// The text the check app copies, to compare with.
    check: &'static str,
}
/// The clipboard's card as it is on the screen: its kind, its texts and its two buttons.
#[derive(serde::Serialize)]
pub struct CardSeen {
    kind: &'static str,
    title: String,
    text: String,
    count: String,
    body: String,
    note: String,
    yes: String,
    no: String,
    /// Whether the yes button can be pressed.
    may: bool,
    /// Whether the card has the keyboard.
    keyboard: bool,
}

/// Returns what the Mac shows of something copied in a Space.
#[command]
pub fn test_to_mac(app: Shared<'_>) -> ToMacSeen {
    use sealedoff_desktop_macos::to_mac::Icon;
    use sealedoff_platform_macos::tomac::{seen, Kind};
    ToMacSeen {
        icon: match app.desktop.icon() {
            Icon::Plain => "plain".into(),
            Icon::Copied(n) => format!("copied {n}"),
            Icon::OnMac(n) => format!("on {n}"),
            Icon::Asks(n) => format!("asks {n}"),
            Icon::Listens(n) => format!("listens {n}"),
        },
        card: seen().map(|s| CardSeen {
            kind: match s.kind {
                Kind::Line => "line",
                Kind::Question => "question",
                Kind::Said => "said",
            },
            title: s.title,
            text: s.text,
            count: s.count,
            body: s.body,
            note: s.note,
            yes: s.yes,
            no: s.no,
            may: s.may,
            keyboard: s.has_keyboard,
        }),
        clipboard: windowhost::pasteboard_text(),
        check: sealedoff_guest_check::CHECK_TEXT,
    }
}

/// Pretends that the user went from a Space's window to an app of the Mac.
#[command]
pub fn test_go_to_mac(app: Shared<'_>) {
    app.desktop.test_go_to_mac();
}

/// Pretends that the user came back to a Space.
#[command]
pub fn test_come_back(app: Shared<'_>) {
    app.desktop.test_come_back();
}

/// Brings Finder to the front for real, as a click on it in the Dock does. Fails in a quiet run,
/// which must not change what is in front.
#[command]
pub async fn test_go_to_finder() -> Result<(), String> {
    if quiet() {
        return Err("a quiet run leaves the Mac's front alone".into());
    }
    let ok = std::process::Command::new("/usr/bin/open")
        .args(["-b", "com.apple.finder"])
        .status()
        .map_err(|e| e.to_string())?;
    ok.success().then_some(()).ok_or("open failed".into())
}

/// Returns whether the app in front is SealedOff's or a Space's, and that app's name.
#[command]
pub async fn test_front() -> (bool, String) {
    let pid = windowhost::front_now();
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output();
    let name = out.map_or(String::new(), |o| {
        String::from_utf8_lossy(&o.stdout).trim().into()
    });
    (windowhost::is_ours(pid), name)
}

/// Presses a button of the clipboard's card. Returns `false` if it can't be pressed now, and fails
/// if there is no button named `what`.
#[command]
pub fn test_card_press(what: String) -> Result<bool, String> {
    use sealedoff_platform_macos::tomac::{press, press_show, Press};
    Ok(press(match what.as_str() {
        "open" => Press::Open,
        "yes" => Press::Yes,
        "no" => Press::No,
        "close" => Press::Closed,
        "newer" => Press::Newer,
        "clear" => Press::ClearNow,
        "show" => return Ok(press_show()),
        _ => return Err("no such button".into()),
    }))
}

/// Returns the words and buttons of the panel's other sections, as they are on the screen.
#[command]
pub fn test_panel() -> Option<serde_json::Value> {
    sealedoff_platform_macos::tomac::more_seen()
}

/// Reads the panel's sections twenty times, and returns the middle and the longest time in
/// milliseconds.
#[command]
pub async fn test_panel_cost(app: Shared<'_>) -> Result<(f64, f64), String> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || {
        let mut ms: Vec<f64> = (0..20)
            .filter_map(|_| d.test_sections_cost())
            .map(|t| t.as_secs_f64() * 1000.0)
            .collect();
        ms.sort_by(f64::total_cmp);
        let middle = *ms.get(ms.len() / 2).ok_or("no panel")?;
        Ok((middle, *ms.last().unwrap()))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Presses a real button of those sections. Returns `false` if it is not there or can't be pressed
/// now.
#[command]
pub fn test_panel_press(key: String) -> bool {
    sealedoff_platform_macos::tomac::press_more(&key)
}

/// Draws the panel into `<name>.png` in the folder `SEALEDOFF_PANEL_PICTURES`. Returns `false` if
/// that is not set or no picture was made.
#[command]
pub fn test_panel_picture(name: String) -> bool {
    std::env::var("SEALEDOFF_PANEL_PICTURES")
        .is_ok_and(|dir| sealedoff_platform_macos::tomac::picture(&format!("{dir}/{name}.png")))
}

/// Moves a volume slider in the panel, as a drag that ends at `to`.
#[command]
pub fn test_panel_slide(key: String, to: u8) -> bool {
    sealedoff_platform_macos::tomac::slide_more(&key, to)
}

/// Clicks the menu bar icon. Returns `false` if there is no panel to open.
#[command]
pub fn test_icon_click(app: Shared<'_>) -> bool {
    app.desktop.icon_clicked()
}

/// Copies `text` to the run's own clipboard from another process, as a Mac app would.
#[command]
pub async fn test_mac_copy(text: String) -> Result<(), String> {
    let js = "function run(argv) { ObjC.import('AppKit'); \
              var p = $.NSPasteboard.pasteboardWithName(argv[0]); p.clearContents; \
              p.setStringForType(argv[1], 'public.utf8-plain-text'); }";
    let ok = std::process::Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", js, "--", &clipboard_name(), &text])
        .status()
        .map_err(|e| e.to_string())?;
    ok.success().then_some(()).ok_or("osascript failed".into())
}

/// Sets whether a question about a paste waits in the panel (`on`) or is answered with yes at once.
#[command]
pub fn test_ask(app: Shared<'_>, on: bool) {
    app.desktop.set_auto_answer((!on).then_some(true));
}

/// Returns the name of the run's own clipboard. It has the app's process number, so that two runs
/// do not share one.
fn clipboard_name() -> String {
    format!("com.sealedoff.journeys.{}", std::process::id())
}

/// Makes the app use a clipboard of the run's own, never the user's. It must be called before
/// anything looks at the clipboard.
pub fn own_clipboard() {
    sealedoff_platform_macos::tomac::use_test_clipboard(&clipboard_name());
}
