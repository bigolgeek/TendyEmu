//! The Satellaview board: the MCC's sixteen 1-bit ports, the four memories they map, and the
//! address decode (spec 01 §2.2-§2.4, slice B1).
//!
//! Clean-room from documentation, not from another emulator (spec 01 §2.9): fullsnes "SNES Cart
//! Satellaview I/O Ports of MCC Memory Controller", "Satellaview BIOS Cartridge Memory Map" and
//! "SNES Cart Satellaview SRAM" give the ports, the windows and the reset state.
//!
//! What this file owns: the four memories (the BIOS the cartridge carries, 512 KiB PSRAM, the
//! 1 MiB FLASH pack, 32 KiB SRAM), the MCC bits and the map they switch, the pack and SRAM as the
//! two save files the front end writes (`<game>.bsm`, `<game>.srm`, slice B3), the receiver's
//! register file with its empty queues (slice B4), the data pack's FLASH file header and its
//! checksum (slice B4), and the board's state rows. [`crate::cart::Cartridge`] holds one of these
//! for a `$E5` image and asks it before the plain board decode (slice B2).
//!
//! The receiver is the honest half of the hardware: there is no broadcast to receive (spec 01
//! §2.4), so the queues are empty and `$2196` reports the missing tuner as a malfunction. Nothing
//! here invents a programme stream; the registers are decoded and `$00`-valued because that is
//! what a board with no signal answers.

use crate::addr::Addr;
use crate::state::{StateError, StateReader, StateWriter};

/// The BIOS image's size: 1 MiB, LoROM, 32 KiB banks (fullsnes "Satellaview BIOS Cartridge
/// Memory Map"). The device reads the image the cartridge already holds, so this only names the
/// size B2 validates and the tests build.
pub const BIOS_LEN: usize = 1 << 20;
/// PSRAM: 512 KiB, mapped as LoROM 32 KiB banks or HiROM 64 KiB banks.
pub const PSRAM_LEN: usize = 512 * 1024;
/// The memory pack: 1 MiB, blank (`$FF`) until the front end loads or creates its `.bsm`.
pub const FLASH_LEN: usize = 1 << 20;
/// The battery-backed SRAM: 32 KiB in eight 4 KiB chunks.
pub const SRAM_LEN: usize = 32 * 1024;
/// What an erased pack cell reads: the pack is flash, and a factory pack is blank (spec 01 §2.2,
/// "1 MiB, all `$FF`").
pub const PACK_BLANK: u8 = 0xFF;

/// MCC port `$02`: 0 = LoROM, 1 = HiROM (PSRAM and pack mapping).
const MCC_HIROM: u16 = 1 << 2;
/// MCC port `$03`: PSRAM enabled in the slow area (banks `$00-$7D`).
const MCC_PSRAM_SLOW: u16 = 1 << 3;
/// MCC port `$04`: PSRAM enabled in the fast area (banks `$80-$FF`).
const MCC_PSRAM_FAST: u16 = 1 << 4;
/// MCC port `$0C`: the pack answers reads at `$C0-$FF`.
const MCC_FLASH_READ: u16 = 1 << 12;
/// MCC port `$0D`: stores reach the pack at `$C0-$FF`.
const MCC_FLASH_WRITE: u16 = 1 << 13;
/// The reset value fullsnes gives the whole register: `0BECh` — bits 2-3, 5-9 and 11 set, i.e.
/// HiROM, PSRAM enabled in the slow area at location 3 (`$70-$77`), both BIOS windows.
const MCC_RESET: u16 = 0x0BEC;

/// `$2196` bit 1: the receiver is unwell. The BIOS is the only reader of this byte and the only
/// bit it tests is this one (fullsnes "SNES Cart Satellaview I/O Map", port `2196h`); with no
/// satellite tuner attached there is nothing to receive, so the bit is set (spec 01 §2.4, §2.11
/// — "empty queues and a status bit", never a pretend signal).
const RECEIVER_MALFUNCTION: u8 = 0x02;

/// `$FFD8` at a data pack's FLASH file header: the map byte, `20h`/`30h` LoROM and `21h`/`31h`
/// HiROM (fullsnes "SNES Cart Satellaview FLASH File Header").
const PACK_MAP_BYTES: [u8; 4] = [0x20, 0x21, 0x30, 0x31];
/// `$FFDA` at a data pack's header: fixed, and the only reliable marker a pack carries.
const PACK_MARKER: u8 = 0x33;
/// The two places in the file a pack's header sits: `$7Fxx` for a LoROM-mapped pack and `$FFxx`
/// for a HiROM-mapped one (fullsnes, same table; spec 01 §2.2 lists both bases).
const PACK_BASES: [usize; 2] = [0x7FC0, 0xFFC0];

