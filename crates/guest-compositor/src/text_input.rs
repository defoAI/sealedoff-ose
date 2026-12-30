// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives composed text to apps that have text fields, over Wayland's text-input protocol.
//!
//! Text is composed when several keys make one character, as in Japanese, or when an accent is
//! chosen for a letter. The Mac's input method does the composing. Here its text is passed to the
//! app, and the app says where its cursor is and what kind of field that is in. GTK, Firefox,
//! LibreOffice and foot speak this protocol.
//!
//! Smithay has an implementation of its own, but that one only serves an input method that runs as
//! a Wayland client. A Space has none, so the protocol's objects are kept here.
//!
//! How it works:
//! 1. An app makes an [`Input`] object for its keyboard, and is told which of its surfaces has the
//!    keyboard.
//! 2. When the cursor goes into a field, the app describes the field and ends the description with
//!    a commit. What it said then counts as a whole.
//! 3. The host's text is sent to the app that has the keyboard, if its field is open.
//!
//! Where it fits:
//! - `compositor/input.rs` calls [`TextInputs`] with text from the host, and tells the host about
//!   the field.
//! - `compositor.rs` calls [`TextInputs::focus`] when the keyboard moves, and Smithay calls the
//!   handlers at the end of this file with the apps' requests.

use sealedoff_protocol::{FieldKind, TextField, MAX_SIDE};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    backend::ClientId, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
    WEnum,
};
use smithay::utils::{Logical, Rectangle};

/// What an app has said about its text field.
#[derive(Default, Clone)]
struct Said {
    /// Whether the cursor is in a field.
    enabled: bool,
    /// The kind of field, if the app has said it.
    kind: Option<FieldKind>,
    /// Where the text cursor is in the app's surface, if the app has said it.
    cursor: Option<Rectangle<i32, Logical>>,
    /// The text before the cursor, if the app tells it. It gives the number of bytes that some
    /// characters take.
    before: Option<String>,
}

impl Said {
    /// Returns whether the field shows only dots. It then holds a password, whatever kind the app
    /// has named: Firefox names none for the field a window opens with.
    fn masked(&self) -> bool {
        self.before
            .as_ref()
            .is_some_and(|t| !t.is_empty() && t.chars().all(|c| matches!(c, '●' | '•')))
    }
}

/// A text-input object of an app. An app has one for each time it asked.
struct Input {
    object: ZwpTextInputV3,
    /// The surface of this app that has the keyboard, while one does.
    entered: Option<WlSurface>,
    /// What the app has said since its last commit, which does not count yet.
    next: Said,
    /// What counts: all that the app had said at its last commit.
    now: Said,
    /// How many times the app has committed. Each answer names this number, so that the app knows
    /// which of its states the answer is for.
    commits: u32,
    /// The last composed text, with its cursor. It is sent once more after the app's next commit,
    /// because foot ignores an answer that names an older commit.
    again: Option<(String, u32, u32)>,
}

impl Input {
    /// Shows the app the text that is being composed; an empty text takes away what was shown.
    /// `from` and `to` are the selected part, in bytes.
    fn preedit(&self, text: &str, from: u32, to: u32) {
        if !text.is_empty() {
            self.object
                .preedit_string(Some(text.into()), from as i32, to as i32);
        }
        self.object.done(self.commits);
    }
}

/// The text-input objects of all apps, and the surface that has the keyboard.
#[derive(Default)]
pub struct TextInputs {
    inputs: Vec<Input>,
    focus: Option<WlSurface>,
}

/// Returns whether two objects belong to the same app.
fn same_client(a: &impl Resource, b: &impl Resource) -> bool {
    a.id().same_client_as(&b.id())
}

