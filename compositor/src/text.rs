//! Deliver a single UTF-8 commit to the focused client's enabled text input.
//! No shared keymap, clipboard, host IME or storage of surrounding text.
use crate::state::NirmState;
use smithay::reexports::wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{Request as ManagerRequest, ZwpTextInputManagerV3 as Manager},
    zwp_text_input_v3::{Request, ZwpTextInputV3 as Input},
};
use smithay::reexports::wayland_server::{
    protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch,
    New, Resource,
};

#[derive(Default)]
pub struct TextInputs {
    instances: Vec<Instance>,
    focus: Option<WlSurface>,
}
struct Instance {
    input: Input,
    serial: u32,
    enabled: bool,
    pending: Option<bool>,
}
impl TextInputs {
    pub fn init(dh: &DisplayHandle) -> Self {
        dh.create_global::<NirmState, Manager, _>(1, ());
        Self::default()
    }
    pub fn focus(&mut self, surface: Option<&WlSurface>) {
        if self.focus.as_ref() == surface {
            return;
        }
        for item in &mut self.instances {
            item.enabled = false;
            item.pending = None;
            if let Some(old) = &self.focus {
                if old.is_alive() && item.input.id().same_client_as(&old.id()) {
                    item.input.leave(old);
                }
            }
            if let Some(new) = surface {
                if item.input.id().same_client_as(&new.id()) {
                    item.input.enter(new);
                }
            }
        }
        self.focus = surface.cloned();
    }
    pub fn send(&self, surface: &WlSurface, text: &str) -> bool {
        if self.focus.as_ref() != Some(surface) {
            return false;
        }
        let Some(i) = self
            .instances
            .iter()
            .find(|i| i.enabled && i.input.id().same_client_as(&surface.id()))
        else {
            return false;
        };
        i.input.commit_string(Some(text.into()));
        i.input.done(i.serial);
        true
    }
}
impl GlobalDispatch<Manager, ()> for NirmState {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<Manager>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}
impl Dispatch<Manager, ()> for NirmState {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &Manager,
        req: ManagerRequest,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let ManagerRequest::GetTextInput { id, .. } = req {
            let input = init.init(id, ());
            if let Some(focus) = &state.text.focus {
                if input.id().same_client_as(&focus.id()) {
                    input.enter(focus);
                }
            }
            state.text.instances.push(Instance {
                input,
                serial: 0,
                enabled: false,
                pending: None,
            });
        }
    }
}
impl Dispatch<Input, ()> for NirmState {
    fn request(
        state: &mut Self,
        _: &Client,
        input: &Input,
        req: Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let active = state
            .text
            .focus
            .as_ref()
            .is_some_and(|s| s.id().same_client_as(&input.id()));
        let Some(i) = state.text.instances.iter_mut().find(|i| i.input == *input) else {
            return;
        };
        match req {
            Request::Enable if active => i.pending = Some(true),
            Request::Disable => i.pending = Some(false),
            Request::Commit => {
                i.serial = i.serial.wrapping_add(1);
                if let Some(enable) = i.pending.take() {
                    i.enabled = enable && active;
                }
            }
            _ => {}
        }
    }
    fn destroyed(
        state: &mut Self,
        _: smithay::reexports::wayland_server::backend::ClientId,
        input: &Input,
        _: &(),
    ) {
        state.text.instances.retain(|i| i.input != *input);
    }
}
