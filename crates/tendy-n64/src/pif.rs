//! PIF Boot ROM (`0x1FC0_0000..=0x1FC0_07BF`) and 64-byte PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`)
//! with Joybus channel dispatch (n64brew, "PIF-NUS" and "Joybus Protocol").
//!
//! Channel 4 routes cartridge Joybus traffic (EEPROM in `#168`). Channels `0..=3` expose a
//! [`JoybusDevice`] seam for controller ports added in `#167`.

use crate::state::{StateError, StateReader, StateWriter};

/// Physical start of PIF Boot ROM.
pub const PIF_ROM_START: u32 = 0x1FC0_0000;
/// Physical start of 64-byte PIF RAM.
pub const PIF_RAM_START: u32 = 0x1FC0_07C0;
/// Size of PIF RAM in bytes.
pub const PIF_RAM_SIZE: usize = 64;

/// Index of the PIF control/status byte at the end of PIF RAM (`0x1FC0_07FF`).
pub const PIF_CMD_OFFSET: usize = 63;

/// PIF command bit 0: process the Joybus frame currently in PIF RAM.
pub const PIF_CMD_JOYBUS: u8 = 0x01;
/// PIF command bit 2: CIC-6105 challenge-response over `pif.ram[0x30..=0x3E]` (n64brew, "PIF-NUS").
pub const PIF_CMD_CHALLENGE: u8 = 0x02;
/// PIF command bit 3 (reset mode): terminate the boot process and enable the reset button.
pub const PIF_CMD_TERMINATE_BOOT: u8 = 0x08;
/// PIF command bit 4 (reset mode): lock out PIF ROM access.
pub const PIF_CMD_ROM_LOCKOUT: u8 = 0x10;
/// Offset in PIF RAM of the 15-byte (30-nibble) CIC-6105 challenge/response buffer.
pub const PIF_CHALLENGE_OFFSET: usize = 0x30;
/// Length in bytes of the CIC-6105 challenge/response buffer (`0x30..=0x3E`).
pub const PIF_CHALLENGE_BYTES: usize = 15;

/// Index of the cartridge Joybus channel (EEPROM / external cartridge bus).
pub const JOYBUS_CART_CHANNEL: usize = 4;

/// Error returned by a [`JoybusDevice`] during a PIF channel transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoybusError {
    /// No device answered on the channel (`RX` bit 7 = `0x80`).
    NoDevice,
    /// Device did not supply the requested number of bytes (`RX` bit 6 = `0x40`).
    Timeout,
}

/// Device attached to one of the five PIF Joybus channels (`0..=3` controllers, `4` cartridge).
pub trait JoybusDevice {
    /// Executes one Joybus handshake (`tx` transmitted bytes, `rx` receive buffer).
    fn joybus_transact(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<(), JoybusError>;
}

/// PIF controller holding the 64-byte PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
#[derive(Clone, Debug)]
pub struct Pif {
    /// 64-byte PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
    pub ram: [u8; PIF_RAM_SIZE],
}

impl Default for Pif {
    fn default() -> Self {
        Self::new()
    }
}

impl Pif {
    /// Creates a PIF instance with zeroed PIF RAM.
    pub fn new() -> Self {
        Self {
            ram: [0u8; PIF_RAM_SIZE],
        }
    }

    /// Resets PIF RAM to zeroes.
    pub fn reset(&mut self) {
        self.ram.fill(0);
    }

    /// Reads a byte from PIF ROM (`0x1FC0_0000..=0x1FC0_07BF`) or PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
    #[inline]
    pub fn read_u8(&self, paddr: u32) -> u8 {
        if paddr >= PIF_RAM_START {
            let off = (paddr - PIF_RAM_START) as usize;
            self.ram.get(off).copied().unwrap_or(0)
        } else {
            0
        }
    }

    /// Writes a byte to PIF ROM (ignored) or PIF RAM (`0x1FC0_07C0..=0x1FC0_07FF`).
    ///
    /// The PIF firmware polls the command byte constantly, so a memory-mapped store of a
    /// command bit is serviced just like an SI-DMA one (n64brew, "PIF-NUS"). Reset-mode
    /// commands that take no arguments (`0x08` terminate boot, `0x10` ROM lockout) are
    /// acknowledged here by clearing the bit.
    #[inline]
    pub fn write_u8(&mut self, paddr: u32, val: u8) {
        if paddr >= PIF_RAM_START {
            let off = (paddr - PIF_RAM_START) as usize;
            if let Some(slot) = self.ram.get_mut(off) {
                *slot = val;
            }
            if off == PIF_CMD_OFFSET {
                let cmd = self.ram[PIF_CMD_OFFSET];
                self.ram[PIF_CMD_OFFSET] &= !(cmd & (PIF_CMD_TERMINATE_BOOT | PIF_CMD_ROM_LOCKOUT));
            }
        }
    }