impl TextInputs {
    /// Moves to `surface`, which has the keyboard now, or to none. The app that had it is told that
    /// it left, and what it said about its field is forgotten.
    pub fn focus(&mut self, surface: Option<&WlSurface>) {
        if self.focus.as_ref() == surface {
            return;
        }
        self.focus = surface.cloned();
        for i in &mut self.inputs {
            if let Some(old) = i.entered.take() {
                if old.is_alive() {
                    i.object.leave(&old);
                }
                (i.next, i.now, i.again) = Default::default();
            }
            if let Some(new) = surface.filter(|s| same_client(*s, &i.object)) {
                i.object.enter(new);
                i.entered = Some(new.clone());
            }
        }
    }

    /// Returns the object of the app that has the keyboard, if the cursor is in a field.
    fn open(&self) -> Option<&Input> {
        self.inputs
            .iter()
            .find(|i| i.entered.is_some() && i.now.enabled)
    }

    /// Returns the same as [`Self::open`], to be changed.
    fn open_mut(&mut self) -> Option<&mut Input> {
        self.inputs
            .iter_mut()
            .find(|i| i.entered.is_some() && i.now.enabled)
    }

    /// Returns where composed text would go now, and the cursor's place in the app's own surface.
    ///
    /// An app that has never made a text-input object gets its text as key presses
    /// ([`TextField::Keys`]).
    pub fn field(&self) -> (TextField, Option<Rectangle<i32, Logical>>) {
        let Some(focus) = &self.focus else {
            return (TextField::None, None);
        };
        match self.open() {
            Some(i) => (
                TextField::Text {
                    kind: if i.now.masked() {
                        FieldKind::Secret
                    } else {
                        i.now.kind.unwrap_or(FieldKind::Plain)
                    },
                    cursor: None,
                },
                i.now.cursor,
            ),
            None if self.inputs.iter().any(|i| same_client(&i.object, focus)) => {
                (TextField::None, None)
            }
            None => (TextField::Keys, None),
        }
    }

    /// Shows `text` in the open field as being composed. Does nothing without an open field.
    pub fn preedit(&mut self, text: &str, from: u32, to: u32) {
        if let Some(i) = self.open_mut() {
            i.preedit(text, from, to);
            i.again =
                (i.now.kind == Some(FieldKind::Terminal)).then(|| (text.to_string(), from, to));
        }
    }

    /// Returns how many bytes the last `replace` characters before the cursor take, which is how an
    /// app is asked to delete them. Returns `None` if no field is open, or if the app has not said
    /// what is before the cursor.
    pub fn deletable(&self, replace: u32) -> Option<u32> {
        let before = self.open()?.now.before.as_ref()?;
        let bytes = before
            .chars()
            .rev()
            .take(replace as usize)
            .map(char::len_utf8)
            .sum::<usize>();
        (bytes > 0).then_some(bytes as u32)
    }

    /// Puts finished `text` in the open field, in place of the `delete` bytes before the cursor.
    /// Returns false if no field is open.
    pub fn commit(&mut self, text: &str, delete: u32) -> bool {
        let Some(i) = self.open_mut() else {
            return false;
        };
        if delete > 0 {
            i.object.delete_surrounding_text(delete, 0);
        }
        i.object.commit_string(Some(text.into()));
        i.object.done(i.commits);
        true
    }

    /// Returns the entry for a text-input object.
    fn input(&mut self, object: &ZwpTextInputV3) -> Option<&mut Input> {
        self.inputs.iter_mut().find(|i| i.object == *object)
    }
}

/// Turns the cursor's place from logical units into the window's pixels, `k` to a unit, and keeps
/// it within the largest window there can be.
pub fn cursor_in(rect: Rectangle<i32, Logical>, k: i32) -> sealedoff_protocol::Rect {
    let px = |v: i32| v.saturating_mul(k).clamp(0, MAX_SIDE as i32) as u32;
    sealedoff_protocol::Rect {
        x: px(rect.loc.x),
        y: px(rect.loc.y),
        w: px(rect.size.w),
        h: px(rect.size.h),
    }
}