/// The Satellaview device: four memories, the MCC latches and the map.
#[derive(Clone)]
pub struct Bsx {
    /// 512 KiB of PSRAM, writable at the windows the MCC selects.
    psram: Vec<u8>,
    /// The 1 MiB pack, erased (`$FF`) on power-up.
    flash: Vec<u8>,
    /// 32 KiB of battery SRAM at `$10-$17:$5000-$5FFF`.
    sram: Vec<u8>,
    /// `$2188-$2197`: the receiver's register file. Only the bytes software can write are held
    /// (the two channels, the LED and the control byte); the queue-size, queue-data, summary and
    /// status ports are computed by [`Bsx::reg_read`], because the queues never fill.
    regs: [u8; 16],
    /// `lastwrite`: what each port's last write put in bit 7.
    mcc: u16,
    /// `applied`: the bits the map uses; `$0E:5000` copies them from [`Bsx::mcc`].
    applied: u16,
}

impl Default for Bsx {
    fn default() -> Bsx {
        Bsx::new()
    }
}

impl Bsx {
    /// A board at power-on: all memories blank, the MCC at its documented reset value.
    pub fn new() -> Bsx {
        Bsx {
            psram: vec![0; PSRAM_LEN],
            flash: vec![PACK_BLANK; FLASH_LEN],
            sram: vec![0; SRAM_LEN],
            regs: [0; 16],
            mcc: MCC_RESET,
            applied: MCC_RESET,
        }
    }

    /// Adopts the pack image, a `.bsm` body as it is (spec 01 §2.5, §2.11: a foreign pack is kept
    /// byte for byte, never converted). Up to 1 MiB goes in and the rest stays blank, so a short
    /// dump loses nothing.
    pub fn load_pack(&mut self, body: &[u8]) {
        self.flash.fill(PACK_BLANK);
        let len = body.len().min(FLASH_LEN);
        self.flash[..len].copy_from_slice(&body[..len]);
    }

    /// The pack as the `.bsm` file holds it: 1 MiB, blank `$FF` on a pack nobody has written.
    pub fn pack(&self) -> &[u8] {
        &self.flash
    }

    /// Adopts a `.srm` body: up to 32 KiB, the rest zero (the board's unwritten SRAM reads zero).
    pub fn load_sram(&mut self, body: &[u8]) {
        self.sram.fill(0);
        let len = body.len().min(SRAM_LEN);
        self.sram[..len].copy_from_slice(&body[..len]);
    }

    /// The battery SRAM as the `.srm` file holds it: 32 KiB.
    pub fn sram(&self) -> &[u8] {
        &self.sram
    }

    /// The board's state rows (spec 01 §2.6): the pack, the SRAM, the MCC's latched and applied
    /// bits, and the receiver's register file. There is no queue state to save: the two queues are
    /// modelled empty, always (spec 01 §2.4, §2.11). The pack is mostly `$FF`, so the state
    /// container compresses it well.
    pub fn save_state(&self, w: &mut StateWriter) {
        w.bytes(&self.flash);
        w.bytes(&self.sram);
        w.u16(self.mcc);
        w.u16(self.applied);
        w.bytes(&self.regs);
    }