    /// Executes any active PIF command in `0x3F`: [`PIF_CMD_CHALLENGE`] (CIC-6105) or
    /// [`PIF_CMD_JOYBUS`] (routing channel 4 to `cart_device`).
    pub fn execute_command(&mut self, cart_device: Option<&mut dyn JoybusDevice>) {
        if (self.ram[PIF_CMD_OFFSET] & PIF_CMD_CHALLENGE) != 0 {
            self.process_cic6105_challenge();
        }
        if (self.ram[PIF_CMD_OFFSET] & PIF_CMD_JOYBUS) != 0 {
            self.process_joybus(cart_device);
        }
    }

    /// Executes any active PIF command in `0x3F`: [`PIF_CMD_CHALLENGE`] (CIC-6105) or
    /// [`PIF_CMD_JOYBUS`] (routing channels `0..=3` to `controllers` and channel `4` to
    /// `cart_device`).
    pub fn execute_command_with<'a>(
        &mut self,
        controllers: &'a mut [crate::controller::ControllerPort; crate::controller::NUM_PORTS],
        cart_device: Option<&'a mut dyn JoybusDevice>,
    ) {
        if (self.ram[PIF_CMD_OFFSET] & PIF_CMD_CHALLENGE) != 0 {
            self.process_cic6105_challenge();
        }
        if (self.ram[PIF_CMD_OFFSET] & PIF_CMD_JOYBUS) != 0 {
            self.process_joybus_with(controllers, cart_device);
        }
    }

    /// Computes the 15-byte (30-nibble) CIC-NUS-6105 challenge-response in place over
    /// `pif.ram[0x30..=0x3E]` and clears [`PIF_CMD_CHALLENGE`] in `0x3F`
    /// (n64brew, "PIF-NUS" and "CIC-NUS").
    pub fn process_cic6105_challenge(&mut self) {
        let mut chl = [0u8; PIF_CHALLENGE_BYTES * 2];
        for (k, &byte) in self.ram[PIF_CHALLENGE_OFFSET..PIF_CHALLENGE_OFFSET + PIF_CHALLENGE_BYTES]
            .iter()
            .enumerate()
        {
            chl[2 * k] = (byte >> 4) & 0x0F;
            chl[2 * k + 1] = byte & 0x0F;
        }
        let rsp = cic6105_challenge_response(&chl);
        for (k, slot) in self.ram[PIF_CHALLENGE_OFFSET..PIF_CHALLENGE_OFFSET + PIF_CHALLENGE_BYTES]
            .iter_mut()
            .enumerate()
        {
            *slot = ((rsp[2 * k] & 0x0F) << 4) | (rsp[2 * k + 1] & 0x0F);
        }
        self.ram[PIF_CMD_OFFSET] &= !PIF_CMD_CHALLENGE;
    }

