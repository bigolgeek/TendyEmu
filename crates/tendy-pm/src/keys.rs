// Ported from PokeMini (GPL-3.0-or-later), commit ac59d1a627b5d4bebf83126a7141259668e5fb09; upstream path source/.
/*
  PokeMini - Pokémon-Mini Emulator
  Copyright (C) 2009-2012  JustBurn

  This program is free software: you can redistribute it and/or modify
  it under the terms of the GNU General Public License as published by
  the Free Software Foundation, either version 3 of the License, or
  (at your option) any later version.

  This program is distributed in the hope that it will be useful,
  but WITHOUT ANY WARRANTY; without even the implied warranty of
  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
  GNU General Public License for more details.

  You should have received a copy of the GNU General Public License
  along with this program.  If not, see <http://www.gnu.org/licenses/>.
*/

//! The six buttons and the shake sensor, and the interrupt status they latch.
//!
//! The pad is one byte at `$2052`: one bit per button, **active low**, so `$FF` is nothing
//! pressed. Each button has its own interrupt line (`$15`-`$1C`), and the sensor has its own
//! (`$10`). A line goes up when its button goes *down*, once: holding a button raises nothing
//! more, and the game clears the line by writing a one back to the status bit. That is the
//! whole block — the pad never interrupts on release.
//!
//! The status lives in two bytes the interrupt controller reads: [`Keys::key_irq_status`] is
//! `$2029` (power in bit 7 down to A in bit 0, an exact copy of PokeMini's `$2029` numbering)
//! and [`Keys::read_act4`] is this module's contribution to `$202A` (bit 6 only). The rest of
//! `$202A`, the enable bytes and the priority walk belong to the controller; a memory map wires
//! this module in with one OR for the read and one clear for the write (see [`Keys::write_act4`]).
//!
//! The `Buttons` mapping is the contract's (`04-pokemon-mini.md` §6): A to A, B to B, C on `X`,
//! Power on `START`, and the shake sensor on `L`.

use tendy_core::Buttons;

/// `$2052` bit for A.
pub const PAD_A: u8 = 0x01;
/// `$2052` bit for B.
pub const PAD_B: u8 = 0x02;
/// `$2052` bit for C.
pub const PAD_C: u8 = 0x04;
/// `$2052` bit for D-pad up.
pub const PAD_UP: u8 = 0x08;
/// `$2052` bit for D-pad down.
pub const PAD_DOWN: u8 = 0x10;
/// `$2052` bit for D-pad left.
pub const PAD_LEFT: u8 = 0x20;
/// `$2052` bit for D-pad right.
pub const PAD_RIGHT: u8 = 0x40;
/// `$2052` bit for the power key.
pub const PAD_POWER: u8 = 0x80;
/// `$2052` with nothing pressed; the byte is active low, so this is its reset value.
pub const PAD_RELEASED: u8 = 0xFF;

/// The shake sensor's interrupt, `$10`: `$202A` bit 6.
pub const IRQ_SHOCK: u8 = 0x10;
/// The power key's interrupt, `$15`: `$2029` bit 7.
pub const IRQ_POWER: u8 = 0x15;
/// The right key's interrupt, `$16`.
pub const IRQ_RIGHT: u8 = 0x16;
/// The left key's interrupt, `$17`.
pub const IRQ_LEFT: u8 = 0x17;
/// The down key's interrupt, `$18`.
pub const IRQ_DOWN: u8 = 0x18;
/// The up key's interrupt, `$19`.
pub const IRQ_UP: u8 = 0x19;
/// The C key's interrupt, `$1A`.
pub const IRQ_C: u8 = 0x1A;
/// The B key's interrupt, `$1B`.
pub const IRQ_B: u8 = 0x1B;
/// The A key's interrupt, `$1C`.
pub const IRQ_A: u8 = 0x1C;

/// `$202A` bit 6: the shake sensor's status, the one bit of that byte this module owns.
pub const ACT4_SHOCK: u8 = 0x40;

/// What the save state carries of the keys (`04-pokemon-mini.md` §7 allots them eight bytes).
pub const STATE_LEN: usize = 4;

/// Pad bit to interrupt number, in the order PokeMini lays the status byte out.
const KEY_IRQS: [(u8, u8); 8] = [
    (PAD_A, IRQ_A),
    (PAD_B, IRQ_B),
    (PAD_C, IRQ_C),
    (PAD_UP, IRQ_UP),
    (PAD_DOWN, IRQ_DOWN),
    (PAD_LEFT, IRQ_LEFT),
    (PAD_RIGHT, IRQ_RIGHT),
    (PAD_POWER, IRQ_POWER),
];

/// The pressed mask for a set of buttons: one bit per [`PAD_*`](PAD_A) bit, plus `L` for the
/// sensor. [`Keys`] stores the complement, because `$2052` is active low.
pub fn pad_of(buttons: Buttons) -> u8 {
    let mut pressed = 0;
    for (button, bit) in [
        (Buttons::A, PAD_A),
        (Buttons::B, PAD_B),
        (Buttons::X, PAD_C),
        (Buttons::UP, PAD_UP),
        (Buttons::DOWN, PAD_DOWN),
        (Buttons::LEFT, PAD_LEFT),
        (Buttons::RIGHT, PAD_RIGHT),
        (Buttons::START, PAD_POWER),
    ] {
        if buttons.contains(button) {
            pressed |= bit;
        }
    }
    pressed
}

