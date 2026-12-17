use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{find_popup_root_surface, get_popup_toplevel_coords, PopupKind, Window};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::Serial;
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    get_parent, is_sync_subsurface, CompositorClientState, CompositorHandler, CompositorState,
};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
};
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::{
    delegate_compositor, delegate_data_device, delegate_output, delegate_seat, delegate_shm,
    delegate_xdg_shell,
};

use crate::state::{ClientState, NirmState};

impl CompositorHandler for NirmState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().unwrap().compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(window) = self
                .space
                .elements()
                .find(|w| w.toplevel().unwrap().wl_surface() == &root)
            {
                window.on_commit();
            }
        }

        self.popups.commit(surface);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
            if !popup.is_initial_configure_sent() {
                let _ = popup.send_configure();
            }
        }

        // Send initial configure if needed
        if let Some(window) = self
            .space
            .elements()
            .find(|w| w.toplevel().unwrap().wl_surface() == surface)
            .cloned()
        {
            let top = window.toplevel().unwrap();
            if !top.is_initial_configure_sent() {
                top.send_configure();
            }
        }
    }
}

impl BufferHandler for NirmState {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for NirmState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl SeatHandler for NirmState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<NirmState> {
        &mut self.seat_state
    }

    fn cursor_image(
        &mut self,
        _seat: &Seat<Self>,
        _image: smithay::input::pointer::CursorImageStatus,
    ) {
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        self.text.focus(focused);
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        smithay::wayland::selection::data_device::set_data_device_focus(dh, seat, client);
    }
}

impl SelectionHandler for NirmState {
    type SelectionUserData = ();
}

impl DataDeviceHandler for NirmState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for NirmState {}
impl ServerDndGrabHandler for NirmState {}

impl OutputHandler for NirmState {}

impl XdgShellHandler for NirmState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // A launch can still be in flight when the host requests shutdown.
        if self.lifecycle.closing() && self.space.elements().len() == 0 {
            surface.send_close();
        }
        let window = Window::new_wayland_window(surface);
        self.last_window_id += 1;
        window
            .user_data()
            .insert_if_missing(|| crate::layout::WindowId(self.last_window_id));
        self.arrangement.insert(self.last_window_id);
        self.space.map_element(window.clone(), (0, 0), true);
        self.relayout();
        self.focus_window(Some(&window), smithay::utils::SERIAL_COUNTER.next_serial());
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let removed = self
            .space
            .elements()
            .find(|w| w.toplevel() == Some(&surface))
            .cloned();
        if let Some(window) = removed {
            self.arrangement.remove(crate::layout::window_id(&window).0);
            self.space.unmap_elem(&window);
            let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
            let next = self
                .space
                .elements()
                .find(|w| w.toplevel().map(|t| t.wl_surface()) == focus.as_ref())
                .or_else(|| self.space.elements().next_back())
                .cloned();
            self.relayout();
            self.focus_window(next.as_ref(), smithay::utils::SERIAL_COUNTER.next_serial());
        }
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        self.client_layout(surface, crate::arrangement::Change::Fullscreen);
    }
    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.client_layout(surface, crate::arrangement::Change::Unfullscreen);
    }
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.client_layout(surface, crate::arrangement::Change::Maximize);
    }
    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.client_layout(surface, crate::arrangement::Change::Unmaximize);
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        surface.send_repositioned(token);
    }

    fn move_request(&mut self, _surface: ToplevelSurface, _seat: WlSeat, _serial: Serial) {}

    fn resize_request(
        &mut self,
        _surface: ToplevelSurface,
        _seat: WlSeat,
        _serial: Serial,
        _edges: smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::ResizeEdge,
    ) {
    }
}

#[allow(dead_code)]
fn _popup_helper(popup: &PopupKind) {
    let _ = find_popup_root_surface(popup);
    let _ = get_popup_toplevel_coords(popup);
}

delegate_compositor!(NirmState);
delegate_shm!(NirmState);
delegate_seat!(NirmState);
delegate_data_device!(NirmState);
delegate_output!(NirmState);
delegate_xdg_shell!(NirmState);