    /// Parses and executes the Joybus frame in PIF RAM across channels `0..=3` (`controllers`)
    /// and channel `4` (`cart_device`).
    pub fn process_joybus_with<'a>(
        &mut self,
        controllers: &'a mut [crate::controller::ControllerPort; crate::controller::NUM_PORTS],
        cart_device: Option<&'a mut dyn JoybusDevice>,
    ) {
        let [c0, c1, c2, c3] = controllers;
        let mut channels: [Option<&mut dyn JoybusDevice>; 5] = [
            Some(c0 as &mut dyn JoybusDevice),
            Some(c1 as &mut dyn JoybusDevice),
            Some(c2 as &mut dyn JoybusDevice),
            Some(c3 as &mut dyn JoybusDevice),
            cart_device,
        ];
        self.process_joybus_channels(&mut channels);
    }

    /// Parses and executes the Joybus frame in PIF RAM, routing channel 4 (cartridge bus) to
    /// `cart_device` and leaving channels `0..=3` unattached until controller support lands.
    pub fn process_joybus(&mut self, cart_device: Option<&mut dyn JoybusDevice>) {
        let mut channels: [Option<&mut dyn JoybusDevice>; 5] =
            [None, None, None, None, cart_device];
        self.process_joybus_channels(&mut channels);
    }

    /// Parses and executes the Joybus frame in PIF RAM across all five Joybus channels (`0..=3`
    /// controller ports, `4` cartridge bus) (n64brew, "PIF-NUS").
    pub fn process_joybus_channels(&mut self, channels: &mut [Option<&mut dyn JoybusDevice>; 5]) {
        let mut i = 0usize;
        let mut channel = 0usize;

        while i < PIF_CMD_OFFSET && channel < channels.len() {
            let tx_raw = self.ram[i];
            match tx_raw {
                // End of Joybus frame.
                0xFE => break,
                // NOP / alignment padding byte: does not advance the channel counter.
                0xFF => {
                    i += 1;
                    continue;
                }
                // Channel reset escape or skip-channel code: advances to the next channel.
                0xFD | 0x00 => {
                    i += 1;
                    channel += 1;
                    continue;
                }
                _ => {}
            }

            let skip_flag = (tx_raw & 0x80) != 0;
            let tx_len = (tx_raw & 0x3F) as usize;
            if skip_flag && tx_len == 0 {
                i += 1;
                channel += 1;
                continue;
            }

            if i + 1 >= PIF_CMD_OFFSET {
                break;
            }
            let rx_raw = self.ram[i + 1];
            let rx_len = (rx_raw & 0x3F) as usize;
            let tx_start = i + 2;
            let rx_start = tx_start + tx_len;
            let end = rx_start + rx_len;
            if end > PIF_CMD_OFFSET {
                break;
            }

            if !skip_flag {
                let mut tx_buf = [0u8; PIF_CMD_OFFSET];
                tx_buf[..tx_len].copy_from_slice(&self.ram[tx_start..rx_start]);
                let status = if let Some(dev) = channels[channel].as_deref_mut() {
                    match dev.joybus_transact(&tx_buf[..tx_len], &mut self.ram[rx_start..end]) {
                        Ok(()) => rx_raw & 0x3F,
                        Err(JoybusError::NoDevice) => (rx_raw & 0x3F) | 0x80,
                        Err(JoybusError::Timeout) => (rx_raw & 0x3F) | 0x40,
                    }
                } else {
                    (rx_raw & 0x3F) | 0x80
                };
                self.ram[i + 1] = status;
            }

            i = end;
            channel += 1;
        }

        self.ram[PIF_CMD_OFFSET] &= !PIF_CMD_JOYBUS;
    }

    /// Writes the 64-byte PIF RAM.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.ram);
    }

    /// Reads the 64-byte PIF RAM into a fresh `Pif`.
    pub fn load_state(r: &mut StateReader<'_>) -> Result<Self, StateError> {
        let mut pif = Self::new();
        r.bytes_into(&mut pif.ram)?;
        Ok(pif)
    }
}

/// Evaluates the 30-nibble CIC-NUS-6105 / 7105 challenge-response state machine
/// (n64brew, "CIC-NUS"). Each element of `chl` and the returned array holds one 4-bit nibble.
pub const fn cic6105_challenge_response(
    chl: &[u8; PIF_CHALLENGE_BYTES * 2],
) -> [u8; PIF_CHALLENGE_BYTES * 2] {
    const LUT0: [u8; 16] = [
        0x4, 0x7, 0xA, 0x7, 0xE, 0x5, 0xE, 0x1, 0xC, 0xF, 0x8, 0xF, 0x6, 0x3, 0x6, 0x9,
    ];
    const LUT1: [u8; 16] = [
        0x4, 0x1, 0xA, 0x7, 0xE, 0x5, 0xE, 0x1, 0xC, 0x9, 0x8, 0x5, 0x6, 0x3, 0xC, 0x9,
    ];

    let mut rsp = [0u8; PIF_CHALLENGE_BYTES * 2];
    let mut key = 0x0Bu8;
    let mut use_lut1 = false;
    let mut i = 0usize;

    while i < PIF_CHALLENGE_BYTES * 2 {
        let r = key.wrapping_add(5u8.wrapping_mul(chl[i] & 0x0F)) & 0x0F;
        rsp[i] = r;
        key = if use_lut1 {
            LUT1[r as usize]
        } else {
            LUT0[r as usize]
        };

        let sgn = (r >> 3) & 0x01;
        let mag = (if sgn == 1 { !r } else { r }) & 0x07;
        let mut next_lut1 = if mag % 3 == 1 { sgn == 1 } else { sgn == 0 };

        if use_lut1 && (r == 0x1 || r == 0x9) {
            next_lut1 = true;
        }
        if use_lut1 && (r == 0xB || r == 0xE) {
            next_lut1 = false;
        }
        use_lut1 = next_lut1;
        i += 1;
    }

    rsp
}
