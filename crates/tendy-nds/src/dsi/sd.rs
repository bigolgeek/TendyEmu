// Ported from NooDS (GPL-3.0-or-later), commit 4cb1439c330248b26cdf5f8dbcfa4e5ac53dcda0; upstream path src/core/memory/.

//! The DSi's SD/MMC controller (`$04004800`): the card slot and the onboard eMMC (the NAND
//! image), as GBATEK *DSi SD/MMC Registers* and *DSi SD/MMC Protocol* describe them.
//!
//! `SD_PORT_SELECT` bit 0 picks the device: set is the eMMC, clear is the SD card. Commands go
//! out by writing `SD_CMD` (index in bits 0-5, type in bits 6-7: 0 normal, 1 application
//! command after CMD55) with the argument in `SD_CMD_PARAM`; the card's response words shift
//! into `SD_RESPONSE0..3`. Block data moves through the 16-bit FIFO (`SD_DATA16_FIFO`, one
//! halfword per access, block size `SD_DATA16_BLKLEN`) or the 32-bit FIFO
//! (`SD_DATA32_FIFO`, one word; `SD_DATA32_BLKLEN`, `SD_DATA32_BLKCNT`, flags in
//! `SD_DATA32_IRQ`), and `SD_IRQ_STATUS` carries the response-end, data-end and FIFO events.
//!
//! The model is NooDS's (port of `src/core/memory/sd_mmc.cpp`): commands run as soon as
//! `SD_CMD` is written, a read fills the FIFO at once, and an empty FIFO pulls the next block
//! of a multi-block read. Blocks are read from the media; writes are accepted and dropped,
//! so the owner's images are never modified. The media must not change during a state load:
//! the NAND and SD images are not part of a save state (they are files on disk), only the
//! controller's registers and FIFOs are.
//!
//! Only the 512-byte block commands a BIOS uses to read the eMMC or a card exist (2, 8, 9,
//! 10, 13, 16, 17, 18, 55 and ACMD 13, 41, 51 plus the MMC stubs NooDS keeps for 1 and 3);
//! anything else answers with the card status, as NooDS does. Interrupt delivery to the ARM9
//! is not wired: a driver polling `SD_IRQ_STATUS` sees everything.

use std::collections::VecDeque;

/// First byte of the controller's window in the DSi register page.
pub const WINDOW: usize = 0x800;
/// One past the last register byte (`SD_DATA32_FIFO` ends at `$04004910`).
pub const END: usize = 0x910;

const CMD: usize = 0x00;
const PORT_SELECT: usize = 0x02;
const CMD_PARAM: usize = 0x04;
const DATA16_BLKCNT: usize = 0x0A;
const RESPONSE: usize = 0x0C;
const IRQ_STATUS: usize = 0x1C;
const IRQ_MASK: usize = 0x20;
const DATA16_BLKLEN: usize = 0x26;
const ERR_DETAIL: usize = 0x2C;
const DATA16_FIFO: usize = 0x30;
const DATA_CTL: usize = 0xD8;
const DATA32_IRQ: usize = 0x100;
const DATA32_BLKLEN: usize = 0x104;
const DATA32_BLKCNT: usize = 0x108;
const DATA32_FIFO: usize = 0x10C;

/// The readable media behind the controller.
pub struct Media<'a> {
    /// The NAND image, for the onboard eMMC (`PORT_SELECT` bit 0 set).
    pub nand: Option<&'a [u8]>,
    /// The eMMC's CID (the NAND footer), returned by CMD2/CMD10.
    pub cid: Option<[u8; 16]>,
    /// The SD card image, for the slot (`PORT_SELECT` bit 0 clear).
    pub sd: Option<&'a [u8]>,
}

const FIFO16_CAP: usize = 0x100;
const FIFO32_CAP: usize = 0x80;

