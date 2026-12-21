//! The mouse, or the one KLIKCORE_LAUNCHER_STEPS moves (testing). The launcher's files use
//! these in place of macroquad's functions of the same names, so scripted clicks take the
//! same way as real ones.

use macroquad::prelude::{MouseButton, Vec2};
use std::cell::RefCell;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Still,
    Pressed,
    Down,
    Released,
}

type State = (Vec2, MouseButton, Phase);

thread_local! {
    static NOW: RefCell<Option<State>> = const { RefCell::new(None) };
    static NEXT: RefCell<VecDeque<State>> = const { RefCell::new(VecDeque::new()) };
}

/// Queue a scripted step: `hover 10:20`, `click 10:20`, `right 10:20` or `double 10:20`
/// (interface units, from the window's corner). False if it isn't one.
pub(super) fn script(step: &str, scale: f32) -> bool {
    let Some((what, at)) = step.trim().split_once(' ') else { return false };
    let Some((x, y)) = at.split_once(':').and_then(|(x, y)| Some((x.parse::<f32>().ok()?, y.parse::<f32>().ok()?))) else { return false };
    let p = Vec2::new(x, y) * scale;
    let (button, clicks) = match what {
        "hover" => (MouseButton::Left, 0),
        "click" => (MouseButton::Left, 1),
        "double" => (MouseButton::Left, 2),
        "right" => (MouseButton::Right, 1),
        _ => return false,
    };
    NEXT.with_borrow_mut(|q| {
        q.push_back((p, button, Phase::Still));
        for _ in 0..clicks {
            q.extend([Phase::Pressed, Phase::Down, Phase::Released, Phase::Still].map(|s| (p, button, s)));
        }
    });
    true
}

/// Once per frame.
pub(super) fn step() {
    if let Some(s) = NEXT.with_borrow_mut(|q| q.pop_front()) {
        NOW.set(Some(s));
    }
}

fn is(b: MouseButton, phases: &[Phase]) -> Option<bool> {
    NOW.with_borrow(|s| s.map(|(_, button, p)| button == b && phases.contains(&p)))
}

pub(super) fn mouse_position() -> (f32, f32) {
    NOW.with_borrow(|s| s.map(|s| s.0.into())).unwrap_or_else(macroquad::prelude::mouse_position)
}

pub(super) fn is_mouse_button_pressed(b: MouseButton) -> bool {
    is(b, &[Phase::Pressed]).unwrap_or_else(|| macroquad::prelude::is_mouse_button_pressed(b))
}

pub(super) fn is_mouse_button_down(b: MouseButton) -> bool {
    is(b, &[Phase::Pressed, Phase::Down]).unwrap_or_else(|| macroquad::prelude::is_mouse_button_down(b))
}

pub(super) fn is_mouse_button_released(b: MouseButton) -> bool {
    is(b, &[Phase::Released]).unwrap_or_else(|| macroquad::prelude::is_mouse_button_released(b))
}
