// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds the state of the compositor, runs its main loop, and speaks Wayland with the Space's apps.
//!
//! One thread does all of it. Only what has to wait for an app (reading what it copied, or writing
//! what it pastes) is done on threads of its own, in `compositor/clipboard.rs`.
//!
//! The apps are not trusted. Every number an app gives is checked before it is used: a buffer
//! smaller than the app claims is not read ([`Image::read`]), a surface is drawn only inside its
//! window ([`blit`](crate::pixels::blit)), and a menu is moved inside its window ([`within`]). An
//! app that crashes the compositor closes the windows of its own Space and of no other. The host in
//! turn does not trust the compositor, and checks all that it is told.
//!
//! How it works:
//! 1. [`main`] maps the display memory and opens the two sockets, one for the apps and one for the
//!    host.
//! 2. [`run`] waits for either side in a loop, and carries out what has come.
//! 3. When an app commits a surface, its picture is copied, and the window it belongs to is drawn
//!    again and announced to the host ([`App::compose`]).
//! 4. About 120 times a second, the apps that asked are told that they may draw their next frame.
//!
//! The other `impl` blocks here are Smithay's handlers: Smithay is the library that decodes the
//! Wayland protocol, and it calls them with what an app asks for.
//!
//! Where it fits:
//! - `main.rs` calls [`main`], and `typing_tests.rs` calls [`run`] with a host and an app of its
//!   own.
//! - `compositor/input.rs` carries out the host's messages, `compositor/clipboard.rs` the
//!   clipboard, and `compositor/drawing.rs` draws the surfaces.

mod clipboard;
mod drawing;
mod input;

