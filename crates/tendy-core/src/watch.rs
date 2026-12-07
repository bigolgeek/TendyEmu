//! The RAM watch list (#48): one model for the debugger panel and the NES crate's watch tool.
//!
//! A row is an address, the byte read at the latest poll and the byte before it. The list re-reads
//! every row through a closure the caller supplies, so the same model runs over any core's
//! side-effect-free peek: the panel passes `Machine::debug_peek`, the NES watch passes `Bus::peek`.
//!
//! Session state only: nothing here touches a machine or a save state, and no address is
//! normalised here — a core that folds mirrors does that in its own adapter.

use std::fmt;

/// Watched addresses the list holds before [`Watch::add`] starts refusing.
pub const WATCH_LIMIT: usize = 16;

/// One watched address: the byte from the latest poll and, once it has been read twice, the byte
/// before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    addr: u32,
    value: u8,
    previous: Option<u8>,
    seen: bool,
}

impl Row {
    /// The watched address.
    pub fn addr(&self) -> u32 {
        self.addr
    }

    /// The byte at the address in the latest poll.
    pub fn value(&self) -> u8 {
        self.value
    }

    /// The byte from the previous poll, if this address has been read at least twice.
    pub fn previous(&self) -> Option<u8> {
        self.previous
    }

    /// Whether the latest poll differs from the one before it.
    pub fn changed(&self) -> bool {
        self.previous.is_some_and(|prev| prev != self.value)
    }

    /// Records a reading; the first one is never a change.
    fn sample(&mut self, byte: u8) {
        self.previous = if self.seen { Some(self.value) } else { None };
        self.value = byte;
        self.seen = true;
    }
}

/// A list of watched addresses, in the order they were added, re-read on demand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Watch {
    rows: Vec<Row>,
}

impl Watch {
    /// An empty list.
    pub fn new() -> Watch {
        Watch::default()
    }

    /// Starts watching `addr`. False when it is already listed or the list is full.
    pub fn add(&mut self, addr: u32) -> bool {
        if self.rows.iter().any(|row| row.addr == addr) || self.rows.len() >= WATCH_LIMIT {
            return false;
        }
        self.rows.push(Row {
            addr,
            value: 0,
            previous: None,
            seen: false,
        });
        true
    }

    /// Stops watching `addr`; true when it had been listed.
    pub fn remove(&mut self, addr: u32) -> bool {
        let before = self.rows.len();
        self.rows.retain(|row| row.addr != addr);
        self.rows.len() != before
    }

    /// Drops every watched address.
    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many addresses are watched.
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// The readings, in the order the addresses were added.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Re-reads every watched address through `peek`; a row the read refuses keeps its last value.
    pub fn poll(&mut self, mut peek: impl FnMut(u32) -> Option<u8>) {
        for row in &mut self.rows {
            if let Some(byte) = peek(row.addr) {
                row.sample(byte);
            }
        }
    }

    /// Whether any address moved since the previous poll.
    pub fn any_changed(&self) -> bool {
        self.rows.iter().any(Row::changed)
    }
}

impl fmt::Display for Watch {
    /// One line, `$00A3=05 $00A4=2A*`: `$` and the address in the console's digits, the byte as two
    /// hex digits, and a `*` on every byte that moved since the previous poll.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, row) in self.rows.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            let mark = if row.changed() { '*' } else { ' ' };
            write!(f, "${:04X}={:02X}{mark}", row.addr, row.value)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_watch_list_adds_once_reads_the_latest_and_marks_the_moved() {
        let mut watch = Watch::new();
        assert!(watch.add(0x00A3));
        assert!(!watch.add(0x00A3), "already listed");
        for addr in 1..WATCH_LIMIT {
            assert!(watch.add(0x0100 + addr as u32));
        }
        assert_eq!(watch.len(), WATCH_LIMIT);
        assert!(!watch.add(0x0999), "the list is full");
        watch.clear();
        assert!(watch.is_empty());

        watch.add(0x00A3);
        let mut ram = vec![0u8; 0x200];
        watch.poll(|a| ram.get(a as usize).copied());
        assert!(!watch.rows()[0].changed(), "the first reading is no change");
        ram[0xA3] = 0x2A;
        watch.poll(|a| ram.get(a as usize).copied());
        assert!(watch.any_changed());
        assert_eq!(watch.rows()[0].value(), 0x2A);
        assert_eq!(watch.rows()[0].previous(), Some(0));
        assert_eq!(watch.to_string(), "$00A3=2A*");
        assert!(watch.remove(0x00A3));
        assert!(!watch.remove(0x00A3));
    }

    #[test]
    fn a_refused_read_keeps_the_watchs_last_value() {
        let mut watch = Watch::new();
        watch.add(0x10);
        watch.poll(|_| Some(0x11));
        watch.poll(|_| Some(0x5A));
        assert!(watch.any_changed());
        watch.poll(|_| None);
        assert_eq!(watch.rows()[0].value(), 0x5A);
        // The two readings that landed are still the pair a change is measured against.
        assert_eq!(watch.rows()[0].previous(), Some(0x11));
        assert!(watch.any_changed());
    }
}