    /// Reads those rows back; a body that ends early is `Truncated`. The machine's container
    /// checksum refuses a damaged state before this runs, so a partial board is never reachable
    /// from a file.
    pub fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        r.bytes_into(&mut self.flash)?;
        r.bytes_into(&mut self.sram)?;
        self.mcc = r.u16()?;
        self.applied = r.u16()?;
        r.bytes_into(&mut self.regs)?;
        Ok(())
    }

    /// The read side of the board's map.
    ///
    /// `bios` is the image [`crate::cart::Cartridge`] already holds (1 MiB, padded to a power of
    /// two); any other byte comes from the board's own memories. `None` means the board does not
    /// drive the address and the bus falls back to open bus.
    pub fn read(&mut self, bios: &[u8], addr: Addr) -> Option<u8> {
        if let Some(port) = mcc_port(addr) {
            return Some(self.read_mcc(port));
        }
        if is_system_bank(addr.bank()) && (0x2188..=0x2197).contains(&addr.offset()) {
            return Some(self.reg_read((addr.offset() & 0xFF) as u8));
        }
        if let Some(i) = sram_index(addr) {
            return Some(self.sram[i]);
        }
        if let Some(i) = self.bios_index(addr) {
            return Some(read_rom(bios, i));
        }
        if let Some(i) = self.psram_index(addr) {
            return Some(self.psram[i]);
        }
        if let Some(i) = self.flash_read_index(addr) {
            return Some(self.flash[i]);
        }
        None
    }

    /// The write side of the board's map: `true` when the board took the store.
    pub fn write(&mut self, addr: Addr, value: u8) -> bool {
        if let Some(port) = mcc_port(addr) {
            self.write_mcc(port, value);
            return true;
        }
        if is_system_bank(addr.bank()) && (0x2188..=0x2197).contains(&addr.offset()) {
            self.reg_write((addr.offset() & 0xFF) as u8, value);
            return true;
        }
        if let Some(i) = sram_index(addr) {
            self.sram[i] = value;
            return true;
        }
        // A window the BIOS or PSRAM currently owns is not the pack's, and a ROM write is dropped
        // by the board below, so only the memories this device owns answer here.
        if self.bios_index(addr).is_some() {
            return false;
        }
        if let Some(i) = self.psram_index(addr) {
            self.psram[i] = value;
            return true;
        }
        if (0xC0..=0xFF).contains(&addr.bank()) && self.applied & MCC_FLASH_WRITE != 0 {
            self.flash[flash_index(addr)] = value;
            return true;
        }
        false
    }

    /// `$21(88-R7)` on the B bus: one byte of the receiver's register file.
    ///
    /// The S-CPU reaches the window through the B-bus decode, not the cartridge's A-bus map, so the
    /// bus asks this pair directly (`Bus::read_b_bus`). `reg` is the B-bus number, `$88-$97`.
    ///
    /// The two streams are modelled as a receiver with nothing to receive: the channel registers
    /// and the LED/control bytes read back what software wrote, the queue-size ports answer `0`
    /// (their bit 7 overrun included), the status and data queue ports answer `0` (no unit to
    /// hand out), the two summaries answer `0` (no packet in flight) and `$2195` answers `0`. The
    /// one non-zero byte is `$2196`, whose bit 1 reports the missing tuner — the only bit the BIOS
    /// tests (fullsnes port table; spec 01 §2.4, §2.11).
    pub fn reg_read(&self, reg: u8) -> u8 {
        match reg.wrapping_sub(0x88) & 0x0F {
            // `$2188`/`$2189`, `$218E`/`$218F`: both channels, R/W.
            // `$2194`: the POWER/ACCESS LED control, R/W.
            // `$2197`: the control byte, R/W; the BIOS changes bit 7 and leaves the rest.
            i @ (0 | 1 | 6 | 7 | 0xC | 0xF) => self.regs[usize::from(i)],
            0xE => RECEIVER_MALFUNCTION,
            // `$218A`/`$2190` queue size, `$218B`/`$2191` status units, `$218C`/`$2192` data
            // units, `$218D`/`$2193` summaries and `$2195`: nothing has arrived.
            _ => 0,
        }
    }

    /// The store side of [`Bsx::reg_read`].
    ///
    /// The channel, LED and control bytes hold the store. `$218B`/`$218C` and their stream-2
    /// pair reset and acknowledge queue units, and `$218A`/`$218D` are read-only to software
    /// (fullsnes port table); with no stream to reset or drain, taking the store and forgetting it
    /// is the whole behaviour.
    pub fn reg_write(&mut self, reg: u8, value: u8) {
        if let i @ (0 | 1 | 6 | 7 | 0xC | 0xF) = reg.wrapping_sub(0x88) & 0x0F {
            self.regs[usize::from(i)] = value;
        }
    }

    /// `$0n:5000`, bit 7: one port per register. Reads return the applied value except for the
    /// IRQ flag (`$00`, never raised in v1), the IRQ enable (`$01`, latched) and the two ports
    /// that read back zero (`$0E`, `$0F`).
    fn read_mcc(&self, port: u8) -> u8 {
        let set = match port {
            0x00 => false,
            0x01 => self.mcc & (1 << 1) != 0,
            0x02..=0x0D => self.applied & (1 << port) != 0,
            _ => false,
        };
        if set { 0x80 } else { 0 }
    }

    /// The write side: latch the bit, and apply every latched port but the hidden page's when
    /// `$0E:5000` is written with bit 7 set.
    fn write_mcc(&mut self, port: u8, value: u8) {
        let set = value & 0x80 != 0;
        match port {
            // `$00`: acknowledge the ready IRQ. v1 never raises it, so there is nothing to clear.
            0x00 => {}
            0x0E => {
                if set {
                    self.applied = self.mcc & 0x3FFC;
                }
            }
            // `$0F` selects the hidden register page; v1 has none, so the write is ignored.
            0x0F => {}
            _ => {
                let mask = 1u16 << port;
                self.mcc = if set {
                    self.mcc | mask
                } else {
                    self.mcc & !mask
                };
            }
        }
    }

    /// The BIOS windows, always LoROM: `$00-$3F:8000-$FFFF` when port `$07` is set and
    /// `$80-$BF:8000-$FFFF` when `$08` is.
    fn bios_index(&self, addr: Addr) -> Option<usize> {
        let offset = usize::from(addr.offset());
        if offset < 0x8000 {
            return None;
        }
        let bit = match addr.bank() {
            0x00..=0x3F => 1 << 7,
            0x80..=0xBF => 1 << 8,
            _ => return None,
        };
        if self.applied & bit == 0 {
            return None;
        }
        Some(((usize::from(addr.bank()) & 0x3F) << 15) | (offset & 0x7FFF))
    }

    /// PSRAM's windows (fullsnes "PSRAM Mapping (Priority 2)").
    ///
    /// LoROM maps 32 KiB per bank: the location group's banks `$00-$0F`/`$20-$2F` show only their
    /// upper halves, `$40-$4F`/`$60-$6F` both halves, and `$70-$7D`/`$F0-$FF` always show their
    /// lower halves. HiROM maps 64 KiB banks: the location group's `$00-$07`/`$10-$17`/`$20-$27`/
    /// `$30-$37` show only their upper halves, `$40-$47`/... show all of it, plus the 8 KiB
    /// snippets at `$20-$3F`/`$A0-$BF:6000-$7FFF`.
    fn psram_index(&self, addr: Addr) -> Option<usize> {
        let bank = usize::from(addr.bank());
        let offset = usize::from(addr.offset());
        let loc = usize::from((self.applied >> 5) & 0x03);

        if self.applied & MCC_HIROM != 0 {
            if self.applied & MCC_PSRAM_SLOW != 0 {
                // Eight 8 KiB snippets from PSRAM `$6000 + bank * $10000`, mirrored above `$27`.
                if (0x20..=0x3F).contains(&bank) && (0x6000..=0x7FFF).contains(&offset) {
                    let i = 0x6000 + ((bank & 0x07) << 16) + (offset & 0x1FFF);
                    return Some(i & (PSRAM_LEN - 1));
                }
                // The group's low half: only the upper 32 KiB of banks `$00-$37`.
                let low = loc << 4;
                let high = 0x40 + (loc << 4);
                if (low..low + 0x08).contains(&bank) && offset >= 0x8000 {
                    return Some((((bank & 0x07) << 16) | offset) & (PSRAM_LEN - 1));
                }
                if (high..high + 0x08).contains(&bank) {
                    return Some((((bank & 0x07) << 16) | offset) & (PSRAM_LEN - 1));
                }
            }
            if self.applied & MCC_PSRAM_FAST != 0 {
                if (0xA0..=0xBF).contains(&bank) && (0x6000..=0x7FFF).contains(&offset) {
                    let i = 0x6000 + ((bank & 0x07) << 16) + (offset & 0x1FFF);
                    return Some(i & (PSRAM_LEN - 1));
                }
                let low = 0x80 + (loc << 4);
                let high = 0xC0 + (loc << 4);
                if (low..low + 0x08).contains(&bank) && offset >= 0x8000 {
                    return Some((((bank & 0x07) << 16) | offset) & (PSRAM_LEN - 1));
                }
                if (high..high + 0x08).contains(&bank) {
                    return Some((((bank & 0x07) << 16) | offset) & (PSRAM_LEN - 1));
                }
            }
            return None;
        }

        // The four special regions ignore the location bits: `$70-$7D` and `$F0-$FF` always show
        // their lower 32 KiB, whatever `$05`/`$06` say.
        if self.applied & MCC_PSRAM_SLOW != 0 {
            if (0x70..=0x7D).contains(&bank) && offset < 0x8000 {
                return Some((((bank & 0x07) << 15) | offset) & (PSRAM_LEN - 1));
            }
            let base = loc << 5;
            if (base..base + 0x10).contains(&bank) && (loc >= 2 || offset >= 0x8000) {
                return Some((((bank & 0x0F) << 15) | (offset & 0x7FFF)) & (PSRAM_LEN - 1));
            }
        }
        if self.applied & MCC_PSRAM_FAST != 0 {
            if (0xF0..=0xFF).contains(&bank) && offset < 0x8000 {
                return Some((((bank & 0x07) << 15) | offset) & (PSRAM_LEN - 1));
            }
            let base = 0x80 + (loc << 5);
            if (base..base + 0x10).contains(&bank) && (loc >= 2 || offset >= 0x8000) {
                return Some((((bank & 0x0F) << 15) | (offset & 0x7FFF)) & (PSRAM_LEN - 1));
            }
        }
        None
    }

    /// The pack's read window: `$C0-$FF`, enabled by port `$0C`.
    fn flash_read_index(&self, addr: Addr) -> Option<usize> {
        if !(0xC0..=0xFF).contains(&addr.bank()) || self.applied & MCC_FLASH_READ == 0 {
            return None;
        }
        Some(flash_index(addr))
    }
}

