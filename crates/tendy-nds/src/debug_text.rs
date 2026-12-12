//! The no$gba debug text ports and the `mov r12,r12` message opcode.
//!
//! GBATEK, *DS Debug Registers*: at `$04FFFA00` the emulator answers sixteen bytes of identification
//! ("no$gba v2.7", space-padded); `$04FFFA10` takes a string, `$04FFFA14` the same with `%param%`
//! substitution, `$04FFFA18` that plus a linefeed, and `$04FFFA1C` a single character;
//! `$04FFFA20` reads the clock cycle count. libnds sends its `nocashMessage` text here.
//!
//! The other half is the message opcode: `mov r12,r12`, then a branch over a data block that starts
//! with the halfword `'dd'` (`$6464`), a reserved halfword, and then the ASCII text, terminated by a
//! zero byte or by the branch destination. On hardware the message does nothing but waste the
//! branch; here it appends its text to the same buffer as the ports.
//!
//! **What is not here.** `%param%` substitution (the register and cycle values no$gba prints) is
//! skipped: the text is kept as written, which is what a PASS/FAIL line needs. A message longer
//! than no$gba's 120 bytes is cut there.

/// The identification string's first byte; the block runs to `$04FFFA40`.
pub const BASE: u32 = 0x04FF_FA00;
/// Just past the last port.
pub const END: u32 = 0x04FF_FA40;

/// The identification text, padded with spaces to sixteen bytes (GBATEK's example).
pub const IDENTITY: &[u8; 16] = b"no$gba v2.7     ";

/// The longest message [`DebugText::message`] will take from a `mov r12,r12` block.
const MESSAGE_LIMIT: usize = 120;

/// The `'dd'` halfword that marks a data block as a message.
pub const MESSAGE_ID: u16 = 0x6464;

/// The text of a `mov r12,r12` message block whose `'dd'` halfword sits at `message_at`.
///
/// `read` is a halfword read of the address space the block lives in, so the caller decides whose
/// map it is. The text runs to a zero byte or to no$gba's 120-byte limit.
pub fn message(mut read: impl FnMut(u32) -> u16, message_at: u32) -> Option<String> {
    if read(message_at) != MESSAGE_ID {
        return None;
    }
    let mut text = String::new();
    let mut at = message_at + 4;
    for _ in 0..MESSAGE_LIMIT {
        for byte in [read(at) as u8, (read(at) >> 8) as u8] {
            if byte == 0 {
                return (!text.is_empty()).then_some(text);
            }
            text.push(char::from(byte));
        }
        at += 2;
    }
    (!text.is_empty()).then_some(text)
}

/// The buffer the ports and the message opcode write into.
#[derive(Default)]
pub struct DebugText {
    buffer: String,
}

impl DebugText {
    pub fn new() -> DebugText {
        DebugText::default()
    }

    /// A read of the port region: the identity bytes, the clock count, or zero.
    pub fn read(&self, addr: u32, cycles: u64) -> Option<u8> {
        if !(BASE..END).contains(&addr) {
            return None;
        }
        let offset = addr - BASE;
        Some(match offset {
            0x00..=0x0F => IDENTITY[offset as usize],
            0x20..=0x27 => (cycles >> (8 * (offset - 0x20))) as u8,
            _ => 0,
        })
    }

    /// A write to the port region. The four string ports append the bytes of `value` up to the
    /// first zero, which is what makes a byte store, a halfword store and a word store all mean
    /// "these characters".
    pub fn write(&mut self, addr: u32, width: u32, value: u32) -> bool {
        if !(BASE..END).contains(&addr) {
            return false;
        }
        let offset = addr - BASE;
        let bytes = value.to_le_bytes();
        let take = match offset {
            0x10 | 0x14 | 0x18 => width.min(4) as usize,
            // The character port takes one byte whatever the store's width.
            0x1C => 1,
            _ => return true,
        };
        let mut linefeed = false;
        for byte in &bytes[..take] {
            if *byte == 0 {
                break;
            }
            self.buffer.push(char::from(*byte));
            linefeed |= offset == 0x18;
        }
        if linefeed {
            self.buffer.push('\n');
        }
        true
    }

    /// Append text the machine produced outside the ports (the message opcode).
    pub fn push_str(&mut self, text: &str) {
        self.buffer.push_str(text);
    }

    /// The text captured since the last call, or `None` when nothing arrived.
    pub fn take(&mut self) -> Option<String> {
        if self.buffer.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.buffer))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_and_the_clock_answer_reads() {
        let text = DebugText::new();
        let identity: Vec<u8> = (0..16).map(|n| text.read(BASE + n, 0).unwrap()).collect();
        assert_eq!(&identity, IDENTITY);
        let cycles = 0x1234_5678_9ABC_DEF0;
        assert_eq!(text.read(BASE + 0x20, cycles).unwrap(), 0xF0);
        assert_eq!(text.read(BASE + 0x27, cycles).unwrap(), 0x12);
        assert_eq!(text.read(BASE + 0x30, 0), Some(0));
        assert_eq!(text.read(BASE - 1, 0), None, "outside the ports");
    }

    #[test]
    fn the_string_ports_take_bytes_halfwords_and_words() {
        let mut text = DebugText::new();
        text.write(BASE + 0x10, 1, u32::from(b'h'));
        text.write(BASE + 0x10, 2, 0x6968);
        text.write(BASE + 0x10, 4, 0x6C6C_6568);
        text.write(BASE + 0x10, 4, 0x0000_006F); // the zero stops the word after 'o'
        assert_eq!(text.take().unwrap(), "hhihello");
        assert_eq!(text.take(), None, "the buffer is cleared on read");
    }

    #[test]
    fn the_linefeed_port_adds_a_newline_and_the_char_port_takes_one_byte() {
        let mut text = DebugText::new();
        text.write(BASE + 0x18, 2, 0x4B4F);
        text.write(BASE + 0x1C, 4, 0x0000_0021);
        assert_eq!(text.take().unwrap(), "OK\n!");
    }

    #[test]
    fn a_message_block_gives_up_its_text() {
        let bytes = [0x6464u16, 0, 0x6968, 0x000A];
        let read = |at: u32| bytes[((at - 0x100) / 2) as usize];
        assert_eq!(message(read, 0x100).unwrap(), "hi\n");
        assert_eq!(message(|_| 0x1234, 0x100), None, "the 'dd' id is checked");
        assert_eq!(
            message(|_| 0, 0x100),
            None,
            "a zero-length block is no text"
        );
    }
}