/// The SD/MMC host: registers, card state and the two data FIFOs.
#[derive(Debug)]
pub struct Sd {
    sdhc: bool,
    card_status: u32,
    op_cond: u32,
    /// Block length in words, set by CMD16 (`0x80` is 512 bytes).
    block_len: u32,
    /// Block number (high-capacity SD) or byte address (eMMC, standard SD).
    address: u32,
    /// Blocks still to be loaded (read) or received (write).
    blocks_left: u16,
    fifo16: VecDeque<u16>,
    fifo32: VecDeque<u32>,
    cmd: u16,
    port_select: u16,
    cmd_param: u32,
    data16_blkcnt: u16,
    response: [u32; 4],
    irq_status: u32,
    irq_mask: u32,
    data16_blklen: u16,
    err_detail: u32,
    data16_fifo: u16,
    data_ctl: u16,
    data32_irq: u16,
    data32_blklen: u16,
    data32_blkcnt: u16,
    data32_fifo: u32,
}

impl Sd {
    /// A controller at power-on. `sd_size` is the SD image's length, if any: NooDS treats a
    /// card over 1 GiB as high-capacity.
    pub fn new(sd_size: Option<u64>) -> Sd {
        Sd {
            sdhc: sd_size.is_some_and(|size| size > 0x4000_0000),
            card_status: 0,
            op_cond: 0x8000_0000,
            block_len: 0,
            address: 0,
            blocks_left: 0,
            fifo16: VecDeque::new(),
            fifo32: VecDeque::new(),
            cmd: 0,
            port_select: 0x200,
            cmd_param: 0,
            data16_blkcnt: 0,
            response: [0; 4],
            irq_status: 0xA0,
            irq_mask: 0,
            data16_blklen: 0,
            err_detail: 0,
            data16_fifo: 0,
            data_ctl: 0x1010,
            data32_irq: 0,
            data32_blklen: 0,
            data32_blkcnt: 0,
            data32_fifo: 0,
        }
    }

    /// How many bytes [`Sd::save`] writes.
    pub const STATE_LEN: usize = 1
        + 4
        + 4
        + 4
        + 4
        + 2
        + 2
        + 2
        + 4
        + 2
        + 16
        + 4
        + 4
        + 2
        + 4
        + 2
        + 2
        + 2
        + 2
        + 2
        + 4
        + 2
        + FIFO16_CAP * 2
        + 2
        + FIFO32_CAP * 4;

    /// Append the controller's state (registers and FIFOs, not the media).
    pub fn save(&self, out: &mut Vec<u8>) {
        out.push(u8::from(self.sdhc));
        out.extend_from_slice(&self.card_status.to_le_bytes());
        out.extend_from_slice(&self.op_cond.to_le_bytes());
        out.extend_from_slice(&self.block_len.to_le_bytes());
        out.extend_from_slice(&self.address.to_le_bytes());
        out.extend_from_slice(&self.blocks_left.to_le_bytes());
        out.extend_from_slice(&self.cmd.to_le_bytes());
        out.extend_from_slice(&self.port_select.to_le_bytes());
        out.extend_from_slice(&self.cmd_param.to_le_bytes());
        out.extend_from_slice(&self.data16_blkcnt.to_le_bytes());
        for word in self.response {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&self.irq_status.to_le_bytes());
        out.extend_from_slice(&self.irq_mask.to_le_bytes());
        out.extend_from_slice(&self.data16_blklen.to_le_bytes());
        out.extend_from_slice(&self.err_detail.to_le_bytes());
        out.extend_from_slice(&self.data16_fifo.to_le_bytes());
        out.extend_from_slice(&self.data_ctl.to_le_bytes());
        out.extend_from_slice(&self.data32_irq.to_le_bytes());
        out.extend_from_slice(&self.data32_blklen.to_le_bytes());
        out.extend_from_slice(&self.data32_blkcnt.to_le_bytes());
        out.extend_from_slice(&self.data32_fifo.to_le_bytes());
        save_fifo16(out, &self.fifo16);
        save_fifo32(out, &self.fifo32);
    }

