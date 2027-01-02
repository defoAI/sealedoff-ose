// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries out the host's messages: keys, the pointer, composed text, and requests about a window.
//!
//! A message names the window it is for. The host sends a key as Linux's number for its place on
//! the keyboard, and what the key types is decided here by a keymap, which the host sets to the
//! Mac's layout.
//!
//! How it works:
//! - [`App::handle_host`] takes every message to the function that carries it out.
//! - A key goes to the app that has the keyboard, unless it is a dead key or types several
//!   characters; the text it gives is then typed in its place ([`App::key`]).
//! - Text from the Mac's input method goes into the app's text field. An app without one is typed
//!   to: the text becomes key presses on a keymap made for it ([`App::type_text`]).
//! - Once a tick, the host is told whether the app is in a text field, and where
//!   ([`App::tell_fields`]).
//!
//! Where it fits:
//! - The main loop in `compositor.rs` calls `handle_host` and `tell_fields`.
//! - `text_input.rs` speaks with apps that have text fields, and `accents.rs` puts dead keys on
//!   letters.
//! - The messages about the clipboard go on to `clipboard.rs`.
//! - `crates/desktop-macos/src/typing.rs` sends the text and the layout on the Mac.

use super::*;
use sealedoff_protocol::evdev::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, KEY_BACKSPACE, KEY_CAPSLOCK};
use sealedoff_protocol::keymap::{KeyChars, KEY_NAMES};

