// SPDX-License-Identifier: GPL-3.0-or-later
//! File drops on Wayland (KDE): winit 0.30 has no Wayland drag and drop, so
//! the compositor showed a no-entry cursor. This module joins winit's own
//! `wl_display` connection with a separate event queue, binds a data device
//! on the seat, and accepts `text/uri-list` offers (what Dolphin sends).
//! Several data devices per seat are allowed (Slint's clipboard has one
//! too); each gets the drag events.
//!
//! winit reads the socket; libwayland sorts our events into our queue; the
//! UI thread dispatches that queue from its 10 ms housekeeping timer. The
//! dropped bytes arrive through a pipe, read on a short-lived thread.

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::sync::mpsc;

use wayland_client::backend::{Backend, ObjectId};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};

use crate::trace::trace;

const URI_LIST: &str = "text/uri-list";

#[derive(Default)]
struct State {
    seat: Option<WlSeat>,
    manager: Option<WlDataDeviceManager>,
    device: Option<WlDataDevice>,
    mimes: HashMap<ObjectId, Vec<String>>,
    hovering: Option<WlDataOffer>,
    selection: Option<WlDataOffer>,
    /// offers whose data is being read; finished once the reader reports
    reading: Vec<WlDataOffer>,
    conn: Option<Connection>,
    tx: Option<mpsc::Sender<(ObjectId, Vec<PathBuf>)>>,
}

pub struct WaylandDrops {
    queue: EventQueue<State>,
    state: State,
    rx: mpsc::Receiver<(ObjectId, Vec<PathBuf>)>,
}

impl WaylandDrops {
    /// `display` is winit's `struct wl_display *` (from the window handle).
    pub fn new(display: *mut c_void) -> Option<Self> {
        if display.is_null() {
            return None;
        }
        // Safety: the display belongs to winit's event loop, which lives for
        // the whole program (we exit the process right after it ends).
        let backend = unsafe { Backend::from_foreign_display(display as *mut _) };
        let conn = Connection::from_backend(backend);
        let queue: EventQueue<State> = conn.new_event_queue();
        let qh = queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let (tx, rx) = mpsc::channel();
        let state = State { conn: Some(conn.clone()), tx: Some(tx), ..Default::default() };
        let _ = conn.flush();
        trace("dnd: wayland data device listener started");
        Some(Self { queue, state, rx })
    }

    /// Dispatch what arrived; returns paths dropped since the last call.
    pub fn poll(&mut self) -> Vec<PathBuf> {
        if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
            trace(&format!("dnd: dispatch error {e}"));
        }
        let mut out = Vec::new();
        while let Ok((id, paths)) = self.rx.try_recv() {
            if let Some(i) = self.state.reading.iter().position(|o| o.id() == id) {
                let offer = self.state.reading.remove(i);
                if offer.version() >= 3 {
                    offer.finish();
                }
                offer.destroy();
            }
            trace(&format!("dnd: dropped {} path(s)", paths.len()));
            out.extend(paths);
        }
        if let Some(c) = self.state.conn.as_ref() {
            let _ = c.flush();
        }
        out
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(state: &mut Self, reg: &WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(reg.bind::<WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "wl_data_device_manager" if state.manager.is_none() => {
                    state.manager = Some(reg.bind::<WlDataDeviceManager, _, _>(name, version.min(3), qh, ()));
                }
                _ => {}
            }
            if let (Some(seat), Some(mgr), None) = (state.seat.as_ref(), state.manager.as_ref(), state.device.as_ref()) {
                state.device = Some(mgr.get_data_device(seat, qh, ()));
                trace(&format!("dnd: data device bound (manager v{})", mgr.version()));
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(_: &mut Self, _: &WlSeat, _: wayland_client::protocol::wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: wayland_client::protocol::wl_data_device_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(state: &mut Self, offer: &WlDataOffer, ev: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = ev {
            state.mimes.entry(offer.id()).or_default().push(mime_type);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(state: &mut Self, _: &WlDataDevice, ev: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            wl_data_device::Event::DataOffer { id } => {
                state.mimes.insert(id.id(), Vec::new());
            }
            wl_data_device::Event::Enter { serial, id, .. } => {
                let Some(offer) = id else { return };
                let mimes = state.mimes.get(&offer.id()).cloned().unwrap_or_default();
                let ok = mimes.iter().any(|m| m == URI_LIST);
                trace(&format!("dnd: enter, offers {mimes:?}, accept={ok}"));
                if ok {
                    offer.accept(serial, Some(URI_LIST.into()));
                    if offer.version() >= 3 {
                        offer.set_actions(DndAction::Copy, DndAction::Copy);
                    }
                } else {
                    offer.accept(serial, None);
                }
                state.hovering = Some(offer);
            }
            wl_data_device::Event::Leave => {
                if let Some(o) = state.hovering.take() {
                    state.mimes.remove(&o.id());
                    o.destroy();
                }
            }
            wl_data_device::Event::Motion { .. } => {}
            wl_data_device::Event::Drop => {
                let Some(offer) = state.hovering.take() else { return };
                let ok = state.mimes.remove(&offer.id()).unwrap_or_default().iter().any(|m| m == URI_LIST);
                if !ok {
                    offer.destroy();
                    return;
                }
                let mut fds = [0i32; 2];
                // Safety: plain pipe2(2); both ends are owned below.
                if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
                    offer.destroy();
                    return;
                }
                let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
                offer.receive(URI_LIST.into(), write.as_fd());
                if let Some(c) = state.conn.as_ref() {
                    let _ = c.flush();
                }
                drop(write); // the source holds its own copy now
                let id = offer.id();
                state.reading.push(offer);
                if let Some(tx) = state.tx.clone() {
                    std::thread::spawn(move || {
                        use std::io::Read;
                        let mut f = std::fs::File::from(read);
                        let mut buf = Vec::new();
                        let _ = f.read_to_end(&mut buf);
                        let text = String::from_utf8_lossy(&buf);
                        let paths: Vec<PathBuf> =
                            text.lines().filter_map(crate::portal::uri_to_path).filter(|p| p.exists()).collect();
                        let _ = tx.send((id, paths));
                    });
                }
                trace("dnd: drop, reading uri list");
            }
            wl_data_device::Event::Selection { id } => {
                // clipboard offers: not ours to keep alive
                if let Some(old) = state.selection.take() {
                    state.mimes.remove(&old.id());
                    old.destroy();
                }
                state.selection = id;
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}
