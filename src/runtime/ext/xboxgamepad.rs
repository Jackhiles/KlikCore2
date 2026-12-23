//! Native "XBOX Gamepad" object (`XBOXGamepad.mfx`), fed directly from the controller reader.
//!
//! Indices follow Fusion's XBOXGamepad.mfx ACE menu order:
//! - Conditions (idx = -num - 81):
//!   0 connected, 1 A, 2 B, 3 X, 4 Y, 5 LB, 6 RB, 7 LStick, 8 RStick,
//!   9 LT, 10 RT, 11 Start, 12 DPadUp, 13 DPadDown, 14 DPadLeft, 15 DPadRight,
//!   16 Back, 17 AnyButton.
//!   All take a player bitmask (1..=15; bit 0 = player 1).
//! - Actions: 0 vibrate (accepted as no-op).
//! - Expressions (idx = num - 80):
//!   0 LeftStickX (-100..=100), 1 LeftStickY (-100..=100, negative = up, positive = down),
//!   2 RightStickX (-100..=100), 3 RightStickY (-100..=100),
//!   4 LeftTrigger (0..=100), 5 RightTrigger (0..=100).

use super::{arg_i, Extension};
use crate::ctf_loader::events::Comparison;
use crate::runtime::files::SaveFs;
use crate::runtime::value::Value;
use std::cell::RefCell;
use std::rc::Rc;

/// Snapshot of player-1 controller state shared between the renderer (gilrs) and runtime.
#[derive(Debug, Default, Clone, Copy)]
pub struct XboxPadState {
    pub connected: bool,
    pub a: bool,
    pub b: bool,
    pub x: bool,
    pub y: bool,
    pub lb: bool,
    pub rb: bool,
    pub lstick: bool,
    pub rstick: bool,
    pub start: bool,
    pub back: bool,
    pub dpad_up: bool,
    pub dpad_down: bool,
    pub dpad_left: bool,
    pub dpad_right: bool,
    /// Sticks in -100..=100 (Y negative = up, positive = down, matching XBOXGamepad.mfx).
    pub lx: i32,
    pub ly: i32,
    pub rx: i32,
    pub ry: i32,
    /// Triggers in 0..=100.
    pub lt: i32,
    pub rt: i32,
}

impl XboxPadState {
    pub fn any_button(&self) -> bool {
        self.a
            || self.b
            || self.x
            || self.y
            || self.lb
            || self.rb
            || self.lstick
            || self.rstick
            || self.start
            || self.back
            || self.dpad_up
            || self.dpad_down
            || self.dpad_left
            || self.dpad_right
            || self.lt > 20
            || self.rt > 20
    }
}

pub type SharedXboxPad = Rc<RefCell<XboxPadState>>;

pub struct XboxGamepad {
    pub state: SharedXboxPad,
}

fn player_one_selected(args: &[Value]) -> bool {
    let mask = arg_i(args, 0);
    // Mask 0 or odd mask (bit 0 = player 1, e.g. 1 or 15) includes player 1.
    mask == 0 || (mask & 1) != 0
}

impl Extension for XboxGamepad {
    fn condition(&self, idx: usize, args: &[Value], _cmp: Comparison, _fs: &SaveFs) -> Option<bool> {
        let s = *self.state.borrow();
        if !s.connected || !player_one_selected(args) {
            return Some(false);
        }
        let r = match idx {
            0 => s.connected,
            1 => s.a,
            2 => s.b,
            3 => s.x,
            4 => s.y,
            5 => s.lb,
            6 => s.rb,
            7 => s.lstick,
            8 => s.rstick,
            9 => s.lt > 20,
            10 => s.rt > 20,
            11 => s.start,
            12 => s.dpad_up,
            13 => s.dpad_down,
            14 => s.dpad_left,
            15 => s.dpad_right,
            16 => s.back,
            17 => s.any_button(),
            _ => false,
        };
        Some(r)
    }

    fn action(&mut self, _idx: usize, _args: &[Value], _fs: &SaveFs) -> bool {
        true
    }

    fn expression(&self, idx: usize, args: &[Value], _fs: &SaveFs) -> Option<Value> {
        let s = *self.state.borrow();
        if !s.connected || !player_one_selected(args) {
            return Some(Value::Int(0));
        }
        let v = match idx {
            0 => s.lx,
            1 => s.ly,
            2 => s.rx,
            3 => s.ry,
            4 => s.lt,
            5 => s.rt,
            _ => 0,
        };
        Some(Value::Int(v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn xbox_gamepad_buttons_axes_and_player_mask() {
        let fs = SaveFs::new(Path::new("/g/a.exe"), PathBuf::from("S"));
        let state = Rc::new(RefCell::new(XboxPadState {
            connected: true,
            a: true,
            lx: -75,
            ly: 40,
            lt: 15,
            rt: 80,
            ..Default::default()
        }));
        let pad = XboxGamepad { state };
        let eq = Comparison::Equal;
        // Player 1 mask (1 and 15 include bit 0; mask 2 is player 2 only).
        assert_eq!(pad.condition(0, &[Value::Int(1)], eq, &fs), Some(true));
        assert_eq!(pad.condition(1, &[Value::Int(15)], eq, &fs), Some(true));
        assert_eq!(pad.condition(1, &[Value::Int(2)], eq, &fs), Some(false));
        assert_eq!(pad.condition(9, &[Value::Int(1)], eq, &fs), Some(false)); // LT <= 20
        assert_eq!(pad.condition(10, &[Value::Int(1)], eq, &fs), Some(true)); // RT > 20
        assert_eq!(pad.condition(17, &[Value::Int(1)], eq, &fs), Some(true)); // AnyButton
        assert_eq!(pad.expression(0, &[Value::Int(1)], &fs), Some(Value::Int(-75)));
        assert_eq!(pad.expression(1, &[Value::Int(1)], &fs), Some(Value::Int(40)));
        assert_eq!(pad.expression(4, &[Value::Int(1)], &fs), Some(Value::Int(15)));
        assert_eq!(pad.expression(5, &[Value::Int(1)], &fs), Some(Value::Int(80)));
        assert_eq!(pad.expression(0, &[Value::Int(2)], &fs), Some(Value::Int(0)));
    }
}