use drawing::{density, draw_tree, layer_start, shown, within};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::accents::{Accented, Accents};
use crate::arriving::Arriving;
use crate::memory::Region;
use crate::pixels::{crop, Image, Pictures};
use crate::text_input::{cursor_in, TextInputHandler, TextInputs};
use sealedoff_protocol::keymap::{xkb_keymap, TEXT_MARK};
use sealedoff_protocol::{
    encode, Decoder, FieldKind, GuestMsg, HostMsg, KeyState, PinchPhase, Rect, TextField, MAX_SIDE,
};
use smithay::backend::input::{Axis, AxisSource, ButtonState};
use smithay::desktop::{
    find_popup_root_surface, get_popup_toplevel_coords, PopupGrab, PopupKeyboardGrab, PopupKind,
    PopupManager, PopupPointerGrab, PopupUngrabStrategy,
};
use smithay::input::keyboard::{xkb, FilterResult, XkbConfig};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, Focus, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, MotionEvent,
};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::ZwpTextInputV3,
};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::{
    wl_buffer, wl_callback, wl_seat, wl_shm, wl_surface::WlSurface,
};
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, Display, DisplayHandle, ListeningSocket,
};
use smithay::utils::{Logical, Point, Rectangle, Serial, Size, Transform, SERIAL_COUNTER};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    get_parent, with_states, with_surface_tree_downward, with_surface_tree_upward,
    BufferAssignment, CompositorClientState, CompositorHandler, CompositorState,
    SubsurfaceCachedState, SurfaceAttributes, SurfaceData, TraversalAction,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::wayland::selection::data_device::{
    request_data_device_client_selection, set_data_device_focus, set_data_device_selection,
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as XdgDecoMode;
use smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::{
    Mode as KdeMode, OrgKdeKwinServerDecoration,
};
use smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode as KdeDefaultMode;
use smithay::reexports::wayland_server::WEnum;
use smithay::wayland::shell::kde::decoration::{KdeDecorationHandler, KdeDecorationState};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::viewporter::{ViewportCachedState, ViewporterState};
use smithay::wayland::shm::{with_buffer_contents, ShmHandler, ShmState};
use smithay::{
    delegate_compositor, delegate_data_device, delegate_output, delegate_pointer_gestures,
    delegate_kde_decoration, delegate_seat, delegate_shm, delegate_viewporter, delegate_xdg_decoration,
    delegate_xdg_shell,
};

/// The vsock port on which the host connects for windows, input and the clipboard. The agent has
/// 1024.
const PORT: u32 = 1025;
/// The time between two frames, at 120 a second. Apps are told no more often than this to draw.
const TICK: Duration = Duration::from_micros(8_333);

/// A window that has its place in the display memory: two slots, each for one whole picture.
struct Placed {
    /// The number by which the host and the compositor name the window.
    id: u32,
    /// The title as the host was told it when the window opened.
    title: String,
    width: u32,
    height: u32,
    /// Where the first slot starts in the display memory, in bytes. The second follows directly.
    offset: u64,
    /// The slot that the next picture goes to, 0 or 1. The host shows the other one meanwhile.
    next_slot: u32,
    /// Where the window proper starts in its surface, in logical units. An app may draw a shadow
    /// around its window, which is cut off; the host counts pointer positions from here.
    origin: Point<i32, Logical>,
}

impl Placed {
    /// Returns the message that announces this window: when it opens, and again to each host that
    /// connects later.
    fn created(&self) -> GuestMsg {
        GuestMsg::WindowCreated {
            window: self.id,
            width: self.width,
            height: self.height,
            offset: self.offset,
            title: self.title.clone(),
        }
    }

    /// Returns the size of one slot in bytes.
    fn frame_bytes(&self) -> u64 {
        self.width as u64 * self.height as u64 * 4
    }
}

/// All that the compositor knows: the state Smithay keeps for each Wayland protocol, the windows
/// and their pictures, and the connection to the host.
struct App {
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    shm_state: ShmState,
    /// Lets an app say how large its picture is shown. Firefox relies on it for a Retina screen.
    _viewporter: ViewporterState,
    seat_state: SeatState<Self>,
    seat: Seat<Self>,
    data_device_state: DataDeviceState,
    _output_manager: OutputManagerState,
    _xdg_decoration: XdgDecorationState,
    kde_decoration: KdeDecorationState,
    /// The latest picture of every surface.
    images: Pictures<WlSurface>,
    /// The windows that have a place in the display memory, by their surface.
    placed: HashMap<WlSurface, Placed>,
    /// Menus, dropdowns and tooltips (Wayland's popups). They are drawn inside their window's own
    /// picture: a Space can draw nowhere else on the Mac, so nothing it shows can pass for another
    /// Space's or the Mac's.
    popups: PopupManager,
    /// The window that each popup belongs to, also when it was opened from another popup.
    popup_roots: HashMap<WlSurface, WlSurface>,
    /// The window or popup that each subsurface was last drawn in. That one is drawn again when the
    /// subsurface is gone.
    drawn_in: HashMap<WlSurface, WlSurface>,
    /// The open menu that has the keyboard and the pointer, with the window it belongs to.
    menu: Option<(WlSurface, PopupGrab<App>)>,
    /// Where the pointer last was: the window, and the place in that window's surface.
    pointer_at: Option<(WlSurface, Point<f64, Logical>)>,
    /// The number the last window was given; the next one gets one more.
    next_id: u32,
    /// The display memory.
    region: Region,
    /// The connection to the host, while there is one.
    host: Option<File>,
    /// The apps' requests to be told when to draw their next frame.
    frame_callbacks: Vec<wl_callback::WlCallback>,
    /// When the compositor started. The times in input events are counted from here.
    started: Instant,
    /// The pointer buttons that are down, as the host's bit mask. The next mask is compared with
    /// it, which gives the presses and releases.
    buttons: u32,
    /// The one screen that the apps are shown.
    output: Output,
    /// Pixels per logical unit, 2 on a Retina screen. The protocol allows 1 to 3. The host counts
    /// in pixels, and Wayland in logical units.
    scale: u32,
    /// The size of the screen the apps are told of, in logical units. It starts as the size of a
    /// new window and grows with the largest window, because toolkits fit their menus to it.
    screen: (i32, i32),
    /// Smithay's handle to the Wayland display, for calls outside the main loop.
    dh: DisplayHandle,
    /// Where the threads that read the clipboard leave their results for the main loop.
    clip_done: (Sender<ClipRead>, Receiver<ClipRead>),
    /// Pastes from the host that are not complete yet.
    clip_in: Arriving,
    /// The apps' text fields.
    text_inputs: TextInputs,
    /// The text field the host was last told of, for each window by its number.
    fields: HashMap<u32, TextField>,
    /// The current keymap as text. [`App::type_text`] replaces it for a moment and then puts it
    /// back.
    keymap: String,
    /// The texts that single keys of the Mac's layout type, for keys that type more than one
    /// character. The keymap has a stand-in for each, counted from [`TEXT_MARK`].
    texts: Vec<String>,
    /// The dead keys that wait for their letter, in the app that has the keyboard.
    accents: Accents,
    /// The keys whose press the app was not sent, since they typed text in another way. Their
    /// release is kept from it too.
    kept_back: HashSet<u32>,
}

/// The result of reading the clipboard: the host's request number, and the bytes.
type ClipRead = (u32, Vec<u8>);

impl App {
    /// Sends `msg` to the host. Without a host nothing is sent, and a connection that fails is
    /// dropped.
    fn send(&mut self, msg: &GuestMsg) {
        let Ok(frame) = encode(msg) else { return };
        if let Some(h) = &mut self.host {
            if h.write_all(&frame).is_err() {
                self.host = None;
            }
        }
    }

    /// Copies the picture an app has drawn for `surface`, and gives the buffer back to the app. A
    /// buffer that cannot be read leaves the surface as it was.
    fn take_buffer(&mut self, surface: &WlSurface, buffer: &wl_buffer::WlBuffer) {
        let image = with_buffer_contents(buffer, |ptr, len, data| {
            let opaque = data.format != wl_shm::Format::Argb8888;
            let (place, size) = ((data.offset, data.stride), (data.width, data.height));
            // If there is no room for the new picture, the surface keeps the one it had.
            if !self.images.room(surface, size) {
                return None;
            }
            // SAFETY: Smithay has mapped the app's memory and keeps it mapped during this call:
            // `len` bytes from `ptr`. If the app shortens the memory meanwhile, the missing pages
            // read as zeros.
            unsafe { Image::read(ptr, len, place, size, opaque) }
        });
        buffer.release();
        if let Ok(Some(image)) = image {
            self.images.put(surface.clone(), image);
        }
    }

    /// Makes sure that the window `root` has two slots of `width` by `height` pixels, and tells the
    /// host about a change.
    ///
    /// A window that is new is announced with its title. One that changed its size keeps its number
    /// and moves to new slots. Returns false if there is no room in the display memory; a window
    /// that was there is then closed for the host.
    fn place(&mut self, root: &WlSurface, width: u32, height: u32) -> bool {
        // The window has a place. If its size has changed, it needs another.
        if let Some(p) = self.placed.get(root) {
            if p.width == width && p.height == height {
                return true;
            }
            let (id, old, bytes) = (p.id, p.offset, 2 * p.frame_bytes());
            self.region.release(old, bytes);
            let Some(offset) = self.region.alloc(2 * width as u64 * height as u64 * 4) else {
                self.placed.remove(root);
                self.send(&GuestMsg::WindowClosed { window: id });
                return false;
            };
            let p = self.placed.get_mut(root).unwrap();
            (p.width, p.height, p.offset, p.next_slot) = (width, height, offset, 0);
            self.send(&GuestMsg::WindowResized {
                window: id,
                width,
                height,
                offset,
            });
            return true;
        }
        // The window is new. Its title goes to the host without control characters, and shortened.
        let bytes = 2 * width as u64 * height as u64 * 4;
        let Some(offset) = self.region.alloc(bytes) else {
            return false;
        };
        self.next_id += 1;
        let id = self.next_id;
        let title = title_of(root);
        let placed = Placed {
            id,
            title,
            width,
            height,
            offset,
            next_slot: 0,
            origin: (0, 0).into(),
        };
        self.send(&placed.created());
        self.placed.insert(root.clone(), placed);
        true
    }

    /// Draws the window `root` with its layers and menus into its next slot, and tells the host.
    ///
    /// Nothing happens if the window has no picture yet, is too large, or finds no room in the
    /// display memory.
    fn compose(&mut self, root: &WlSurface) {
        let Some(base) = self.images.get(root) else {
            return;
        };
        // The frame has as many pixels to a logical unit as the picture of the window itself.
        let (shown, k) = with_states(root, |s| (shown(s, base), density(s, base)));
        let (fw, fh) = ((shown.w * k) as usize, (shown.h * k) as usize);
        if fw == 0 || fh == 0 || fw > MAX_SIDE as usize || fh > MAX_SIDE as usize {
            return;
        }
        // The app says which part of its surface is the window, without the shadow. That part is
        // turned into pixels and kept inside the frame.
        let geometry = with_states(root, |s| {
            s.cached_state
                .get::<smithay::wayland::shell::xdg::SurfaceCachedState>()
                .current()
                .geometry
        });
        let (cx, cy, cw, ch) = match geometry {
            Some(g) => {
                let x = (g.loc.x * k).clamp(0, fw as i32 - 1) as usize;
                let y = (g.loc.y * k).clamp(0, fh as i32 - 1) as usize;
                let w = ((g.size.w * k).max(1) as usize).min(fw - x);
                let h = ((g.size.h * k).max(1) as usize).min(fh - y);
                (x, y, w, h)
            }
            None => (0, 0, fw, fh),
        };
        if !self.place(root, cw as u32, ch as u32) {
            return;
        }
        // The screen that the apps are told of grows with the largest window.
        let (w, h) = (cw as i32 / k, ch as i32 / k);
        if w > self.screen.0 || h > self.screen.1 {
            self.screen = (w.max(self.screen.0), h.max(self.screen.1));
            self.tell_screen();
        }
        // The window and its layers are drawn first.
        let mut frame = vec![0u8; fw * fh * 4];
        draw_tree(&mut frame, fw, fh, &self.images, root, (0, 0).into(), k);
        // Its menus go over it. Smithay lists the topmost first, so they are drawn in reverse.
        let origin: Point<i32, Logical> = ((cx as i32) / k, (cy as i32) / k).into();
        let popups: Vec<_> = PopupManager::popups_for_surface(root).collect();
        for (popup, at) in popups.iter().rev() {
            let at = origin + *at - popup.geometry().loc;
            draw_tree(&mut frame, fw, fh, &self.images, popup.wl_surface(), at, k);
        }
        // The shadow is cut off, and the picture goes into the slot that is not shown now.
        if (cw, ch) != (fw, fh) {
            frame = crop(&frame, fw, (cx, cy), (cw, ch));
        }
        let p = self.placed.get_mut(root).unwrap();
        p.origin = origin;
        let slot = p.next_slot;
        p.next_slot ^= 1;
        let at = p.offset + slot as u64 * p.frame_bytes();
        let id = p.id;
        self.region.write(at, &frame);
        self.send(&GuestMsg::WindowDamage {
            window: id,
            slot,
            rects: vec![Rect {
                x: 0,
                y: 0,
                w: cw as u32,
                h: ch as u32,
            }],
        });
    }

    /// Returns how many pixels a logical unit has in the picture `root` last drew.
    fn density_of(&self, root: &WlSurface) -> i32 {
        self.images
            .get(root)
            .map_or(1, |image| with_states(root, |s| density(s, image)))
    }

    /// Tells the apps the current size and scale of the screen.
    fn tell_screen(&self) {
        announce_screen(&self.output, self.screen, self.scale as i32);
    }

    /// Frees the place of the window `root`, if it has one, and tells the host that it is closed.
    fn forget(&mut self, root: &WlSurface) {
        if let Some(p) = self.placed.remove(root) {
            self.region.release(p.offset, 2 * p.frame_bytes());
            self.send(&GuestMsg::WindowClosed { window: p.id });
        }
    }

    /// Finds the surface under the point `at` of the window `root`, and where that surface starts.
    ///
    /// The topmost menu that holds the point comes first, its shadow not counted, and then the
    /// window. In either, it is the topmost layer that takes the pointer there: Chromium's bubbles,
    /// for instance, are layers of its window.
    fn under(&self, root: &WlSurface, at: Point<f64, Logical>) -> (WlSurface, Point<f64, Logical>) {
        let origin = self.placed.get(root).map(|p| p.origin).unwrap_or_default();
        for (popup, place) in PopupManager::popups_for_surface(root) {
            let surface = popup.wl_surface();
            let Some(image) = self.images.get(surface) else {
                continue;
            };
            // A popup that has not said how large it is counts with its whole picture.
            let mut geometry = popup.geometry();
            if geometry.size.w <= 0 || geometry.size.h <= 0 {
                geometry.size = with_states(surface, |s| shown(s, image));
            }
            let shown = Rectangle::new(origin + place, geometry.size);
            if shown.to_f64().contains(at) {
                return self.layer_under(surface, shown.loc - geometry.loc, at);
            }
        }
        self.layer_under(root, (0, 0).into(), at)
    }

    /// Finds the topmost surface among `top` and its subsurfaces that takes the pointer at `at`,
    /// and where it starts. Returns `top`, which starts at `start`, if none does.
    fn layer_under(
        &self,
        top: &WlSurface,
        start: Point<i32, Logical>,
        at: Point<f64, Logical>,
    ) -> (WlSurface, Point<f64, Logical>) {
        let mut found = None;
        with_surface_tree_downward(
            top,
            start,
            |s, st, p| TraversalAction::DoChildren(layer_start(top, s, st, p)),
            |s, st, p| {
                let Some(image) = self.images.get(s).filter(|_| found.is_none()) else {
                    return;
                };
                let start = layer_start(top, s, st, p);
                let inside = Rectangle::new(start, shown(st, image))
                    .to_f64()
                    .contains(at);
                let mut attrs = st.cached_state.get::<SurfaceAttributes>();
                let takes = attrs.current().input_region.as_ref().is_none_or(|region| {
                    region.contains((at - start.to_f64()).to_i32_floor::<i32>())
                });
                if inside && takes {
                    found = Some((s.clone(), start.to_f64()));
                }
            },
            |_, _, _| true,
        );
        found.unwrap_or_else(|| (top.clone(), start.to_f64()))
    }

    /// Draws a window again. `top` is the window itself, or a popup that belongs to it.
    fn redraw(&mut self, top: &WlSurface) {
        if let Some(window) = self.popup_roots.get(top).cloned() {
            self.compose(&window);
        }
        if self
            .xdg_shell_state
            .toplevel_surfaces()
            .iter()
            .any(|t| t.wl_surface() == top)
        {
            self.compose(top);
        }
    }

    /// Returns the place of a popup, relative to its parent. That is where the app asks for it,
    /// moved and if necessary shrunk to fit into its window.
    fn popup_place(
        &self,
        popup: &PopupSurface,
        positioner: PositionerState,
    ) -> Rectangle<i32, Logical> {
        let kind = PopupKind::Xdg(popup.clone());
        let placed = find_popup_root_surface(&kind)
            .ok()
            .and_then(|root| self.placed.get(&root).map(|p| (self.density_of(&root), p)));
        let Some((k, p)) = placed else {
            return positioner.get_geometry();
        };
        // The window is expressed from the popup's parent, since popup positions are relative to
        // it.
        let at = get_popup_toplevel_coords(&kind);
        let window = Rectangle::new(
            (-at.x, -at.y).into(),
            (p.width as i32 / k, p.height as i32 / k).into(),
        );
        within(window, positioner.get_unconstrained_geometry(window))
    }

    /// Closes the open menu if it belongs to another window than `window`, as a click elsewhere
    /// would. Otherwise the menu would go on taking the keys meant for `window`.
    fn leave_menu(&mut self, window: &WlSurface) {
        let Some((root, mut grab)) = self.menu.take() else {
            return;
        };
        if grab.has_ended() {
            return;
        }
        if root == *window {
            self.menu = Some((root, grab));
            return;
        }
        grab.ungrab(PopupUngrabStrategy::All);
        let time = self.started.elapsed().as_millis() as u32;
        self.seat.get_keyboard().unwrap().unset_grab(self);
        let pointer = self.seat.get_pointer().unwrap();
        pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), time);
        self.compose(&root);
    }
}