impl App {
    /// Moves the pointer to `at` in the window `root`. The surface that is there gets it.
    pub(super) fn point(&mut self, root: WlSurface, at: Point<f64, Logical>) {
        let under = self.under(&root, at);
        self.pointer_at = Some((root, at));
        let time = self.started.elapsed().as_millis() as u32;
        let pointer = self.seat.get_pointer().unwrap();
        pointer.motion(
            self,
            Some(under),
            &MotionEvent {
                location: at,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
    }

    /// Gives the keyboard to `window`, because it has the keyboard on the Mac. Returns false if
    /// there is no such window. An open menu of that window keeps the keyboard.
    pub(super) fn focus_window(&mut self, window: u32) -> bool {
        let Some(surface) = self.surface_of(window) else {
            return false;
        };
        self.leave_menu(&surface);
        let keyboard = self.seat.get_keyboard().unwrap();
        // If a menu is open, its grab ignores this.
        keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
        true
    }

    /// Returns the window that has the keyboard, and the surface in it that does: the window's own,
    /// or a menu's.
    pub(super) fn focused(&self) -> Option<(WlSurface, WlSurface)> {
        let at = self.seat.get_keyboard()?.current_focus()?;
        let root = self.popup_roots.get(&at).unwrap_or(&at).clone();
        Some((root, at))
    }

    /// Returns whether `window`, or a menu of it, has the keyboard.
    pub(super) fn has_keyboard(&self, window: u32) -> bool {
        self.focused()
            .and_then(|(root, _)| self.placed.get(&root))
            .is_some_and(|p| p.id == window)
    }

    /// Presses or releases the key `code`, one of Linux's numbers, for the app that has the
    /// keyboard.
    ///
    /// Some presses are not sent to the app: those of a dead key, of a letter that takes a waiting
    /// accent, and of a key that types several characters. The text they give is typed instead.
    pub(super) fn key(&mut self, code: u32, down: bool) {
        use smithay::backend::input::KeyState;
        let state = if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        let time = self.started.elapsed().as_millis() as u32;
        // Wayland's numbers for keys are Linux's plus 8. The closure decides what becomes of the
        // key: it is forwarded, or it is intercepted with what is to be done instead.
        let instead = keyboard.input(
            self,
            (code + 8).into(),
            state,
            SERIAL_COUNTER.next_serial(),
            time,
            |app, mods, key| {
                // The app does not get the release of a key whose press it was not sent.
                if !down {
                    return if app.kept_back.remove(&code) {
                        FilterResult::Intercept(Accented::Free)
                    } else {
                        FilterResult::Forward
                    };
                }
                // A stand-in from the Mac's layout types its text.
                let sym = key.modified_sym();
                let mark = sym.raw().wrapping_sub(0x0100_0000 + TEXT_MARK);
                if let Some(text) = app.texts.get(mark as usize) {
                    app.kept_back.insert(code);
                    return FilterResult::Intercept(Accented::Typed(text.clone()));
                }
                // Dead keys are put on their letters only for an app whose text field is open. Any
                // other app does that itself.
                let field = app.text_inputs.field().0;
                if !matches!(field, TextField::Text { .. }) || sym.is_modifier_key() {
                    return FilterResult::Forward;
                }
                let types = sym.key_char().filter(|c| !c.is_control() && !mods.ctrl);
                match app.accents.key(&xkb::keysym_get_name(sym), types) {
                    Accented::Free => FilterResult::Forward,
                    Accented::Before(alone) => FilterResult::Intercept(Accented::Before(alone)),
                    other => {
                        app.kept_back.insert(code);
                        FilterResult::Intercept(other)
                    }
                }
            },
        );
        match instead {
            // The text is typed as keys. A waiting accent is not shown in the field, and the text
            // is not sent as composed text: an app takes that up at once, before the keys it has
            // not read yet.
            Some(Accented::Typed(text)) => self.type_text(&text),
            Some(Accented::Before(alone)) => {
                self.type_text(&alone);
                self.key(code, true);
            }
            _ => {}
        }
    }

    /// Puts finished text in the app that has the keyboard: into its text field, or as key presses
    /// if it has none. The text takes the place of the last `replace` characters before the cursor.
    pub(super) fn commit(&mut self, text: &str, replace: u32) {
        let delete = self.text_inputs.deletable(replace);
        // The app cannot be asked to delete characters, so Backspace deletes them.
        if replace > 0 && delete.is_none() {
            for _ in 0..replace {
                self.key(KEY_BACKSPACE, true);
                self.key(KEY_BACKSPACE, false);
            }
            // The app reads those presses in their order, so the text follows as key presses too.
            self.text_inputs.preedit("", 0, 0);
            return self.type_text(text);
        }
        // foot, a terminal, ignores composed text that names an older commit than its last. A key
        // press is always taken, so a terminal is typed to.
        let terminal = TextField::Text {
            kind: FieldKind::Terminal,
            cursor: None,
        };
        if self.text_inputs.field().0 == terminal {
            self.text_inputs.preedit("", 0, 0);
            self.type_text(text);
        } else if !self.text_inputs.commit(text, delete.unwrap_or(0)) {
            self.type_text(text);
        }
    }

    /// Types `text` as key presses.
    ///
    /// The Mac's keymap may not have the characters. So this sets a keymap on which each key types
    /// one of them, presses the keys, and puts the Mac's keymap back, with Caps Lock as it was. A
    /// text with more different characters than there are keys is typed in several rounds.
    pub(super) fn type_text(&mut self, text: &str) {
        // The stand-ins are set aside, because they belong to the Mac's keymap.
        let texts = std::mem::take(&mut self.texts);
        let caps = self.seat.get_keyboard().unwrap().modifier_state().caps_lock;
        let mut rest = text.chars().peekable();
        while rest.peek().is_some() {
            // Collects characters until every key has one. `typed` lists which keys are to be
            // pressed.
            let mut keys: Vec<char> = Vec::new();
            let mut typed: Vec<usize> = Vec::new();
            while let Some(&c) = rest.peek() {
                let at = keys.iter().position(|k| *k == c).unwrap_or(keys.len());
                if at == KEY_NAMES.len() {
                    break;
                }
                if at == keys.len() {
                    keys.push(c);
                }
                typed.push(at);
                rest.next();
            }
            if self.set_keymap(&typing_keymap(&keys)).is_err() {
                break;
            }
            for at in typed {
                let code = KEY_NAMES[at].0 as u32;
                self.key(code, true);
                self.key(code, false);
            }
        }
        let keymap = self.keymap.clone();
        // This cannot fail, because the same keymap was in force before.
        let _ = self.set_keymap(&keymap);
        self.texts = texts;
        self.lock_caps(caps);
    }

    /// Sets the keymap from its text. Fails if xkb refuses the text.
    ///
    /// A new keymap starts with Caps Lock off. [`Self::lock_caps`] turns it on again where that is
    /// wanted.
    pub(super) fn set_keymap(&mut self, keymap: &str) -> Result<(), ()> {
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard
            .set_keymap_from_string(self, keymap.into())
            .map_err(|_| ())
    }

    /// Notes the keymap that is in force as the one that [`Self::type_text`] returns to. A keymap
    /// set by its name has no stand-ins for texts, so those are cleared.
    pub(super) fn keep_keymap(&mut self) {
        let keyboard = self.seat.get_keyboard().unwrap();
        self.texts.clear();
        self.keymap = keyboard.with_xkb_state(self, |state| {
            let xkb = state.xkb().lock().unwrap();
            // SAFETY: the keymap is only read here, while the lock is held.
            unsafe { xkb.keymap() }.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
        });
    }

    /// Turns Caps Lock on or off, by a press of its key if it is not as wanted.
    pub(super) fn lock_caps(&mut self, on: bool) {
        let keyboard = self.seat.get_keyboard().unwrap();
        if on != keyboard.modifier_state().caps_lock {
            self.key(KEY_CAPSLOCK, true);
            self.key(KEY_CAPSLOCK, false);
        }
    }

    /// Tells the host where composed text would go now, if that has changed. Called once a tick.
    pub(super) fn tell_fields(&mut self) {
        if self.host.is_none() {
            return;
        }
        // Finds the window that has the keyboard, and its field with the place of the cursor.
        let mut now = None;
        if let Some((root, at)) = self.focused() {
            if let Some(p) = self.placed.get(&root) {
                let (mut field, rect) = self.text_inputs.field();
                if let (TextField::Text { cursor, .. }, Some(mut r)) = (&mut field, rect) {
                    // The app gives the cursor's place in its own surface. A field in a menu, such
                    // as a search, is therefore as far from the window's corner as the menu is.
                    match PopupManager::popups_for_surface(&root)
                        .find(|(popup, _)| *popup.wl_surface() == at)
                    {
                        Some((popup, place)) => r.loc += place - popup.geometry().loc,
                        None => r.loc -= p.origin,
                    }
                    *cursor = Some(cursor_in(r, self.density_of(&root)));
                }
                now = Some((p.id, field));
            }
        }
        // Compares this with what the host was last told: windows that are closed are forgotten,
        // and a window that has lost the keyboard has no field any more.
        let placed: HashSet<u32> = self.placed.values().map(|p| p.id).collect();
        self.fields.retain(|id, _| placed.contains(id));
        let mut news: Vec<(u32, TextField)> = self
            .fields
            .iter()
            .filter(|(id, f)| **f != TextField::None && now.is_none_or(|(n, _)| n != **id))
            .map(|(id, _)| (*id, TextField::None))
            .collect();
        news.extend(now.filter(|(id, f)| self.fields.get(id).copied().unwrap_or_default() != *f));
        for (window, field) in news {
            self.fields.insert(window, field);
            self.send(&GuestMsg::TextField { window, field });
        }
    }

    /// Returns the surface of the window with the number `window`.
    pub(super) fn surface_of(&self, window: u32) -> Option<WlSurface> {
        self.placed
            .iter()
            .find(|(_, p)| p.id == window)
            .map(|(s, _)| s.clone())
    }

    /// Carries out one message from the host.
    pub(super) fn handle_host(&mut self, msg: HostMsg) {
        match msg {
            HostMsg::Key {
                window,
                code,
                state,
            } => {
                if self.focus_window(window) {
                    self.key(code, state == KeyState::Pressed);
                }
            }
            HostMsg::Focus { window } => {
                self.focus_window(window);
            }
            HostMsg::Preedit {
                window,
                text,
                from,
                to,
            } => {
                if self.has_keyboard(window) {
                    self.accents.clear();
                    self.text_inputs.preedit(&text, from, to);
                }
            }
            HostMsg::Commit {
                window,
                text,
                replace,
            } => {
                // If the keyboard has moved on since the text was typed, the text is dropped. It
                // must not reach another window.
                if self.has_keyboard(window) {
                    self.commit(&text, replace);
                }
            }
            HostMsg::KeyTable { keys } => self.take_key_table(&keys),
            HostMsg::Keymap { layout, variant } => self.take_keymap(&layout, &variant),
            HostMsg::Pointer {
                window,
                x,
                y,
                buttons,
            } => self.pointer(window, (x, y), buttons),
            HostMsg::Scroll { window, dx, dy } => self.scroll(window, dx, dy),
            HostMsg::Pinch {
                window,
                phase,
                scale,
            } => self.pinch(window, phase, scale),
            HostMsg::ClipboardRequest { request, mime } => self.clipboard_request(request, mime),
            HostMsg::ClipboardSet {
                request,
                mime_types,
                data,
                last,
            } => self.clipboard_set(request, mime_types, data, last),
            HostMsg::Scale { scale } => {
                self.scale = scale;
                self.tell_screen();
            }
            HostMsg::Resize {
                window,
                width,
                height,
            } => self.resize(window, width, height),
            HostMsg::Close { window } => {
                if let Some(t) = self.toplevel(window) {
                    t.send_close();
                }
            }
            // These are for the agent, to which the host has a connection of its own. The list is
            // written out, so that a new message has to be placed here or above.
            HostMsg::HelloAck { .. }
            | HostMsg::Ping { .. }
            | HostMsg::Shutdown
            | HostMsg::Install { .. }
            | HostMsg::Launch { .. }
            | HostMsg::LaunchKit { .. }
            | HostMsg::SystemChange { .. }
            | HostMsg::SystemUpgrade
            | HostMsg::ListApps
            | HostMsg::FetchCatalog
            | HostMsg::KitFiles { .. }
            | HostMsg::KitFetch { .. }
            | HostMsg::Translations { .. }
            | HostMsg::Language { .. }
            | HostMsg::MemorySize { .. }
            | HostMsg::Watch
            | HostMsg::FileRequest { .. }
            | HostMsg::OpenAnswer { .. }
            | HostMsg::PutFile { .. }
            | HostMsg::OpenFile { .. }
            | HostMsg::OpenLink { .. }
            | HostMsg::OpenFiles { .. }
            | HostMsg::LinkRule { .. }
            | HostMsg::SendPull { .. }
            | HostMsg::SendCancel { .. }
            | HostMsg::SendFinish { .. }
            | HostMsg::ReceiveStart { .. }
            | HostMsg::ReceiveEntry { .. }
            | HostMsg::ReceiveData { .. }
            | HostMsg::ReceiveCommit { .. }
            | HostMsg::ReceiveAbort { .. }
            | HostMsg::Room
            | HostMsg::HomeUnpack { .. }
            | HostMsg::HomeBytes { .. }
            | HostMsg::HomePack
            | HostMsg::HomePull
            | HostMsg::ProjectStart { .. }
            | HostMsg::ProjectBytes { .. }
            | HostMsg::ProjectDone { .. }
            | HostMsg::Abilities
            | HostMsg::Services { .. }
            | HostMsg::ServiceEmpty { .. }
            | HostMsg::FetchTools
            | HostMsg::Device { .. }
            | HostMsg::DeviceLeaving
            | HostMsg::NetProbe { .. }
            | HostMsg::ApplianceStart { .. }
            | HostMsg::ApplianceRules { .. }
            | HostMsg::ApplianceStatus
            | HostMsg::ApplianceFlows
            | HostMsg::ApplianceClose { .. }
            | HostMsg::ApplianceBlock { .. }
            | HostMsg::ApplianceNewPath
            | HostMsg::ApplianceAllow { .. }
            | HostMsg::AppliancePause { .. }
            | HostMsg::ApplianceStopped
            | HostMsg::ApplianceFirewalls { .. }
            | HostMsg::StartupFile { .. }
            | HostMsg::StartupRun { .. }
            | HostMsg::StartupCheck { .. }
            | HostMsg::StartupAsk { .. }
            | HostMsg::StartupPacked { .. }
            | HostMsg::ExitCheck
            | HostMsg::Hold { .. }
            | HostMsg::WriteOut
            | HostMsg::Clock { .. } => {}
        }
    }

    /// Returns the window with the number `window`, as Smithay's object for it.
    fn toplevel(&self, window: u32) -> Option<&ToplevelSurface> {
        let surface = self.surface_of(window)?;
        let all = self.xdg_shell_state.toplevel_surfaces();
        all.iter().find(|t| *t.wl_surface() == surface)
    }

    /// Takes over the Mac's own layout, given key by key. The keymap stays as it was if xkb refuses
    /// the result.
    fn take_key_table(&mut self, keys: &[KeyChars]) {
        let (keymap, texts) = xkb_keymap(keys, &|c| xkb::utf32_to_keysym(c as u32).raw());
        match self.set_keymap(&keymap) {
            Ok(()) => {
                eprintln!("keymap: the Mac's own ({} keys)", keys.len());
                (self.keymap, self.texts) = (keymap, texts);
            }
            Err(()) => eprintln!("keymap: the Mac's own was refused"),
        }
    }

    /// Takes over a layout by its name, such as `de` and `mac`. xkb looks it up in its own files.
    /// The protocol has checked that the names hold only small letters, digits, `_` and `-`.
    fn take_keymap(&mut self, layout: &str, variant: &str) {
        let keyboard = self.seat.get_keyboard().unwrap();
        let caps = keyboard.modifier_state().caps_lock;
        let config = XkbConfig {
            layout,
            variant,
            // The keypad types digits, as on a Mac, which has no Num Lock.
            options: Some("numpad:mac".into()),
            ..XkbConfig::default()
        };
        match keyboard.set_xkb_config(self, config) {
            Ok(()) => {
                eprintln!("keymap: {layout}({variant})");
                self.keep_keymap();
                self.lock_caps(caps);
            }
            Err(e) => eprintln!("keymap {layout}({variant}) refused: {e:?}"),
        }
    }

    /// Moves the pointer to (x, y) in `window`, in the window's pixels, and presses or releases
    /// buttons. `buttons` is the mask of those that are down now: 1 left, 2 right, 4 middle.
    fn pointer(&mut self, window: u32, (x, y): (u32, u32), buttons: u32) {
        let Some(surface) = self.surface_of(window) else {
            return;
        };
        // A press in another window closes the open menu.
        if buttons & !self.buttons != 0 {
            self.leave_menu(&surface);
        }
        let pointer = self.seat.get_pointer().unwrap();
        let time = self.started.elapsed().as_millis() as u32;
        // The position is turned from pixels into logical units, by the density of the picture the
        // app last drew, and from the window's corner to that of its surface.
        let k = self.density_of(&surface) as f64;
        let origin = self
            .placed
            .get(&surface)
            .map(|p| p.origin)
            .unwrap_or_default();
        let location = Point::<f64, Logical>::from((
            x as f64 / k + origin.x as f64,
            y as f64 / k + origin.y as f64,
        ));
        self.point(surface, location);
        // The mask is compared with the last one, since Wayland wants an event for each press and
        // release.
        for (bit, button) in [(1u32, BTN_LEFT), (2, BTN_RIGHT), (4, BTN_MIDDLE)] {
            let (was, now) = (self.buttons & bit != 0, buttons & bit != 0);
            if was != now {
                let state = if now {
                    ButtonState::Pressed
                } else {
                    ButtonState::Released
                };
                pointer.button(
                    self,
                    &ButtonEvent {
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                        button,
                        state,
                    },
                );
            }
        }
        self.buttons = buttons;
        pointer.frame(self);
    }

    /// Scrolls by (dx, dy) pixels where the pointer is, as with two fingers on a trackpad.
    fn scroll(&mut self, window: u32, dx: i32, dy: i32) {
        if self.surface_of(window).is_none() {
            return;
        }
        let pointer = self.seat.get_pointer().unwrap();
        let time = self.started.elapsed().as_millis() as u32;
        let frame = AxisFrame::new(time)
            .source(AxisSource::Finger)
            .value(Axis::Horizontal, dx as f64 / self.scale as f64)
            .value(Axis::Vertical, dy as f64 / self.scale as f64);
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Passes on a trackpad pinch where the pointer is. `scale` is relative to the start of the
    /// pinch, in thousandths.
    fn pinch(&mut self, window: u32, phase: PinchPhase, scale: u32) {
        if self.surface_of(window).is_none() {
            return;
        }
        let pointer = self.seat.get_pointer().unwrap();
        let time = self.started.elapsed().as_millis() as u32;
        let serial = SERIAL_COUNTER.next_serial();
        match phase {
            PinchPhase::Begin => pointer.gesture_pinch_begin(
                self,
                &GesturePinchBeginEvent {
                    serial,
                    time,
                    fingers: 2,
                },
            ),
            PinchPhase::Update => pointer.gesture_pinch_update(
                self,
                &GesturePinchUpdateEvent {
                    time,
                    delta: (0.0, 0.0).into(),
                    scale: scale as f64 / 1000.0,
                    rotation: 0.0,
                },
            ),
            PinchPhase::End | PinchPhase::Cancel => pointer.gesture_pinch_end(
                self,
                &GesturePinchEndEvent {
                    serial,
                    time,
                    cancelled: phase == PinchPhase::Cancel,
                },
            ),
        }
        pointer.frame(self);
    }

    /// Asks the app in `window` for a new size, because its window on the Mac was resized. The size
    /// is in pixels and without the shadow that the app may draw. The app answers by drawing at
    /// that size.
    fn resize(&mut self, window: u32, width: u32, height: u32) {
        let k = self.scale;
        let Some(t) = self.toplevel(window) else {
            return;
        };
        t.with_pending_state(|state| {
            state.size = Some(((width / k).max(1) as i32, (height / k).max(1) as i32).into());
        });
        t.send_pending_configure();
    }
}

/// Returns a keymap on which each of the first keys of [`KEY_NAMES`] types one of `chars`, whatever
/// modifiers are held.
fn typing_keymap(chars: &[char]) -> String {
    let keys: String = chars
        .iter()
        .zip(KEY_NAMES)
        .map(|(c, (_, name))| {
            let sym = xkb::utf32_to_keysym(*c as u32).raw();
            format!("  replace key <{name}> {{ type[Group1] = \"ONE_LEVEL\", symbols[Group1] = [ 0x{sym:x} ] }};\n")
        })
        .collect();
    format!(
        "xkb_keymap {{\n\
         xkb_keycodes {{ include \"evdev+aliases(qwerty)\" }};\n\
         xkb_types {{ include \"complete\" }};\n\
         xkb_compatibility {{ include \"complete\" }};\n\
         xkb_symbols {{ include \"pc+us+inet(evdev)\"\n{keys}}};\n\
         }};\n"
    )
}
