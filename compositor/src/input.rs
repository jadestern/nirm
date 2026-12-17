use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
};
use smithay::desktop::Window;
use smithay::input::keyboard::{FilterResult, Keysym};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::utils::{Clock, Logical, Monotonic, Point, SERIAL_COUNTER};

use crate::state::NirmState;

impl NirmState {
    // Send a single primary click on our own seat. Restore the logical pointer
    // before dispatching any physical button events from the host.
    pub fn click_center(&mut self, window: &Window) -> Option<Point<f64, Logical>> {
        let pointer = self.seat.get_pointer()?;
        let keyboard = self.seat.get_keyboard()?;
        if pointer.is_grabbed() || keyboard.is_grabbed() || !keyboard.pressed_keys().is_empty() {
            return None;
        }
        let pos = self.space.element_location(window)?;
        let size = window.geometry().size;
        let center = Point::from((pos.x + size.w / 2, pos.y + size.h / 2)).to_f64();
        let (top, _) = self.space.element_under(center)?;
        let under = self.surface_under(center)?;
        if top != window || &under.0 != window.toplevel()?.wl_surface() {
            return None;
        }
        let original = pointer.current_location();
        let time = Clock::<Monotonic>::new().now().as_millis();
        let motion = |location| MotionEvent {
            location,
            time,
            serial: SERIAL_COUNTER.next_serial(),
        };
        pointer.motion(self, Some(under), &motion(center));
        pointer.frame(self);
        const BTN_LEFT: u32 = 0x110;
        for state in [ButtonState::Pressed, ButtonState::Released] {
            let serial = SERIAL_COUNTER.next_serial();
            if state == ButtonState::Pressed {
                self.focus_window(Some(window), serial);
            }
            pointer.button(
                self,
                &ButtonEvent {
                    button: BTN_LEFT,
                    state,
                    serial,
                    time,
                },
            );
            pointer.frame(self);
        }
        let previous = self.surface_under(original);
        pointer.motion(self, previous, &motion(original));
        pointer.frame(self);
        Some(center)
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        match event {
            InputEvent::Keyboard { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                if event.state() == smithay::backend::input::KeyState::Pressed {
                    self.revision += 1;
                }
                let time = Event::time_msec(&event);
                let keyboard = self.seat.get_keyboard().unwrap();

                keyboard.input::<(), _>(
                    self,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |state, modifiers, handle| {
                        // Super+Q or Ctrl+Shift+Escape exits the nested compositor
                        let sym = handle.modified_sym();
                        if event.state() == smithay::backend::input::KeyState::Pressed
                            && ((modifiers.logo && sym == Keysym::q)
                                || (modifiers.ctrl && modifiers.shift && sym == Keysym::Escape))
                        {
                            state.request_shutdown();
                            return FilterResult::Intercept(());
                        }
                        FilterResult::Forward
                    },
                );
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let output = self.space.outputs().next().unwrap();
                let output_geo = self.space.output_geometry(output).unwrap();
                let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();
                let serial = SERIAL_COUNTER.next_serial();

                let pointer = self.seat.get_pointer().unwrap();
                let under = self.surface_under(pos);

                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerButton { event, .. } => {
                let pointer = self.seat.get_pointer().unwrap();
                let serial = SERIAL_COUNTER.next_serial();
                let button = event.button_code();
                let button_state = event.state();

                if ButtonState::Pressed == button_state {
                    let pos = pointer.current_location();
                    if let Some((window, _)) =
                        self.space.element_under(pos).map(|(w, l)| (w.clone(), l))
                    {
                        self.focus_window(Some(&window), serial);
                    }
                }

                pointer.button(
                    self,
                    &ButtonEvent {
                        button,
                        state: button_state,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerAxis { event, .. } => {
                self.revision += 1;
                let source = event.source();
                let horizontal_amount = event.amount(Axis::Horizontal).unwrap_or_else(|| {
                    event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.0
                });
                let vertical_amount = event.amount(Axis::Vertical).unwrap_or_else(|| {
                    event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.0
                });

                let mut frame = AxisFrame::new(event.time_msec()).source(source);
                if horizontal_amount != 0.0 {
                    frame = frame.value(Axis::Horizontal, horizontal_amount);
                }
                if vertical_amount != 0.0 {
                    frame = frame.value(Axis::Vertical, vertical_amount);
                }
                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }

                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            _ => {}
        }
    }
}