/// Returns the title that the app gave its window, without control characters and cut to the length
/// the host accepts.
fn title_of(root: &WlSurface) -> String {
    with_states(root, |s| {
        s.data_map
            .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
            .and_then(|d| d.lock().ok().and_then(|d| d.title.clone()))
    })
    .unwrap_or_default()
    .chars()
    .filter(|c| !c.is_control())
    .take(sealedoff_protocol::MAX_TITLE)
    .collect()
}

/// The size that a new window is asked to have, and the first size of the screen, in logical units.
const FIRST_SIZE: (i32, i32) = (1440, 900);

/// Tells the apps of a screen of `size` logical units with `scale` pixels to each.
///
/// The size of a Wayland mode is in pixels. If the scale were left out, the screen would seem too
/// small, and toolkits would squeeze their menus into it.
fn announce_screen(output: &Output, size: (i32, i32), scale: i32) {
    let mode = OutputMode {
        size: (size.0 * scale, size.1 * scale).into(),
        refresh: 120_000,
    };
    if let Some(old) = output.current_mode().filter(|old| *old != mode) {
        output.delete_mode(old);
    }
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(Scale::Integer(scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
}

/// Smithay calls this about surfaces: when an app has drawn one, and when one is gone.
impl CompositorHandler for App {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    /// Takes over what an app has changed on a surface since its last commit, and draws its window
    /// again.
    fn commit(&mut self, surface: &WlSurface) {
        let (buffer, callbacks) = with_states(surface, |states| {
            let mut attrs = states.cached_state.get::<SurfaceAttributes>();
            let current = attrs.current();
            (
                current.buffer.take(),
                std::mem::take(&mut current.frame_callbacks),
            )
        });
        // The new picture is copied, or the old one is dropped.
        match buffer {
            Some(BufferAssignment::NewBuffer(b)) => self.take_buffer(surface, &b),
            Some(BufferAssignment::Removed) => {
                self.images.remove(surface);
            }
            None => {}
        }
        // A subsurface is drawn in the surface at the top of its tree.
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
            // An app draws a popup only after it was told where the popup is.
            if !popup.is_initial_configure_sent() {
                let _ = popup.send_configure();
            }
        }
        // If a subsurface has moved to another window, the one it was in is drawn again too.
        let before = if root == *surface {
            self.drawn_in.remove(surface)
        } else {
            self.drawn_in.insert(surface.clone(), root.clone())
        };
        if let Some(before) = before.filter(|b| *b != root) {
            self.redraw(&before);
        }
        self.redraw(&root);
        self.frame_callbacks.extend(callbacks);
    }

    /// Forgets a surface that is gone, and draws the window again that it was part of.
    fn destroyed(&mut self, surface: &WlSurface) {
        self.images.remove(surface);
        self.drawn_in.retain(|_, top| top != surface);
        if let Some(top) = self.drawn_in.remove(surface) {
            self.redraw(&top);
        }
        if let Some(window) = self.popup_roots.remove(surface) {
            self.compose(&window);
        }
        if self.pointer_at.as_ref().is_some_and(|(w, _)| w == surface) {
            self.pointer_at = None;
        }
        self.forget(surface);
    }
}

impl BufferHandler for App {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for App {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

/// Smithay calls this about windows and menus: when one opens, moves or closes.
impl XdgShellHandler for App {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    /// Asks a new window for its first size and gives it the keyboard. The host learns of the
    /// window only when it has a picture.
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
            state.decoration_mode = Some(XdgDecoMode::ServerSide);
            state.size = Some(FIRST_SIZE.into());
        });
        surface.send_configure();
        // An app takes its scale from the screens its surface is on.
        self.output.enter(surface.wl_surface());
        let keyboard = self.seat.get_keyboard().unwrap();
        keyboard.set_focus(
            self,
            Some(surface.wl_surface().clone()),
            SERIAL_COUNTER.next_serial(),
        );
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.forget(surface.wl_surface());
    }

    /// Places a new popup and notes the window it belongs to.
    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        let geometry = self.popup_place(&surface, positioner);
        surface.with_pending_state(|state| {
            state.geometry = geometry;
            state.positioner = positioner;
        });
        // The popup is put on the screen, as a window is, so that the app draws it at the screen's
        // scale.
        self.output.enter(surface.wl_surface());
        let kind = PopupKind::Xdg(surface.clone());
        if let Ok(root) = find_popup_root_surface(&kind) {
            self.popup_roots.insert(surface.wl_surface().clone(), root);
        }
        let _ = self.popups.track_popup(kind);
    }

    /// Gives the keyboard and the pointer to a menu. A click outside its app then closes it.
    fn grab(&mut self, surface: PopupSurface, _seat: wl_seat::WlSeat, serial: Serial) {
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        self.leave_menu(&root);
        self.popups.cleanup();
        let seat = self.seat.clone();
        let Ok(grab) = self.popups.grab_popup(root.clone(), kind, &seat, serial) else {
            return;
        };
        let keyboard = seat.get_keyboard().unwrap();
        keyboard.set_focus(self, grab.current_grab(), serial);
        keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        let pointer = seat.get_pointer().unwrap();
        pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        self.menu = Some((root, grab));
    }

    /// Moves an open popup to where its app now asks for it.
    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        let geometry = self.popup_place(&surface, positioner);
        surface.with_pending_state(|state| {
            state.geometry = geometry;
            state.positioner = positioner;
        });
        surface.send_repositioned(token);
    }

    /// Draws the window again without the popup that has closed.
    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.images.remove(surface.wl_surface());
        let Some(window) = self.popup_roots.remove(surface.wl_surface()) else {
            return;
        };
        self.popups.cleanup();
        self.compose(&window);
        // What was under the menu has the pointer again at once, without waiting for it to move.
        if let Some((root, at)) = self.pointer_at.clone() {
            self.point(root, at);
            self.seat.get_pointer().unwrap().frame(self);
        }
    }
}