/// Returns the kind of field for what an app says of its content. A field is secret if either the
/// hint or the purpose says so.
fn kind_of(hint: WEnum<ContentHint>, purpose: WEnum<ContentPurpose>) -> FieldKind {
    let hidden = ContentHint::HiddenText | ContentHint::SensitiveData;
    match (hint, purpose) {
        (_, WEnum::Value(ContentPurpose::Password | ContentPurpose::Pin)) => FieldKind::Secret,
        (WEnum::Value(h), _) if h.intersects(hidden) => FieldKind::Secret,
        (_, WEnum::Value(ContentPurpose::Terminal)) => FieldKind::Terminal,
        _ => FieldKind::Plain,
    }
}

/// What the state of the compositor has to offer, so that the handlers below can reach the apps'
/// text-input objects.
pub trait TextInputHandler {
    fn text_inputs(&mut self) -> &mut TextInputs;
}

/// An app connects to the protocol.
impl<D> GlobalDispatch<ZwpTextInputManagerV3, (), D> for TextInputs
where
    D: GlobalDispatch<ZwpTextInputManagerV3, ()> + Dispatch<ZwpTextInputManagerV3, ()> + 'static,
{
    fn bind(
        _: &mut D,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwpTextInputManagerV3>,
        _: &(),
        init: &mut DataInit<'_, D>,
    ) {
        init.init(resource, ());
    }
}

/// An app makes a text-input object.
impl<D> Dispatch<ZwpTextInputManagerV3, (), D> for TextInputs
where
    D: TextInputHandler
        + Dispatch<ZwpTextInputManagerV3, ()>
        + Dispatch<ZwpTextInputV3, ()>
        + 'static,
{
    fn request(
        state: &mut D,
        _: &Client,
        _: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, D>,
    ) {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            let object = init.init(id, ());
            let all = state.text_inputs();
            // The app may have the keyboard already, and is then told so at once.
            let entered = all
                .focus
                .clone()
                .filter(|s| s.is_alive() && same_client(s, &object));
            if let Some(s) = &entered {
                object.enter(s);
            }
            all.inputs.push(Input {
                object,
                entered,
                next: Said::default(),
                now: Said::default(),
                commits: 0,
                again: None,
            });
        }
    }
}

/// An app says something about its field. Until its commit this is only collected.
impl<D> Dispatch<ZwpTextInputV3, (), D> for TextInputs
where
    D: TextInputHandler + Dispatch<ZwpTextInputV3, ()> + 'static,
{
    fn request(
        state: &mut D,
        _: &Client,
        object: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, D>,
    ) {
        use zwp_text_input_v3::Request;
        let Some(i) = state.text_inputs().input(object) else {
            return;
        };
        match request {
            // A field that is opened starts without anything that was said of the last.
            Request::Enable => {
                i.next = Said {
                    enabled: true,
                    ..Said::default()
                }
            }
            Request::Disable => i.next = Said::default(),
            // `cursor` is a place in bytes. One inside a character or past the end is ignored.
            Request::SetSurroundingText { text, cursor, .. } => {
                i.next.before = usize::try_from(cursor)
                    .ok()
                    .and_then(|c| text.get(..c))
                    .map(Into::into);
            }
            Request::SetContentType { hint, purpose } => i.next.kind = Some(kind_of(hint, purpose)),
            Request::SetCursorRectangle {
                x,
                y,
                width,
                height,
            } => {
                i.next.cursor = Some(Rectangle::new(
                    (x, y).into(),
                    (width.max(0), height.max(0)).into(),
                ));
            }
            Request::Commit => {
                i.commits = i.commits.wrapping_add(1);
                if i.entered.is_some() {
                    i.now = i.next.clone();
                    // The composed text is repeated under the number of this commit.
                    if let Some((text, from, to)) = i.again.take() {
                        i.preedit(&text, from, to);
                    }
                }
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut D, _: ClientId, object: &ZwpTextInputV3, _: &()) {
        state.text_inputs().inputs.retain(|i| i.object != *object);
    }
}
