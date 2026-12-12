// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/.
//! The Double-Grip pad (`02-virtual-boy.md` §2): two D-pads and six buttons, read serially.
//!
//! The pad shifts one button into a 16-bit register every 640 cycles (20 MHz / 31.25 kHz).
//! Fourteen buttons take fourteen shifts; two zero bits pad the register, and its low two bits
//! are the low-battery flag (clear) and the pad's signature (always set). A game starts a read by
//! writing bit 2 of the serial control register (SCR), aborts it with bit 0, and reads the data
//! from the serial data registers (SDLR/SDHR).
//!
//! Ported from upstream `gamepad.rs`: the shift order, the register bits and the control
//! register's read value are VirtualFriend's, re-expressed against the shared `Buttons` type
//! instead of the host's input struct.

use tendy_core::Buttons;

use crate::state::{StateError, StateReader, StateWriter};

/// One button shifted per 640 cycles: the pad's 31.25 kHz read rate at the V810's 20 MHz.
pub const READ_CYCLE_COUNT: usize = 640;

pub struct Pad {
    buttons: Buttons,

    /// The shift register a read fills, before the signature bits are applied.
    button_state: u16,

    /// K-Int-Inh: when clear the key interrupt is enabled. Upstream leaves it unimplemented,
    /// because it does nothing with the normal pad.
    interrupt_enable: bool,

    /// Para/Si: when set, reset the read operation.
    reset: bool,

    /// Soft-Ck: the serial clock the game drives.
    soft_clk: bool,

    /// SI-State: a hardware read is in progress.
    is_hardware_reading: bool,
    hardware_read_counter: usize,
    hardware_read_button_index: usize,
}

impl Pad {
    pub fn new() -> Self {
        Pad {
            buttons: Buttons::NONE,
            button_state: 0,
            interrupt_enable: false,
            reset: false,
            soft_clk: false,
            is_hardware_reading: false,
            hardware_read_counter: 0,
            hardware_read_button_index: 0,
        }
    }

    /// Replaces the state the next shifted button is read from.
    pub fn set_buttons(&mut self, buttons: Buttons) {
        self.buttons = buttons;
    }

    /// Appends the pad (`02-virtual-boy.md` §7's pad-latch row): the buttons held, the shift
    /// register and the three control latches, then a read in progress and how far it has run.
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        w.u32(self.buttons.0);
        w.u16(self.button_state);
        w.bool(self.interrupt_enable);
        w.bool(self.reset);
        w.bool(self.soft_clk);
        w.bool(self.is_hardware_reading);
        w.usize(self.hardware_read_counter);
        w.usize(self.hardware_read_button_index);
    }

    /// Restores what [`Self::save_state`] wrote.
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let buttons = r.u32()?;
        let button_state = r.u16()?;
        let interrupt_enable = r.bool()?;
        let reset = r.bool()?;
        let soft_clk = r.bool()?;
        let is_hardware_reading = r.bool()?;
        let hardware_read_counter = r.usize()?;
        let hardware_read_button_index = r.usize()?;

        self.buttons = Buttons(buttons);
        self.button_state = button_state;
        self.interrupt_enable = interrupt_enable;
        self.reset = reset;
        self.soft_clk = soft_clk;
        self.is_hardware_reading = is_hardware_reading;
        self.hardware_read_counter = hardware_read_counter;
        self.hardware_read_button_index = hardware_read_button_index;
        Ok(())
    }

    /// Advances the read clock by `cycles`; a button is latched every [`READ_CYCLE_COUNT`].
    pub fn step(&mut self, cycles: usize) {
        for _ in 0..cycles {
            if !self.is_hardware_reading {
                break;
            }

            self.hardware_read_counter += 1;

            if self.hardware_read_counter == READ_CYCLE_COUNT {
                self.hardware_read_counter = 0;

                let pressed = self.button_pressed(self.hardware_read_button_index);
                self.button_state = (self.button_state << 1) | u16::from(pressed);

                // Fourteen buttons, then two zero bits: 512 us, sixteen shifts of 640 cycles.
                self.hardware_read_button_index += 1;
                if self.hardware_read_button_index == 16 {
                    self.hardware_read_button_index = 0;
                    self.is_hardware_reading = false;
                }
            }
        }
    }

    /// SDLR/SDHR, the serial data registers (`02-virtual-boy.md` §2): the shift register with the
    /// low-battery bit clear and the signature bit set.
    pub fn serial_data(&self) -> u16 {
        self.button_state | 0x2
    }

    /// SCR, the serial control register, as upstream reports it: abort and start inputs read as
    /// zero, the read state and two fixed one bits follow, then the clock, reset and interrupt.
    pub fn control(&self) -> u16 {
        (u16::from(self.is_hardware_reading) << 1)
            | 0x004C
            | (u16::from(self.soft_clk) << 4)
            | (u16::from(self.reset) << 5)
            | (u16::from(!self.interrupt_enable) << 7)
    }

    /// Writes SCR: bit 0 aborts a read, bit 2 starts one, bit 4 clocks, bit 5 resets and bit 7 is
    /// the key interrupt's enable, inverted.
    pub fn set_control(&mut self, value: u16) {
        if value & 0x0001 != 0 {
            self.is_hardware_reading = false;
            self.hardware_read_counter = 0;
            self.hardware_read_button_index = 0;
        }

        if value & 0x0004 != 0 {
            self.is_hardware_reading = true;
        }

        if value & 0x0010 != 0 {
            self.soft_clk = !self.soft_clk;
        }

        self.reset = value & 0x0020 != 0;
        self.interrupt_enable = value & 0x0080 == 0;
    }

    /// The button at `index`, in the order the pad shifts them out: the right D-pad first, the
    /// left D-pad in the middle, then L, R, B and A.
    fn button_pressed(&self, index: usize) -> bool {
        let buttons = self.buttons;
        match index {
            0 => buttons.contains(Buttons::R_DOWN),
            1 => buttons.contains(Buttons::R_LEFT),
            2 => buttons.contains(Buttons::SELECT),
            3 => buttons.contains(Buttons::START),
            4 => buttons.contains(Buttons::UP),
            5 => buttons.contains(Buttons::DOWN),
            6 => buttons.contains(Buttons::LEFT),
            7 => buttons.contains(Buttons::RIGHT),
            8 => buttons.contains(Buttons::R_RIGHT),
            9 => buttons.contains(Buttons::R_UP),
            10 => buttons.contains(Buttons::L),
            11 => buttons.contains(Buttons::R),
            12 => buttons.contains(Buttons::B),
            13 => buttons.contains(Buttons::A),
            // The last two shifts pad the register with zeroes.
            _ => false,
        }
    }
}

impl Default for Pad {
    fn default() -> Self {
        Self::new()
    }
}