/// Window frames, for apps that speak the xdg-decoration protocol: GTK 4, Qt and foot.
///
/// The Mac draws the frame of each window, with the Space's colour and the title (AP-2). So every
/// app is told that the compositor decorates, and that it must not draw a title bar of its own. An
/// app that asks to do it itself gets the same answer again.
impl XdgDecorationHandler for App {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        server_decorated(&toplevel);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: XdgDecoMode) {
        server_decorated(&toplevel);
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        server_decorated(&toplevel);
    }
}

/// Tells the app that it must not draw a title bar for this window.
fn server_decorated(toplevel: &ToplevelSurface) {
    toplevel.with_pending_state(|state| state.decoration_mode = Some(XdgDecoMode::ServerSide));
    if toplevel.is_initial_configure_sent() {
        toplevel.send_pending_configure();
    }
}

/// Window frames again, in the older protocol from KDE that GTK 3 speaks (Firefox, LibreOffice).
/// The answer is the same.
impl KdeDecorationHandler for App {
    fn kde_decoration_state(&self) -> &KdeDecorationState {
        &self.kde_decoration
    }

    fn new_decoration(&mut self, _surface: &WlSurface, decoration: &OrgKdeKwinServerDecoration) {
        decoration.mode(KdeMode::Server);
    }

