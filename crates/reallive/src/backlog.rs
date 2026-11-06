//! The message backlog: earlier pages of text, browsed with the wheel or
//! the window's up/down arrows.

use crate::input::{Button, InputEvent, Key};
use crate::system::System;

/// Opens the backlog on the most recent committed page. (Whether the window
/// also shows a dedicated backlog button is a separate setting; the wheel
/// and the arrows work even when it does not.)
pub fn open(sys: &mut System) {
    if sys.text.backlog.is_empty() {
        return;
    }
    sys.text.backlog_view = Some(sys.text.backlog.len() - 1);
}

pub fn close(sys: &mut System) {
    sys.text.backlog_view = None;
}

/// Steps to the previous page, opening the backlog if it is closed.
pub fn previous(sys: &mut System) {
    match sys.text.backlog_view {
        Some(page) => sys.text.backlog_view = Some(page.saturating_sub(1)),
        None => open(sys),
    }
}

/// Steps to the newest page; going past it closes the backlog.
pub fn next(sys: &mut System) {
    let Some(page) = sys.text.backlog_view else {
        return;
    };
    let last = sys.text.backlog.len().saturating_sub(1);
    if page >= last {
        close(sys);
    } else {
        sys.text.backlog_view = Some(page + 1);
    }
}

/// Handles the input while the backlog is open.
pub fn handle_input(sys: &mut System) {
    let Some(mut page) = sys.text.backlog_view else {
        return;
    };
    let last = sys.text.backlog.len().saturating_sub(1);
    let events = std::mem::take(&mut sys.input.events);
    for event in events {
        match event {
            InputEvent::Press(Button::WheelUp) | InputEvent::KeyDown(Key::Up | Key::PageUp) => {
                page = page.saturating_sub(1);
            }
            InputEvent::Press(Button::WheelDown)
            | InputEvent::KeyDown(Key::Down | Key::PageDown) => {
                if page >= last {
                    sys.text.backlog_view = None;
                    return;
                }
                page += 1;
            }
            InputEvent::KeyDown(Key::Home) => page = 0,
            InputEvent::KeyDown(Key::End) => page = last,
            InputEvent::Press(Button::Left) => {
                match crate::window_buttons::hit(sys) {
                    // The arrows beside the window keep paging the backlog.
                    Some(crate::window_buttons::Kind::MsgBkLeft) => {
                        page = page.saturating_sub(1);
                    }
                    Some(crate::window_buttons::Kind::MsgBkRight) => {
                        if page >= last {
                            sys.text.backlog_view = None;
                            return;
                        }
                        page += 1;
                    }
                    // Any other click closes the backlog.
                    _ => {
                        sys.text.backlog_view = None;
                        return;
                    }
                }
            }
            InputEvent::Press(Button::Right) | InputEvent::KeyDown(Key::Escape | Key::Enter) => {
                sys.text.backlog_view = None;
                return;
            }
            _ => {}
        }
    }
    sys.text.backlog_view = Some(page.min(last));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::BacklogPage;

    fn system_with_pages(count: usize) -> System {
        let mut sys = System::default();
        for n in 0..count {
            sys.text.backlog.push(BacklogPage {
                name: String::new(),
                lines: vec![format!("line {n}")],
                voices: Vec::new(),
            });
        }
        sys
    }

    #[test]
    fn previous_opens_the_newest_page() {
        let mut sys = system_with_pages(3);
        previous(&mut sys);
        assert_eq!(sys.text.backlog_view, Some(2));
    }

    #[test]
    fn arrows_step_through_pages_and_close_at_the_end() {
        let mut sys = system_with_pages(3);
        previous(&mut sys);
        previous(&mut sys);
        assert_eq!(sys.text.backlog_view, Some(1));
        next(&mut sys);
        assert_eq!(sys.text.backlog_view, Some(2));
        next(&mut sys);
        assert_eq!(sys.text.backlog_view, None);
    }

    #[test]
    fn previous_stops_at_the_oldest_page() {
        let mut sys = system_with_pages(2);
        previous(&mut sys);
        previous(&mut sys);
        previous(&mut sys);
        assert_eq!(sys.text.backlog_view, Some(0));
    }

    #[test]
    fn next_without_an_open_backlog_does_nothing() {
        let mut sys = system_with_pages(2);
        next(&mut sys);
        assert_eq!(sys.text.backlog_view, None);
    }

    #[test]
    fn the_backlog_opens_without_the_dedicated_button() {
        let mut sys = system_with_pages(2);
        sys.text.windows[sys.text.active].msgbk_use = false;
        previous(&mut sys);
        assert_eq!(sys.text.backlog_view, Some(1));
    }
}