    /// Read a state back, or `false` when the bytes are short or a FIFO length is impossible.
    pub fn load(&mut self, bytes: &[u8]) -> bool {
        let Some(rest) = bytes.get(..Self::STATE_LEN) else {
            return false;
        };
        let mut c = Cursor { bytes: rest, at: 0 };
        self.sdhc = c.u8() != 0;
        self.card_status = c.u32();
        self.op_cond = c.u32();
        self.block_len = c.u32();
        self.address = c.u32();
        self.blocks_left = c.u16();
        self.cmd = c.u16();
        self.port_select = c.u16();
        self.cmd_param = c.u32();
        self.data16_blkcnt = c.u16();
        for word in self.response.iter_mut() {
            *word = c.u32();
        }
        self.irq_status = c.u32();
        self.irq_mask = c.u32();
        self.data16_blklen = c.u16();
        self.err_detail = c.u32();
        self.data16_fifo = c.u16();
        self.data_ctl = c.u16();
        self.data32_irq = c.u16();
        self.data32_blklen = c.u16();
        self.data32_blkcnt = c.u16();
        self.data32_fifo = c.u32();
        let Some((fifo16, next)) = load_fifo16(rest, c.at) else {
            return false;
        };
        let Some((fifo32, _)) = load_fifo32(rest, next) else {
            return false;
        };
        self.fifo16 = fifo16;
        self.fifo32 = fifo32;
        true
    }

    /// High-capacity addressing: only the SD slot (bit 0 clear) uses block numbers.
    fn high_capacity(&self) -> bool {
        self.sd_port_select_bit() == 0 && self.sdhc
    }

    fn sd_port_select_bit(&self) -> u16 {
        self.port_select & 1
    }