    fn request_mode(
        &mut self,
        _surface: &WlSurface,
        decoration: &OrgKdeKwinServerDecoration,
        _mode: WEnum<KdeMode>,
    ) {
        decoration.mode(KdeMode::Server);
    }
}

/// The seat: Wayland's name for one keyboard and one pointer that belong together.
impl SeatHandler for App {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    /// Follows the keyboard to the surface that has it now. Only that app is told what it can
    /// paste, and only its text field is open.
    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        use smithay::reexports::wayland_server::Resource;
        let client = focused.and_then(|s| self.dh.get_client(s.id()).ok());
        set_data_device_focus(&self.dh, seat, client);
        self.text_inputs.focus(focused);
        self.accents.clear();
    }
}

impl OutputHandler for App {}

impl DataDeviceHandler for App {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for App {}
impl ServerDndGrabHandler for App {
    fn send(&mut self, _mime_type: String, _fd: std::os::fd::OwnedFd, _seat: Seat<Self>) {}
}

/// What Smithay keeps for each app that is connected.
#[derive(Default)]
struct ClientState {
    compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

delegate_compositor!(App);
delegate_shm!(App);
delegate_xdg_shell!(App);
delegate_seat!(App);
delegate_output!(App);
delegate_data_device!(App);
delegate_pointer_gestures!(App);
delegate_viewporter!(App);
delegate_xdg_decoration!(App);
delegate_kde_decoration!(App);
delegate_global_dispatch!(App: [ZwpTextInputManagerV3: ()] => TextInputs);
delegate_dispatch!(App: [ZwpTextInputManagerV3: ()] => TextInputs);
delegate_dispatch!(App: [ZwpTextInputV3: ()] => TextInputs);

impl TextInputHandler for App {
    fn text_inputs(&mut self) -> &mut TextInputs {
        &mut self.text_inputs
    }
}

/// Runs the compositor until the VM ends.
///
/// It prints `COMPOSITOR READY` when apps can connect; the agent waits for that line before it
/// starts any. The program ends with an error if there is no display memory, or if a socket cannot
/// be opened.
pub fn main() {
    let region = match Region::find() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("sealedoff-guest-compositor: {e}");
            std::process::exit(1);
        }
    };
    let host_listener = vsock_listen(PORT).expect("vsock listen");
    std::env::set_var("XDG_RUNTIME_DIR", "/run");
    let listener = ListeningSocket::bind("wayland-0").expect("wayland socket");
    println!("COMPOSITOR READY");
    let _ = std::io::stdout().flush();
    run(region, host_listener, listener)
}