/// Where a Satellaview data pack's FLASH file header is, when `rom` is one (spec 01 §2.2).
///
/// A data pack is not a cartridge and its header is not a cartridge header: it sits at `$7FC0` or
/// `$FFC0` in the file and identifies itself with `$33` at `+$1A` plus one of the four map bytes
/// at `+$18` (fullsnes "SNES Cart Satellaview FLASH File Header"). `None` means "an ordinary
/// image". The check is the spec's two-byte rule and nothing more, so a Super FX cartridge — which
/// also carries `$33` at `$FFDA` — does not match unless its RAM size code is a map byte.
pub fn pack_base(rom: &[u8]) -> Option<usize> {
    PACK_BASES.into_iter().find(|&base| {
        rom.len() >= base + 0x30
            && PACK_MAP_BYTES.contains(&rom[base + 0x18])
            && rom[base + 0x1A] == PACK_MARKER
    })
}

/// A data pack's checksum: the sum of the bytes before its header block (spec 01 §2.2, §2.7).
///
/// The pack's header is not a cartridge header. The BIOS's downloader rewrites `$FFD0-$FFDA`
/// (fullsnes, same table), so the sum stops at the sixteen bytes before the header — `$0000-$FFAF`
/// for the `$FFC0` base — and treats the header block itself as zero-filled. That is why the
/// generic sum cannot be reused: it counts every byte of the image and would call every pack bad.
pub fn pack_checksum(rom: &[u8], base: usize) -> u16 {
    let end = base.saturating_sub(0x10).min(rom.len());
    let mut sum: u32 = 0;
    for byte in &rom[..end] {
        sum += u32::from(*byte);
    }
    sum as u16
}

