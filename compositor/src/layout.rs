use smithay::desktop::Window;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State;
use smithay::utils::{Logical, Rectangle, Serial};

use crate::state::NirmState;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct WindowId(pub u64);

pub fn window_id(window: &Window) -> WindowId {
    *window
        .user_data()
        .get::<WindowId>()
        .expect("registered window")
}

// Split at integer boundaries so that an odd output width loses no pixels.
fn column(
    area: Rectangle<i32, Logical>,
    (start, end, count): (i32, i32, i32),
) -> Rectangle<i32, Logical> {
    let edge = |i: i32| (area.size.w as i64 * i as i64 / count as i64) as i32;
    let left = edge(start);
    Rectangle::new(
        (area.loc.x + left, area.loc.y).into(),
        ((edge(end) - left).max(1), area.size.h.max(1)).into(),
    )
}

impl NirmState {
    // Space iterates in stacking order, which changes on every click.
    pub fn ordered_windows(&self) -> Vec<Window> {
        let mut windows: Vec<_> = self.space.elements().cloned().collect();
        windows.sort_by_key(|w| self.arrangement.index(window_id(w).0));
        windows
    }

    pub fn client_layout(
        &mut self,
        top: smithay::wayland::shell::xdg::ToplevelSurface,
        change: crate::arrangement::Change,
    ) {
        let window = self
            .ordered_windows()
            .into_iter()
            .find(|w| w.toplevel() == Some(&top));
        if let Some(w) = window {
            if self.arrangement.change(window_id(&w).0, change).is_ok() {
                self.relayout();
                if self.arrangement.expanded() == Some(window_id(&w).0) {
                    self.focus_window(Some(&w), smithay::utils::SERIAL_COUNTER.next_serial());
                }
            }
        }
        top.send_configure();
    }

    pub fn tile(
        &self,
        area: Rectangle<i32, Logical>,
        id: u64,
        index: usize,
    ) -> Rectangle<i32, Logical> {
        let expanded = self.arrangement.expanded();
        let mut tile = column(area, self.arrangement.edges(index));
        if expanded == Some(id) {
            tile = area;
        } else if expanded.is_some() {
            // Keep covered clients mapped, but outside both rendering and hit testing.
            tile.loc.x += area.size.w;
        }
        tile
    }

    pub fn relayout(&mut self) {
        self.revision += 1;
        let Some(area) = self
            .space
            .outputs()
            .next()
            .and_then(|o| self.space.output_geometry(o))
        else {
            return;
        };
        let windows = self.ordered_windows();
        for (index, window) in windows.iter().enumerate() {
            let id = window_id(window).0;
            let expanded = self.arrangement.expanded();
            let tile = self.tile(area, id, index);
            self.space.map_element(window.clone(), tile.loc, false);
            if let Some(top) = window.toplevel() {
                top.with_pending_state(|state| {
                    state.size = Some(tile.size);
                    for (flag, active) in [
                        (State::Fullscreen, self.arrangement.fullscreen == Some(id)),
                        (State::Maximized, self.arrangement.maximized == Some(id)),
                    ] {
                        if active {
                            state.states.set(flag);
                        } else {
                            state.states.unset(flag);
                        }
                    }
                    for edge in [
                        State::TiledLeft,
                        State::TiledRight,
                        State::TiledTop,
                        State::TiledBottom,
                    ] {
                        if expanded == Some(id) {
                            state.states.unset(edge);
                        } else {
                            state.states.set(edge);
                        }
                    }
                });
                // Send the first configure only after the initial surface commit.
                if top.is_initial_configure_sent() {
                    top.send_pending_configure();
                }
            }
        }
    }

    pub fn focus_window(&mut self, window: Option<&Window>, serial: Serial) {
        // A click on the current window also supersedes a pending command.
        self.revision += 1;
        if let Some(window) = window {
            let id = window_id(window).0;
            if self.arrangement.expanded().is_some_and(|other| other != id) {
                let _ = self
                    .arrangement
                    .change(id, crate::arrangement::Change::Restore);
                self.relayout();
            }
            self.space.raise_element(window, true);
        }
        for top in self.space.elements().filter_map(Window::toplevel) {
            if top.is_initial_configure_sent() {
                top.send_pending_configure();
            }
        }
        let focus = window
            .and_then(Window::toplevel)
            .map(|top| top.wl_surface().clone());
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.set_focus(self, focus, serial);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_window_uses_whole_output() {
        let area = Rectangle::new((20, 12).into(), (1253, 768).into());
        assert_eq!(column(area, (0, 1, 1)), area);
    }

    #[test]
    fn tiles_cover_resized_output_without_gaps_or_overlap() {
        for width in [800, 1081, 1920] {
            let area = Rectangle::new((7, 9).into(), (width, 700).into());
            for count in 2..=5 {
                let mut x = area.loc.x;
                for index in 0..count {
                    let tile = column(area, (index, index + 1, count));
                    assert_eq!(tile.loc, (x, area.loc.y).into());
                    assert_eq!(tile.size.h, area.size.h);
                    assert!((tile.size.w - width / count).abs() <= 1);
                    x += tile.size.w;
                }
                assert_eq!(x, area.loc.x + width);
            }
        }
    }
}