/// Returns how many bytes of pictures the compositor keeps: a quarter of the VM's memory.
fn room_for_pictures() -> usize {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let total = info.lines().find_map(|l| l.strip_prefix("MemTotal:"));
    let kb = total.and_then(|t| t.trim().trim_end_matches("kB").trim().parse::<usize>().ok());
    // If the kernel does not say how much memory there is, 1 GB is assumed.
    kb.unwrap_or(1 << 20) / 4 * 1024
}

impl App {
    /// Makes the state at the start, before any app or the host has connected: one screen, one
    /// keyboard and one pointer, and the protocols that apps can use.
    fn new(dh: &DisplayHandle, region: Region) -> Self {
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "seat0");
        seat.add_keyboard(Default::default(), 200, 25)
            .expect("keyboard");
        seat.add_pointer();
        // Offers apps the trackpad's pinch, with which Firefox zooms.
        let _gestures = PointerGesturesState::new::<App>(dh);
        let output_manager = OutputManagerState::new_with_xdg_output::<App>(dh);
        let output = Output::new(
            "sealedoff-0".into(),
            PhysicalProperties {
                size: (300, 190).into(),
                subpixel: Subpixel::Unknown,
                make: "SealedOff".into(),
                model: "Space".into(),
            },
        );
        let _global = output.create_global::<App>(dh);
        dh.create_global::<App, ZwpTextInputManagerV3, _>(1, ());
        announce_screen(&output, FIRST_SIZE, 1);