    /// The blocks of the selected media, if a medium is there.
    fn media<'a>(&self, media: &Media<'a>) -> Option<&'a [u8]> {
        if self.port_select & 1 != 0 {
            media.nand
        } else {
            media.sd
        }
    }

    fn block_words(&self) -> u32 {
        if self.high_capacity() {
            0x80
        } else {
            self.block_len
        }
    }

    fn send_interrupt(&mut self, bit: u32) {
        self.irq_status |= 1 << bit;
    }

    fn push_response(&mut self, value: u32) {
        self.response[3] = self.response[2];
        self.response[2] = self.response[1];
        self.response[1] = self.response[0];
        self.response[0] = value;
    }

    /// Put a block word into the active FIFO, raising the FIFO-full events like NooDS.
    fn push_fifo(&mut self, value: u32) {
        if self.data_ctl & 2 != 0 {
            let size = self.fifo32.len() * 4;
            if size >= 0x200 {
                return;
            }
            self.fifo32.push_back(value);
            self.data32_irq |= 1 << 9;
            if size + 4 < usize::from(self.data32_blklen) {
                return;
            }
            self.data32_irq |= 1 << 8;
            self.send_interrupt(24);
            return;
        }
        let size = self.fifo16.len() * 2;
        if size >= 0x200 {
            return;
        }
        self.fifo16.push_back(value as u16);
        self.fifo16.push_back((value >> 16) as u16);
        if size + 4 < usize::from(self.data16_blklen) {
            return;
        }
        self.send_interrupt(24);
    }

    /// Load one block from the selected media into the FIFO.
    fn read_block(&mut self, media: &Media) {
        let hc = self.high_capacity();
        let words = self.block_words();
        let mut data = [0u32; 0x80];
        if let Some(source) = self.media(media) {
            let start = if hc {
                self.address as usize * 512
            } else {
                self.address as usize
            };
            for (index, word) in data.iter_mut().take(words as usize).enumerate() {
                let at = start + index * 4;
                if at + 4 <= source.len() {
                    *word = u32::from_le_bytes(source[at..at + 4].try_into().unwrap());
                }
            }
        }
        for index in 0..words as usize {
            self.push_fifo(data[index]);
        }
        self.blocks_left = self.blocks_left.saturating_sub(1);
        let state: u32 = if self.blocks_left > 0 { 5 } else { 4 };
        self.card_status = (self.card_status & !0x1E00) | (state << 9);
        self.address = self.address.wrapping_add(if hc { 1 } else { words * 4 });
    }

    /// Receive one block's worth of words from the active FIFO; the media is read-only here.
    fn write_block(&mut self) {
        let words = self.block_words();
        for _ in 0..words {
            if self.data_ctl & 2 != 0 {
                self.fifo32.pop_front();
                self.data32_irq &= !(1 << 8);
                if self.fifo32.is_empty() {
                    self.data32_irq &= !(1 << 9);
                }
            } else {
                self.fifo16.pop_front();
                self.fifo16.pop_front();
            }
        }
        let hc = self.high_capacity();
        self.blocks_left = self.blocks_left.saturating_sub(1);
        let state: u32 = if self.blocks_left > 0 { 6 } else { 4 };
        self.card_status = (self.card_status & !0x1E00) | (state << 9);
        self.address = self.address.wrapping_add(if hc { 1 } else { words * 4 });
        if self.blocks_left == 0 {
            self.send_interrupt(2);
        }
    }

    fn start_write(&mut self) {
        self.card_status = (self.card_status & !0x1E00) | (6 << 9);
        if self.data_ctl & 2 != 0 {
            if self.fifo32.len() * 4 >= usize::from(self.data32_blklen) {
                self.write_block();
            }
        } else if self.fifo16.len() * 2 >= usize::from(self.data16_blklen) {
            self.write_block();
        } else {
            self.send_interrupt(25);
        }
    }

    fn run_command(&mut self, media: &Media) {
        if self.card_status & (1 << 5) != 0 {
            // A normal command in app mode is ignored; the mode bit drops.
            self.card_status &= !(1 << 5);
            return;
        }
        let cmd = self.cmd & 0x3F;
        match cmd {
            2 | 10 => self.get_cid(media),
            8 => self.push_response(self.cmd_param & 0xFFF),
            9 => {
                for _ in 0..4 {
                    self.push_response(0);
                }
            }
            13 => self.push_response(self.card_status),
            16 => self.set_blocklen(),
            17 => {
                self.address = self.cmd_param;
                self.blocks_left = 1;
                self.push_response(self.card_status);
                self.read_block(media);
            }
            18 => {
                self.address = self.cmd_param;
                self.blocks_left = self.data16_blkcnt;
                self.push_response(self.card_status);
                self.read_block(media);
            }
            24 => {
                self.address = self.cmd_param;
                self.blocks_left = 1;
                self.push_response(self.card_status);
                self.start_write();
            }
            25 => {
                self.address = self.cmd_param;
                self.blocks_left = self.data16_blkcnt;
                self.push_response(self.card_status);
                self.start_write();
            }
            55 => {
                self.card_status |= 1 << 5;
                self.push_response(self.card_status);
            }
            1 | 3 => self.push_response(0x8000_0000),
            _ => self.push_response(self.card_status),
        }
    }

    fn run_app_command(&mut self) {
        if self.card_status & (1 << 5) == 0 {
            return;
        }
        self.card_status &= !(1 << 5);
        match self.cmd & 0x3F {
            13 => {
                self.blocks_left = 1;
                for _ in 0..16 {
                    self.push_fifo(0);
                }
                self.push_response(self.card_status);
            }
            41 => {
                self.op_cond = (self.op_cond & !0x00FF_FFFF) | (self.cmd_param & 0x00FF_FFFF);
                let hc: u32 = if self.high_capacity() { 1 << 30 } else { 0 };
                self.push_response(self.op_cond | hc);
            }
            51 => {
                self.blocks_left = 1;
                self.push_fifo(0);
                self.push_fifo(0);
                self.push_response(self.card_status);
            }
            _ => self.push_response(self.card_status),
        }
    }

    fn get_cid(&mut self, media: &Media) {
        let words: [u32; 4] = match media.cid {
            Some(cid) => [
                u32::from_le_bytes(cid[0..4].try_into().unwrap()),
                u32::from_le_bytes(cid[4..8].try_into().unwrap()),
                u32::from_le_bytes(cid[8..12].try_into().unwrap()),
                u32::from_le_bytes(cid[12..16].try_into().unwrap()),
            ],
            None => [0; 4],
        };
        for word in words.iter().rev() {
            self.push_response(*word);
        }
    }

    fn set_blocklen(&mut self) {
        self.block_len = self.cmd_param.saturating_add(3).min(0x200) >> 2;
        self.push_response(self.card_status);
    }

    fn pop_fifo16(&mut self, media: &Media) -> u16 {
        if self.fifo16.is_empty() {
            return self.data16_fifo;
        }
        self.data16_fifo = self.fifo16.pop_front().unwrap();
        if !self.fifo16.is_empty() {
            return self.data16_fifo;
        }
        self.send_interrupt(25);
        if (self.card_status & 0x1E00) == (5 << 9) {
            self.read_block(media);
        } else {
            self.send_interrupt(2);
        }
        self.data16_fifo
    }

    fn pop_fifo32(&mut self, media: &Media) -> u32 {
        if self.fifo32.is_empty() {
            return self.data32_fifo;
        }
        self.data32_fifo = self.fifo32.pop_front().unwrap();
        self.data32_irq &= !(1 << 8);
        if !self.fifo32.is_empty() {
            return self.data32_fifo;
        }
        self.data32_irq &= !(1 << 9);
        if (self.card_status & 0x1E00) == (5 << 9) {
            self.read_block(media);
        } else {
            self.send_interrupt(2);
        }
        self.data32_fifo
    }

    /// One read of the controller window; `offset` is from `WINDOW`.
    pub fn read(&mut self, offset: usize, width: usize, media: &Media) -> u32 {
        match (offset, width) {
            (CMD, 2) => u32::from(self.cmd),
            (PORT_SELECT, 2) => u32::from(self.port_select),
            (CMD_PARAM, 4) => self.cmd_param,
            (DATA16_BLKCNT, 2) => u32::from(self.data16_blkcnt),
            (IRQ_STATUS, 4) => self.irq_status,
            (IRQ_MASK, 4) => self.irq_mask,
            (DATA16_BLKLEN, 2) => u32::from(self.data16_blklen),
            (ERR_DETAIL, 4) => self.err_detail,
            (DATA16_FIFO, 2) => u32::from(self.pop_fifo16(media)),
            (DATA_CTL, 2) => u32::from(self.data_ctl),
            (DATA32_IRQ, 2) => u32::from(self.data32_irq),
            (DATA32_BLKLEN, 2) => u32::from(self.data32_blklen),
            (DATA32_BLKCNT, 2) => u32::from(self.data32_blkcnt),
            (DATA32_FIFO, 4) => self.pop_fifo32(media),
            _ if (RESPONSE..RESPONSE + 16).contains(&offset) && width == 4 => {
                self.response[(offset - RESPONSE) / 4]
            }
            _ => 0,
        }
    }

    /// One write of the controller window; `offset` is from `WINDOW`.
    pub fn write(&mut self, offset: usize, width: usize, value: u32, media: &Media) {
        match (offset, width) {
            (CMD, 2) => {
                self.cmd = value as u16;
                self.send_interrupt(0);
                match (self.cmd >> 6) & 3 {
                    0 => self.run_command(media),
                    1 => self.run_app_command(),
                    _ => {}
                }
            }
            (PORT_SELECT, 2) => self.port_select = (self.port_select & !0xF) | (value as u16 & 0xF),
            (CMD_PARAM, 4) => self.cmd_param = value,
            (CMD_PARAM, 2) => self.cmd_param = (self.cmd_param & !0xFFFF) | (value & 0xFFFF),
            (0x06, 2) => {
                self.cmd_param = (self.cmd_param & 0xFFFF) | ((value & 0xFFFF) << 16);
            }
            (DATA16_BLKCNT, 2) => self.data16_blkcnt = value as u16,
            (IRQ_STATUS, 4) => {
                // NooDS's acknowledgement: writing 0 to a bit in the mask clears it, writing 1
                // leaves it; bits 5 and 7 (card present, write protect) never change.
                let mask = value & !0xA0u32;
                self.irq_status = (self.irq_status & !mask) | (self.irq_status & value & mask);
            }
            (IRQ_MASK, 4) => {
                self.irq_mask = (self.irq_mask & !(value & 0x8B7F_031D)) | (value & 0x8B7F_031D)
            }
            (DATA16_BLKLEN, 2) => {
                let masked = (u32::from(self.data16_blklen) & !(value & 0x3FF)) | (value & 0x3FF);
                self.data16_blklen = masked.min(0x200) as u16;
            }
            (DATA16_FIFO, 2) => self.write_fifo16(value as u16),
            (DATA_CTL, 2) => {
                self.data_ctl = (self.data_ctl & !(value as u16 & 0x22)) | (value as u16 & 0x22)
            }
            (DATA32_IRQ, 2) => {
                if value & 1 << 10 != 0 {
                    self.data32_irq &= !((1 << 8) | (1 << 9));
                    self.fifo32.clear();
                }
                let mask = value as u16 & 0x1802;
                self.data32_irq = (self.data32_irq & !mask) | (value as u16 & mask);
            }
            (DATA32_BLKLEN, 2) => {
                let mask = value as u16 & 0x3FF;
                self.data32_blklen = (self.data32_blklen & !mask) | (value as u16 & mask);
            }
            (DATA32_BLKCNT, 2) => self.data32_blkcnt = value as u16,
            (DATA32_FIFO, 4) => self.write_fifo32(value),
            _ => {}
        }
    }

    fn write_fifo16(&mut self, value: u16) {
        let size = self.fifo16.len() * 2;
        if size >= 0x200 {
            return;
        }
        self.fifo16.push_back(value);
        if size + 2 < usize::from(self.data16_blklen) {
            return;
        }
        self.send_interrupt(24);
        if (self.card_status & 0x1E00) == (6 << 9) {
            self.write_block();
        }
    }

    fn write_fifo32(&mut self, value: u32) {
        let size = self.fifo32.len() * 4;
        if size >= 0x200 {
            return;
        }
        self.fifo32.push_back(value);
        self.data32_irq |= 1 << 9;
        if size + 4 < usize::from(self.data32_blklen) {
            return;
        }
        self.data32_irq |= 1 << 8;
        self.send_interrupt(24);
        if (self.card_status & 0x1E00) == (6 << 9) {
            self.write_block();
        }
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn u8(&mut self) -> u8 {
        let value = self.bytes[self.at];
        self.at += 1;
        value
    }

    fn u16(&mut self) -> u16 {
        let value = u16::from_le_bytes([self.bytes[self.at], self.bytes[self.at + 1]]);
        self.at += 2;
        value
    }

    fn u32(&mut self) -> u32 {
        let value = u32::from_le_bytes(self.bytes[self.at..self.at + 4].try_into().unwrap());
        self.at += 4;
        value
    }
}

