//! `IPCSYNC` and the two IPC FIFOs: the channels the two CPUs talk through.
//!
//! GBATEK, *DS Inter Process Communication*: both CPUs have `IPCSYNC` at `$04000180` and
//! `IPCFIFOCNT` at `$04000184`, `IPCFIFOSEND` at `$04000188` (write) and `IPCFIFORECV` at
//! `$04100000` (read) — the same addresses, each CPU's own registers, talking to the other.
//!
//! **`IPCSYNC` is a nibble each way.** Bits 8-11 are this CPU's output and appear in the other
//! CPU's bits 0-3; bit 13 (write-only) asks for an interrupt on the other CPU (its `IF` bit 16),
//! which bit 14 enables on the receiving side.
//!
//! **The FIFOs are sixteen words each way.** A word written to `IPCFIFOSEND` goes to the *other*
//! CPU's receive FIFO, and `IPCFIFORECV` takes it back out. Reading an empty FIFO returns zero (or
//! the last word received) and sets the error bit; writing a full one drops the word and sets it
//! too. The two IRQ sources are edge-triggered: `IF` bit 17 when this CPU's *send* FIFO becomes
//! empty with its IRQ enabled, and bit 18 when this CPU's *receive* FIFO becomes non-empty with its
//! IRQ enabled. With `IPCFIFOCNT` bit 15 clear, a write to send is ignored and a read of receive
//! returns the oldest word without taking it out.
//!
//! One [`Ipc`] holds both directions, indexed by the CPU that will *receive*, because that is the
//! direction the queues move in.

use std::collections::VecDeque;

use crate::bus::Side;

/// `IPCSYNC` bit 13: send an interrupt to the other CPU.
pub const SYNC_IRQ_SEND: u16 = 1 << 13;
/// `IPCSYNC` bit 14: accept the other CPU's interrupt.
pub const SYNC_IRQ_ENABLE: u16 = 1 << 14;
/// `IPCSYNC` bits 8-11: this CPU's output nibble.
pub const SYNC_OUTPUT: u16 = 0x0F00;
/// `IPCSYNC` bits 0-3: the other CPU's output, as this CPU reads it.
pub const SYNC_INPUT: u16 = 0x000F;

/// `IPCFIFOCNT` bit 0: the send FIFO is empty (read-only).
pub const SEND_EMPTY: u16 = 1 << 0;
/// Bit 1: the send FIFO is full (read-only).
pub const SEND_FULL: u16 = 1 << 1;
/// Bit 2: interrupt when the send FIFO becomes empty.
pub const SEND_IRQ: u16 = 1 << 2;
/// Bit 3: clear the send FIFO (write-only).
pub const SEND_CLEAR: u16 = 1 << 3;
/// Bit 8: the receive FIFO is empty (read-only).
pub const RECV_EMPTY: u16 = 1 << 8;
/// Bit 9: the receive FIFO is full (read-only).
pub const RECV_FULL: u16 = 1 << 9;
/// Bit 10: interrupt when the receive FIFO becomes non-empty.
pub const RECV_IRQ: u16 = 1 << 10;
/// Bit 14: a read of an empty FIFO or a write to a full one happened; write a 1 to acknowledge.
pub const ERROR: u16 = 1 << 14;
/// Bit 15: the FIFOs are enabled.
pub const ENABLE: u16 = 1 << 15;
/// The bits of `IPCFIFOCNT` a write can change; the status bits are the hardware's.
pub const CONTROL: u16 = SEND_IRQ | RECV_IRQ | ERROR | ENABLE;

/// How many words each FIFO holds.
pub const FIFO_WORDS: usize = 16;

/// The two FIFOs, one per receiving CPU.
pub struct Ipc {
    /// `fifo[n]` holds the words CPU `n` has not read yet — the other CPU's send FIFO.
    fifo: [VecDeque<u32>; 2],
    /// The last word each CPU took out, which a read of an empty FIFO returns.
    last: [u32; 2],
}

impl Default for Ipc {
    fn default() -> Self {
        Ipc::new()
    }
}

impl Ipc {
    pub fn new() -> Ipc {
        Ipc {
            fifo: [VecDeque::new(), VecDeque::new()],
            last: [0; 2],
        }
    }

    /// How many words wait for `side` to read.
    pub fn len(&self, side: Side) -> usize {
        self.fifo[side.index()].len()
    }

    /// True when `side` has nothing to read.
    pub fn is_empty(&self, side: Side) -> bool {
        self.fifo[side.index()].is_empty()
    }