        let mut app = App {
            compositor_state: CompositorState::new::<App>(dh),
            xdg_shell_state: XdgShellState::new::<App>(dh),
            shm_state: ShmState::new::<App>(dh, vec![]),
            _viewporter: ViewporterState::new::<App>(dh),
            seat_state,
            seat,
            data_device_state: DataDeviceState::new::<App>(dh),
            _output_manager: output_manager,
            _xdg_decoration: XdgDecorationState::new::<App>(dh),
            kde_decoration: KdeDecorationState::new::<App>(dh, KdeDefaultMode::Server),
            images: Pictures::new(room_for_pictures()),
            placed: HashMap::new(),
            popups: PopupManager::default(),
            popup_roots: HashMap::new(),
            drawn_in: HashMap::new(),
            menu: None,
            pointer_at: None,
            next_id: 0,
            region,
            host: None,
            frame_callbacks: Vec::new(),
            started: Instant::now(),
            buttons: 0,
            output,
            scale: 1,
            screen: FIRST_SIZE,
            dh: dh.clone(),
            clip_done: std::sync::mpsc::channel(),
            clip_in: Arriving::default(),
            text_inputs: TextInputs::default(),
            fields: HashMap::new(),
            keymap: String::new(),
            texts: Vec::new(),
            accents: Accents::default(),
            kept_back: HashSet::new(),
        };
        app.keep_keymap();
        app
    }

    /// Accepts a connection from the host, in place of the one before.
    ///
    /// The host is told that this compositor takes composed text, and then of every window that is
    /// open. The apps' text fields follow at the next tick.
    fn take_host(&mut self, host_listener: i32, decoder: &mut Decoder<HostMsg>) {
        let nobody = std::ptr::null_mut();
        // SAFETY: the socket is open. The caller's address is not asked for, so the call writes
        // nothing.
        let fd = unsafe {
            libc::accept4(
                host_listener,
                nobody,
                std::ptr::null_mut(),
                libc::SOCK_CLOEXEC,
            )
        };
        if fd >= 0 {
            // SAFETY: the descriptor was just made, and nothing else owns it.
            self.host = Some(unsafe { File::from_raw_fd(fd) });
            *decoder = Decoder::new();
            self.send(&GuestMsg::TakesText);
            self.fields.clear();
            // The host has to be told of every window that is open, oldest first. Each is drawn
            // again too, because after a pause the display memory starts empty.
            let mut windows: Vec<(u32, WlSurface, GuestMsg)> = self
                .placed
                .iter()
                .map(|(s, p)| (p.id, s.clone(), p.created()))
                .collect();
            windows.sort_by_key(|w| w.0);
            for (_, surface, window) in &windows {
                self.send(window);
                self.compose(surface);
            }
        }
    }

    /// Reads what the host has sent, and carries out each complete message. The connection is
    /// dropped when the host has closed it or sends something that is no message, and [`run`] then
    /// waits for a new one.
    fn hear_host(&mut self, decoder: &mut Decoder<HostMsg>) {
        let mut buf = [0u8; 4096];
        let n = self
            .host
            .as_mut()
            .map(|h| h.read(&mut buf).unwrap_or(0))
            .unwrap_or(0);
        if n == 0 {
            self.host = None;
        } else {
            decoder.push(&buf[..n]);
            loop {
                match decoder.next_msg() {
                    Ok(Some(m)) => self.handle_host(m),
                    Ok(None) => break,
                    // The stream cannot be read any further from here.
                    Err(_) => {
                        self.host = None;
                        break;
                    }
                }
            }
        }
    }
}

