use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
    KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
};
use smithay::desktop::Window;
use smithay::input::keyboard::{FilterResult, Keysym};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::utils::{Clock, Logical, Monotonic, Point, SERIAL_COUNTER};

use crate::state::NirmState;

#[derive(serde::Serialize, serde::Deserialize, Debug)]
#[serde(rename_all = "lowercase", tag = "gesture", deny_unknown_fields)]
pub enum Gesture {
    Move,
    Click,
    Double,
    Secondary,
    Middle,
    Drag { to: [i32; 2] },
    Scroll { dx: i32, dy: i32 },
}

impl NirmState {
    pub fn seat_idle(&self) -> bool {
        self.seat
            .get_keyboard()
            .is_some_and(|k| !k.is_grabbed() && k.pressed_keys().is_empty())
            && self.seat.get_pointer().is_some_and(|p| !p.is_grabbed())
    }

    pub fn gesture(
        &mut self,
        window: &Window,
        at: Option<[i32; 2]>,
        gesture: Gesture,
    ) -> Option<Point<f64, Logical>> {
        if !self.seat_idle() {
            return None;
        }
        let pointer = self.seat.get_pointer()?;
        let origin = self.space.element_location(window)?;
        let size = window.geometry().size;
        let point = |[x, y]: [i32; 2]| {
            if x < 0 || x >= size.w || y < 0 || y >= size.h {
                return None;
            }
            let pos = Point::from((origin.x + x, origin.y + y)).to_f64();
            if self.space.element_under(pos)?.0 != window {
                return None;
            }
            Some(pos)
        };
        let start = point(at.unwrap_or([size.w / 2, size.h / 2]))?;
        let endpoint = if let Gesture::Drag { to } = gesture {
            Some(point(to)?)
        } else {
            None
        };
        if let Gesture::Scroll { dx, dy } = gesture {
            if (dx == 0 && dy == 0) || dx.unsigned_abs() > 50 || dy.unsigned_abs() > 50 {
                return None;
            }
        }
        let under = self.surface_under(start)?;
        if at.is_none() && &under.0 != window.toplevel()?.wl_surface() {
            return None;
        }
        let original = pointer.current_location();
        let clock = Clock::<Monotonic>::new();
        let motion = |location| MotionEvent {
            location,
            time: clock.now().as_millis(),
            serial: SERIAL_COUNTER.next_serial(),
        };
        pointer.motion(self, Some(under), &motion(start));
        pointer.frame(self);
        match gesture {
            Gesture::Move => {
                self.revision += 1;
                return Some(start);
            }
            Gesture::Scroll { dx, dy } => {
                let mut axis = AxisFrame::new(clock.now().as_millis()).source(AxisSource::Wheel);
                for (direction, amount) in [(Axis::Horizontal, dx), (Axis::Vertical, dy)] {
                    if amount != 0 {
                        axis = axis
                            .value(direction, amount as f64 * 15.)
                            .v120(direction, amount * 120);
                    }
                }
                pointer.axis(self, axis);
                pointer.frame(self);
                self.revision += 1;
            }
            _ => {
                let button = match gesture {
                    Gesture::Secondary => 0x111,
                    Gesture::Middle => 0x112,
                    _ => 0x110,
                };
                let count = if matches!(gesture, Gesture::Double) {
                    2
                } else {
                    1
                };
                self.focus_window(Some(window), SERIAL_COUNTER.next_serial());
                for _ in 0..count {
                    for state in [ButtonState::Pressed, ButtonState::Released] {
                        if state == ButtonState::Released {
                            if let Some(end) = endpoint {
                                for step in 1..=12 {
                                    let pos = start + (end - start).upscale(step as f64 / 12.);
                                    let target = self.surface_under(pos);
                                    pointer.motion(self, target, &motion(pos));
                                    pointer.frame(self);
                                }
                            }
                        }
                        pointer.button(
                            self,
                            &ButtonEvent {
                                button,
                                state,
                                serial: SERIAL_COUNTER.next_serial(),
                                time: clock.now().as_millis(),
                            },
                        );
                        pointer.frame(self);
                    }
                }
            }
        }
        let previous = self.surface_under(original);
        pointer.motion(self, previous, &motion(original));
        pointer.frame(self);
        Some(start)
    }

    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        match event {
            InputEvent::Keyboard { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                if event.state() == smithay::backend::input::KeyState::Pressed {
                    self.human_input += 1;
                    self.revision += 1;
                }
                let time = Event::time_msec(&event);
                let keyboard = self.seat.get_keyboard().unwrap();

                let mut history = false;
                keyboard.input::<(), _>(
                    self,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |state, modifiers, handle| {
                        // Super+Q or Ctrl+Shift+Escape exits the nested compositor
                        let sym = handle.modified_sym();
                        if modifiers.ctrl && modifiers.shift && matches!(sym, Keysym::h | Keysym::H)
                        {
                            history = event.state() == smithay::backend::input::KeyState::Pressed;
                            return FilterResult::Intercept(());
                        }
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
                if history {
                    self.open_history();
                }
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

                if button == 0x110 && button_state == ButtonState::Released && self.hud_button {
                    self.hud_button = false;
                    return;
                }
                if ButtonState::Pressed == button_state {
                    self.human_input += 1;
                    self.revision += 1;
                    let pos = pointer.current_location();
                    if button == 0x110 && !pointer.is_grabbed() {
                        let screen = self
                            .space
                            .outputs()
                            .next()
                            .and_then(|o| self.space.output_geometry(o));
                        let hit = screen.and_then(|area| self.hud.as_ref()?.hit(area.size, pos));
                        if let Some(hit) = hit {
                            self.hud_button = true;
                            self.hud = None;
                            if matches!(hit, crate::hud::Hit::History) {
                                self.open_history();
                            }
                            return;
                        }
                    }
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
                self.human_input += 1;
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
