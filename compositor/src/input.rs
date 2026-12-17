use smithay::backend::input::{Event, InputBackend, InputEvent, KeyboardKeyEvent};
use smithay::input::keyboard::{FilterResult, Keysym};
use smithay::reexports::calloop::LoopSignal;
use smithay::utils::SERIAL_COUNTER;
use tracing::info;

use crate::state::NirmState;

impl NirmState {
    pub fn process_input_event<I: InputBackend>(
        &mut self,
        event: InputEvent<I>,
        loop_signal: &LoopSignal,
    ) {
        match event {
            InputEvent::Keyboard { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time_msec(&event);
                let keyboard = self.seat.get_keyboard().unwrap();

                keyboard.input::<(), _>(
                    self,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |_, modifiers, handle| {
                        // Super+Q or Ctrl+Shift+Escape exits the nested compositor
                        let sym = handle.modified_sym();
                        if event.state() == smithay::backend::input::KeyState::Pressed
                            && ((modifiers.logo && sym == Keysym::q)
                                || (modifiers.ctrl && modifiers.shift && sym == Keysym::Escape))
                        {
                            info!("Exit shortcut pressed, stopping NIRM");
                            loop_signal.stop();
                            return FilterResult::Intercept(());
                        }
                        FilterResult::Forward
                    },
                );
            }
            _ => {}
        }
    }
}