fn save_fifo16(out: &mut Vec<u8>, fifo: &VecDeque<u16>) {
    out.extend_from_slice(&(fifo.len() as u16).to_le_bytes());
    for value in fifo {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for _ in fifo.len()..FIFO16_CAP {
        out.extend_from_slice(&0u16.to_le_bytes());
    }
}

fn save_fifo32(out: &mut Vec<u8>, fifo: &VecDeque<u32>) {
    out.extend_from_slice(&(fifo.len() as u16).to_le_bytes());
    for value in fifo {
        out.extend_from_slice(&value.to_le_bytes());
    }
    for _ in fifo.len()..FIFO32_CAP {
        out.extend_from_slice(&0u32.to_le_bytes());
    }
}

fn load_fifo16(bytes: &[u8], at: usize) -> Option<(VecDeque<u16>, usize)> {
    let len = usize::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    if len > FIFO16_CAP {
        return None;
    }
    let base = at + 2;
    let mut fifo = VecDeque::with_capacity(len);
    for index in 0..len {
        let pos = base + index * 2;
        fifo.push_back(u16::from_le_bytes(
            bytes.get(pos..pos + 2)?.try_into().ok()?,
        ));
    }
    Some((fifo, base + FIFO16_CAP * 2))
}

fn load_fifo32(bytes: &[u8], at: usize) -> Option<(VecDeque<u32>, usize)> {
    let len = usize::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    if len > FIFO32_CAP {
        return None;
    }
    let base = at + 2;
    let mut fifo = VecDeque::with_capacity(len);
    for index in 0..len {
        let pos = base + index * 4;
        fifo.push_back(u32::from_le_bytes(
            bytes.get(pos..pos + 4)?.try_into().ok()?,
        ));
    }
    Some((fifo, base + FIFO32_CAP * 4))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media<'a>(nand: &'a [u8], cid: &'a [u8; 16], sd: &'a [u8]) -> Media<'a> {
        Media {
            nand: Some(nand),
            cid: Some(*cid),
            sd: Some(sd),
        }
    }

    fn nand_image() -> Vec<u8> {
        let mut image = vec![0u8; 4 * 512];
        for (at, byte) in image.iter_mut().enumerate() {
            *byte = (at % 251) as u8;
        }
        image
    }

    fn sd_image() -> Vec<u8> {
        let mut image = vec![0u8; 2 * 512];
        for (at, byte) in image.iter_mut().enumerate() {
            *byte = (0xFF ^ (at % 241)) as u8;
        }
        image
    }

    fn command(sd: &mut Sd, media: &Media, index: u16, param: u32) {
        sd.write(CMD_PARAM, 4, param, media);
        sd.write(CMD, 2, u32::from(index), media);
    }

    #[test]
    fn a_single_block_comes_back_through_the_16_bit_fifo() {
        let nand = nand_image();
        let cid = [0u8; 16];
        let sd_img = sd_image();
        let m = media(&nand, &cid, &sd_img);
        let mut sd = Sd::new(Some(sd_img.len() as u64));
        sd.write(PORT_SELECT, 2, 1, &m); // the onboard eMMC
        command(&mut sd, &m, 16, 512);
        sd.write(DATA16_BLKLEN, 2, 0x200, &m);
        command(&mut sd, &m, 17, 2 * 512);
        assert_eq!(sd.read(IRQ_STATUS, 4, &m) & 1, 1, "response ended");
        assert_eq!(
            sd.read(RESPONSE, 4, &m),
            0,
            "the status at command time: idle"
        );
        command(&mut sd, &m, 13, 0);
        assert_eq!(
            sd.read(RESPONSE, 4, &m) & 0x1E00,
            0x800,
            "tran state afterwards"
        );
        let mut got = vec![0u8; 512];
        for index in 0..256 {
            let word = sd.read(DATA16_FIFO, 2, &m) as u16;
            got[index * 2..index * 2 + 2].copy_from_slice(&word.to_le_bytes());
        }
        assert_eq!(got, nand[1024..1536]);
        assert_eq!(sd.read(IRQ_STATUS, 4, &m) & 4, 4, "data end");
    }

    #[test]
    fn a_multi_block_read_loads_the_next_block_when_the_fifo_empties() {
        let nand = nand_image();
        let cid = [0u8; 16];
        let sd_img = sd_image();
        let m = media(&nand, &cid, &sd_img);
        let mut sd = Sd::new(Some(sd_img.len() as u64));
        sd.write(PORT_SELECT, 2, 1, &m);
        command(&mut sd, &m, 16, 512);
        sd.write(DATA16_BLKLEN, 2, 0x200, &m);
        sd.write(DATA16_BLKCNT, 2, 2, &m);
        command(&mut sd, &m, 18, 512);
        let mut got = Vec::new();
        for _ in 0..512 {
            let word = sd.read(DATA16_FIFO, 2, &m) as u16;
            got.extend_from_slice(&word.to_le_bytes());
        }
        assert_eq!(got, nand[512..1536], "two consecutive blocks");
        assert_eq!(sd.read(IRQ_STATUS, 4, &m) & 4, 4, "data end after both");
    }

    #[test]
    fn the_sd_card_slot_answers_with_its_own_bytes_and_cid_reaches_the_response() {
        let nand = nand_image();
        let mut cid = [0u8; 16];
        for (at, byte) in cid.iter_mut().enumerate() {
            *byte = 0x30 + at as u8;
        }
        let sd_img = sd_image();
        let m = media(&nand, &cid, &sd_img);
        let mut sd = Sd::new(Some(sd_img.len() as u64)); // standard capacity: byte addressing
        assert_eq!(sd.read(PORT_SELECT, 2, &m), 0x200);
        command(&mut sd, &m, 2, 0);
        for index in 0..4 {
            assert_eq!(
                sd.read(RESPONSE + index * 4, 4, &m),
                u32::from_le_bytes(cid[index * 4..index * 4 + 4].try_into().unwrap())
            );
        }
        command(&mut sd, &m, 16, 512);
        command(&mut sd, &m, 17, 512);
        let mut got = vec![0u8; 512];
        for index in 0..256 {
            let word = sd.read(DATA16_FIFO, 2, &m) as u16;
            got[index * 2..index * 2 + 2].copy_from_slice(&word.to_le_bytes());
        }
        assert_eq!(got, sd_img[512..1024], "the SD card's second sector");
    }

    #[test]
    fn acmd41_reports_the_voltage_window_and_app_mode_clears_after_it() {
        let nand = nand_image();
        let cid = [0u8; 16];
        let sd_img = sd_image();
        let m = media(&nand, &cid, &sd_img);
        let mut sd = Sd::new(None);
        command(&mut sd, &m, 8, 0x1AA);
        assert_eq!(
            sd.read(RESPONSE, 4, &m),
            0x1AA,
            "CMD8 echoes the check pattern"
        );
        sd.write(CMD_PARAM, 4, 0x40FF_8000, &m);
        sd.write(CMD, 2, 55 | (0 << 6), &m);
        sd.write(CMD, 2, 41 | (1 << 6), &m);
        let response = sd.read(RESPONSE, 4, &m);
        assert_eq!(response & 0x00FF_FFFF, 0x00FF_8000, "the card's OCR window");
        assert_eq!(response & (1 << 30), 0, "standard capacity");
        // App mode has dropped: a normal command runs again and shifts in a new response
        // instead of being ignored with the OCR still sitting in response 0.
        command(&mut sd, &m, 13, 0);
        assert_ne!(sd.read(RESPONSE, 4, &m), response, "status answered");
    }

    #[test]
    fn a_32_bit_fifo_block_read_and_write_round_trip_through_the_registers() {
        let nand = nand_image();
        let cid = [0u8; 16];
        let sd_img = sd_image();
        let m = media(&nand, &cid, &sd_img);
        let mut sd = Sd::new(Some(sd_img.len() as u64));
        sd.write(DATA_CTL, 2, 0x2, &m); // 32-bit FIFO
        sd.write(PORT_SELECT, 2, 1, &m);
        sd.write(DATA32_BLKLEN, 2, 0x200, &m);
        command(&mut sd, &m, 16, 512);
        command(&mut sd, &m, 17, 0);
        assert_eq!(
            sd.read(DATA32_IRQ, 2, &m) & 0x300,
            0x300,
            "not empty and full"
        );
        let mut got = Vec::new();
        for _ in 0..128 {
            got.extend_from_slice(&sd.read(DATA32_FIFO, 4, &m).to_le_bytes());
        }
        assert_eq!(got, nand[..512]);
        assert_eq!(sd.read(IRQ_STATUS, 4, &m) & 4, 4, "data end");
        // A single write is accepted, reports the data end, and leaves the image alone.
        let before = nand.clone();
        command(&mut sd, &m, 24, 0);
        for _ in 0..128 {
            sd.write(DATA32_FIFO, 4, 0xDEAD_BEEF, &m);
        }
        assert_eq!(sd.read(IRQ_STATUS, 4, &m) & 4, 4, "write data end");
        assert_eq!(nand, before, "writes are dropped, never persisted");
    }

    #[test]
    fn the_controller_state_round_trips_and_refuses_impossible_fifos() {
        let nand = nand_image();
        let cid = [0u8; 16];
        let sd_img = sd_image();
        let m = media(&nand, &cid, &sd_img);
        let mut sd = Sd::new(Some(0x5000_0000));
        command(&mut sd, &m, 16, 512);
        sd.write(DATA16_BLKLEN, 2, 0x200, &m);
        sd.write(DATA16_BLKCNT, 2, 1, &m);
        command(&mut sd, &m, 17, 0);
        let mut saved = Vec::new();
        sd.save(&mut saved);
        assert_eq!(saved.len(), Sd::STATE_LEN);
        let mut back = Sd::new(None);
        assert!(back.load(&saved));
        let mut again = Vec::new();
        back.save(&mut again);
        assert_eq!(again, saved, "byte-identical on a second save");
        assert_eq!(back.read(DATA16_FIFO, 2, &m), sd.read(DATA16_FIFO, 2, &m));
        assert!(!back.load(&saved[..Sd::STATE_LEN - 1]));
        let mut bad = saved.clone();
        bad[at_fifo16_len()] = 0xFF;
        bad[at_fifo16_len() + 1] = 0xFF;
        let mut other = Sd::new(None);
        assert!(
            !other.load(&bad),
            "a FIFO longer than its capacity is refused"
        );
    }

    fn at_fifo16_len() -> usize {
        1 + 4 + 4 + 4 + 4 + 2 + 2 + 2 + 4 + 2 + 16 + 4 + 4 + 2 + 4 + 2 + 2 + 2 + 2 + 2 + 4
    }
}