/// The pack's own complement and sum agree and [`pack_checksum`] matches the stored word.
pub fn pack_checksum_ok(rom: &[u8], base: usize) -> bool {
    if rom.len() < base + 0x30 {
        return false;
    }
    let h = &rom[base..base + 0x30];
    let checksum = u16::from_le_bytes([h[0x1E], h[0x1F]]);
    let complement = u16::from_le_bytes([h[0x1C], h[0x1D]]);
    (complement ^ checksum) == 0xFFFF && pack_checksum(rom, base) == checksum
}

/// The pack's index for a `$C0-$FF` address: 16 banks of 64 KiB, so the whole 1 MiB is reachable,
/// and `$D0-$FF` repeating `$C0-$CF` as a 1 MiB chip does on the 4 MiB window.
fn flash_index(addr: Addr) -> usize {
    (((usize::from(addr.bank()) & 0x0F) << 16) | usize::from(addr.offset())) & (FLASH_LEN - 1)
}

/// `$0n:5000-$5FFF`: port `n`'s byte, addressed through the low nibble of the bank.
fn mcc_port(addr: Addr) -> Option<u8> {
    if addr.bank() <= 0x0F && (0x5000..=0x5FFF).contains(&addr.offset()) {
        Some(addr.bank())
    } else {
        None
    }
}

/// The SRAM index for `$10-$1F:5000-$5FFF`: eight 4 KiB banks, `$18-$1F` mirroring `$10-$17`.
fn sram_index(addr: Addr) -> Option<usize> {
    let bank = addr.bank();
    let offset = addr.offset();
    if (0x10..=0x1F).contains(&bank) && (0x5000..=0x5FFF).contains(&offset) {
        Some((usize::from(bank & 0x07) << 12) | (usize::from(offset) & 0x0FFF))
    } else {
        None
    }
}

/// The system area, where the B-bus and the receiver's ports live (banks `$00-$3F` and `$80-$BF`).
fn is_system_bank(bank: u8) -> bool {
    (0x00..=0x3F).contains(&bank) || (0x80..=0xBF).contains(&bank)
}

/// One BIOS byte, folded into whatever the image's rounded size is.
fn read_rom(bios: &[u8], index: usize) -> u8 {
    bios.get(index & bios.len().saturating_sub(1))
        .copied()
        .unwrap_or(0xFF)
}