/// The pad, the shake sensor and the interrupt status they latch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys {
    /// `$2052`: active low, one bit per button.
    pad: u8,
    /// The sensor's state at the last look, so only its rising edge interrupts.
    shaken: bool,
    /// `$2029`: one status bit per key, set on press and cleared by the game.
    act3: u8,
    /// `$202A` bit 6: set when the sensor was shaken, cleared by the game.
    shock: bool,
}

impl Default for Keys {
    fn default() -> Self {
        Self::new()
    }
}

impl Keys {
    /// A pad with nothing pressed and no status latched.
    pub const fn new() -> Self {
        Self {
            pad: PAD_RELEASED,
            shaken: false,
            act3: 0,
            shock: false,
        }
    }

    /// Power-on reset: the latches and the status clear, the sensor released.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// `$2052` as the CPU reads it: active low.
    pub fn pad(&self) -> u8 {
        self.pad
    }

    /// Presses everything in `buttons` and releases the rest; a button that goes down raises
    /// its interrupt, a button that stays down raises nothing, a release raises nothing.
    pub fn set_buttons(&mut self, buttons: Buttons) {
        self.apply(pad_of(buttons));
        self.shake(buttons.contains(Buttons::L));
    }

    /// Presses the buttons whose [`PAD_*`](PAD_A) bits are set, leaving the others alone.
    pub fn press(&mut self, pad: u8) {
        self.apply(!self.pad | pad);
    }

    /// Releases the buttons whose [`PAD_*`](PAD_A) bits are set.
    pub fn release(&mut self, pad: u8) {
        self.apply(!self.pad & !pad);
    }

    /// The sensor: a shake raises the interrupt on the rising edge only, so a host that reports
    /// it held down for a while interrupts once.
    pub fn shake(&mut self, on: bool) {
        if on && !self.shaken {
            self.shock = true;
        }
        self.shaken = on;
    }

    /// `$2029`: one bit per key, set on press and cleared by a write of ones.
    pub fn key_irq_status(&self) -> u8 {
        self.act3
    }

    /// A CPU write to `$2029`: a one in a bit acknowledges that key.
    pub fn ack_key_irq(&mut self, value: u8) {
        self.act3 &= !value;
    }

    /// This module's contribution to a read of `$202A`: [`ACT4_SHOCK`] or zero.
    pub fn read_act4(&self) -> u8 {
        if self.shock { ACT4_SHOCK } else { 0 }
    }

    /// Writes `$202A`: only the shock bit is this module's; the controller keeps the rest of the
    /// byte.
    pub fn write_act4(&mut self, value: u8) {
        if value & ACT4_SHOCK != 0 {
            self.shock = false;
        }
    }

    /// The pad and its latches as four bytes, for a save state (`04-pokemon-mini.md` §7): `$2052`,
    /// the sensor's last look, `$2029`, and `$202A`'s shock bit.
    pub fn state(&self) -> [u8; STATE_LEN] {
        [
            self.pad,
            u8::from(self.shaken),
            self.act3,
            u8::from(self.shock),
        ]
    }

    /// Restores what [`Keys::state`] wrote, or `false` when a flag byte is not a flag.
    pub fn load_state(&mut self, state: &[u8]) -> bool {
        let Some(state) = state.get(..STATE_LEN) else {
            return false;
        };
        let (shaken, shock) = match (state[1], state[3]) {
            (0, 0) => (false, false),
            (1, 0) => (true, false),
            (0, 1) => (false, true),
            (1, 1) => (true, true),
            _ => return false,
        };
        self.pad = state[0];
        self.shaken = shaken;
        self.act3 = state[2];
        self.shock = shock;
        true
    }

    /// Reads a register this module owns (`$2052`, `$2029`), or returns `None` when the address
    /// belongs to another block. `$202A` is not here on purpose: only bit 6 is this module's, so
    /// a map merges [`Keys::read_act4`] into the controller's byte instead of replacing it.
    pub fn read(&self, reg: u8) -> Option<u8> {
        match reg {
            0x52 => Some(self.pad),
            0x29 => Some(self.act3),
            _ => None,
        }
    }

    /// Writes a register this module owns and returns whether the address was one of them. The
    /// pad is read-only (a write is ignored) and `$2029` clears the keys it names; `$202A` goes
    /// through [`Keys::write_act4`] because the map has to pass the byte on to the controller.
    pub fn write(&mut self, reg: u8, value: u8) -> bool {
        match reg {
            0x52 => true,
            0x29 => {
                self.ack_key_irq(value);
                true
            }
            _ => false,
        }
    }

    /// Applies a pressed mask (active high): a bit that goes from zero to one is a key that went
    /// down, and `$2052` gets the complement.
    fn apply(&mut self, pressed: u8) {
        let pad = !pressed;
        let down = self.pad & !pad;
        self.pad = pad;
        for (bit, irq) in KEY_IRQS {
            if down & bit != 0 {
                // Power is bit 7 of `$2029`, A is bit 0: the numbering runs backwards.
                debug_assert!((IRQ_POWER..=IRQ_A).contains(&irq));
                self.act3 |= 1 << (IRQ_A - irq);
            }
        }
    }
}