    /// Queue a word for `to`; false when its FIFO is full.
    pub fn push(&mut self, to: Side, word: u32) -> bool {
        if self.len(to) == FIFO_WORDS {
            return false;
        }
        self.fifo[to.index()].push_back(word);
        true
    }

    /// Take the oldest word waiting for `side`.
    pub fn pop(&mut self, side: Side) -> Option<u32> {
        let word = self.fifo[side.index()].pop_front()?;
        self.last[side.index()] = word;
        Some(word)
    }

    /// The oldest word waiting for `side`, without taking it out.
    pub fn peek(&self, side: Side) -> Option<u32> {
        self.fifo[side.index()].front().copied()
    }

    /// The word `side` received last, which an empty read returns (GBATEK).
    pub fn last(&self, side: Side) -> u32 {
        self.last[side.index()]
    }

    /// Drop everything waiting for `side`.
    pub fn clear(&mut self, side: Side) {
        self.fifo[side.index()].clear();
    }

    /// The state of both queues, for the save container.
    pub fn save(&self, out: &mut Vec<u8>) {
        for queue in &self.fifo {
            out.push(queue.len() as u8);
            for word in queue {
                out.extend_from_slice(&word.to_le_bytes());
            }
            for _ in queue.len()..FIFO_WORDS {
                out.extend_from_slice(&0u32.to_le_bytes());
            }
        }
        for word in self.last {
            out.extend_from_slice(&word.to_le_bytes());
        }
    }

    /// Read back what [`Ipc::save`] wrote. `bytes` is longer than the block needs; the caller's
    /// cursor says where it starts.
    pub fn load(&mut self, bytes: &[u8], at: usize) -> Option<usize> {
        let mut at = at;
        for queue in &mut self.fifo {
            queue.clear();
            let len = usize::from(bytes[at]);
            at += 1;
            if len > FIFO_WORDS {
                return None;
            }
            for _ in 0..FIFO_WORDS {
                let word = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                at += 4;
                // Only the first `len` words are real; the padding is zero and stays behind.
                if queue.len() < len {
                    queue.push_back(word);
                }
            }
        }
        for slot in &mut self.last {
            *slot = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            at += 4;
        }
        Some(at)
    }
}

/// The bytes [`Ipc::save`] writes.
pub const SAVE_LEN: usize = 2 * (1 + FIFO_WORDS * 4) + 2 * 4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_sent_to_one_cpu_is_read_by_it_and_by_nobody_else() {
        let mut ipc = Ipc::new();
        assert!(ipc.push(Side::Arm7, 0x1234_5678));
        assert_eq!(ipc.len(Side::Arm7), 1);
        assert_eq!(ipc.len(Side::Arm9), 0, "the sending CPU has no copy");
        assert_eq!(ipc.pop(Side::Arm7), Some(0x1234_5678));
        assert_eq!(ipc.pop(Side::Arm7), None);
        assert_eq!(ipc.last(Side::Arm7), 0x1234_5678, "the empty read's value");
    }

    #[test]
    fn sixteen_words_fill_a_fifo_and_the_seventeenth_is_dropped() {
        let mut ipc = Ipc::new();
        for word in 0..FIFO_WORDS as u32 {
            assert!(ipc.push(Side::Arm9, word));
        }
        assert!(!ipc.push(Side::Arm9, 99));
        assert_eq!(ipc.len(Side::Arm9), FIFO_WORDS);
        for word in 0..FIFO_WORDS as u32 {
            assert_eq!(ipc.pop(Side::Arm9), Some(word));
        }
    }

    #[test]
    fn a_saved_fifo_comes_back_in_order() {
        let mut ipc = Ipc::new();
        for word in [7, 8, 9] {
            ipc.push(Side::Arm7, word);
        }
        ipc.pop(Side::Arm7);
        let mut bytes = Vec::new();
        ipc.save(&mut bytes);
        assert_eq!(bytes.len(), SAVE_LEN);

        let mut back = Ipc::new();
        assert_eq!(back.load(&bytes, 0), Some(SAVE_LEN));
        assert_eq!(back.len(Side::Arm7), 2);
        assert_eq!(back.pop(Side::Arm7), Some(8), "order survives");
        assert_eq!(back.pop(Side::Arm7), Some(9));
        assert_eq!(
            back.last(Side::Arm7),
            9,
            "a pop leaves its word behind for the empty read"
        );
    }
}