/// Runs the main loop, with apps connecting on `listener` and the host on `host_listener`. It never
/// returns.
pub(crate) fn run(region: Region, host_listener: i32, listener: ListeningSocket) {
    let mut display: Display<App> = Display::new().expect("display");
    let mut app = App::new(&display.handle(), region);

    let mut decoder = Decoder::<HostMsg>::new();
    let mut next_tick = Instant::now();
    loop {
        // Waits until an app or the host has something to say, or until the next tick.
        let host_fd = app.host.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1);
        let mut fds = [
            libc::pollfd {
                fd: display.backend().poll_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: listener.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: host_listener,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: host_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let wait = next_tick
            .saturating_duration_since(Instant::now())
            .as_millis() as i32;
        // SAFETY: the pointer and the count are those of one live array.
        unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as libc::nfds_t,
                wait.clamp(0, 100),
            )
        };
        // At each tick the apps may draw again, and the host hears of a change in the text fields.
        if Instant::now() >= next_tick {
            let now = app.started.elapsed().as_millis() as u32;
            for cb in app.frame_callbacks.drain(..) {
                cb.done(now);
            }
            app.tell_fields();
            next_tick = Instant::now() + TICK;
        }
        // New connections, and then what the host and the apps have sent.
        if fds[1].revents != 0 {
            if let Ok(Some(stream)) = listener.accept() {
                let _ = display
                    .handle()
                    .insert_client(stream, Arc::new(ClientState::default()));
            }
        }
        if fds[2].revents != 0 {
            app.take_host(host_listener, &mut decoder);
        }
        if host_fd >= 0 && fds[3].revents != 0 {
            app.hear_host(&mut decoder);
        }
        let _ = display.dispatch_clients(&mut app);
        app.popups.cleanup();
        let _ = display.flush_clients();
        // What the clipboard's threads have finished reading goes to the host.
        while let Ok((request, data)) = app.clip_done.1.try_recv() {
            app.clipboard_reply(request, data);
        }
    }
}

/// Opens a vsock socket that listens on `port`, and returns its descriptor, which stays open. The
/// agent has the same few calls; the two programs share no crate that may hold unsafe code.
fn vsock_listen(port: u32) -> std::io::Result<i32> {
    // SAFETY: the calls take numbers, and one address that is passed with its own length.
    unsafe {
        let fd = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut addr: libc::sockaddr_vm = std::mem::zeroed();
        addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
        addr.svm_port = port;
        addr.svm_cid = libc::VMADDR_CID_ANY;
        let len = std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t;
        if libc::bind(fd, &addr as *const _ as *const libc::sockaddr, len) < 0
            || libc::listen(fd, 1) < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        Ok(fd)
    }
}
