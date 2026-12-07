//! RAM search and RAM watch: find a variable by watching what its byte does.
//!
//! Both tools sit on the same read-only path: [`SysBus::peek`](crate::cpu::Bus::peek), the bus's
//! documented side-effect-free byte read ("for debugger snapshots and disassembly"). It observes
//! RAM and never clocks the bus, so a frontend can call it between frames without perturbing
//! CPU/PPU/APU timing. (`Bus::read` would be the wrong call here - it advances the machine, which
//! is exactly what a debugger must not do.) Search steps take plain slices, so a frontend can also
//! search a snapshot it kept from an earlier frame.
//!
//! * [`search_between`] / [`narrow_between`] filter addresses by what their byte does: equal to,
//!   below, or above a target value, changed, or unchanged. Start broad (first snapshot, "equal to
//!   the number of lives you can see"), then narrow each later snapshot until one address is left,
//!   the interactive loop a RAM search tool drives. This is the one RAM search in the crate:
//!   the raw-RAM cheat tools in [`crate::cheats`] drive the same [`Condition`] and the same
//!   narrowing step over a snapshot they kept, instead of a second vocabulary of their own.
//! * [`RamWatch`] holds a list of addresses, re-reads them on every [`RamWatch::poll`] (one poll
//!   per frame) and formats the list as one console line, marking the bytes that moved.
//!
//! Neither tool keeps state inside the emulator: a snapshot is an `&[u8]` the caller owns, and a
//! watch list belongs to the frontend session, so nothing here touches save states.

use std::fmt;

use crate::bus::SysBus;
use crate::cpu::Bus;

/// What a search step asks of one address, comparing the same address across two snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    /// The address holds this value now (`== target`).
    Equal(u8),
    /// The address holds a value below this one now (`< target`).
    Less(u8),
    /// The address holds a value above this one now (`> target`).
    Greater(u8),
    /// The value differs between the two snapshots.
    Changed,
    /// The value is the same in both snapshots (`not changed`).
    NotChanged,
}

impl Condition {
    /// Whether this condition looks at the earlier snapshot at all. `Equal`, `Less` and `Greater`
    /// do not, so the first step of a search can be run against a single snapshot.
    pub fn needs_previous(self) -> bool {
        matches!(self, Condition::Changed | Condition::NotChanged)
    }

    /// The predicate itself: `prev` is the byte in the earlier snapshot, `now` the later one. The
    /// one comparison match, shared by a full search and every narrowing step.
    fn holds(self, prev: u8, now: u8) -> bool {
        match self {
            Condition::Equal(target) => now == target,
            Condition::Less(target) => now < target,
            Condition::Greater(target) => now > target,
            Condition::Changed => now != prev,
            Condition::NotChanged => now == prev,
        }
    }
}

/// A first or full search step: every address whose byte satisfies `condition` across `prev` and
/// `now`, in ascending address order. The two snapshots are indexed by RAM address (`$0000` onward,
/// i.e. an index into the 2KB page); only the addresses both snapshots cover are searched, so a
/// short synthetic page in a test cannot index out of bounds.
pub fn search_between(prev: &[u8], now: &[u8], condition: Condition) -> Vec<u16> {
    let len = prev.len().min(now.len());
    let mut hits = Vec::new();
    for idx in 0..len {
        if condition.holds(prev[idx], now[idx]) {
            hits.push(idx as u16);
        }
    }
    hits
}

/// A narrowing step: keep the candidates whose byte satisfies `condition` across `prev` and `now`.
/// Candidates keep the order they were given in, so a list built by [`search_between`] (ascending)
/// stays ascending through the whole search. Addresses outside the snapshots are dropped.
pub fn narrow_between(
    prev: &[u8],
    now: &[u8],
    candidates: &[u16],
    condition: Condition,
) -> Vec<u16> {
    let len = prev.len().min(now.len());
    let mut hits = Vec::new();
    for &addr in candidates {
        let idx = usize::from(addr);
        if idx < len && condition.holds(prev[idx], now[idx]) {
            hits.push(addr);
        }
    }
    hits
}

/// One watched address: the shared [`tendy_core::watch::Row`], under the name this crate has always
/// exported.
pub use tendy_core::watch::Row as WatchRow;

use tendy_core::watch::Watch;

/// A list of watched addresses over this bus: the shared [`Watch`] model
/// ([`tendy_core::watch`]) with the NES's own address rule. Any RAM mirror (`$0010`, `$0810`,
/// `$1010`, `$1810`) is one row, and an address outside work RAM (`$0000-$1FFF`) is refused rather
/// than masked: [`SysBus::ram_index`](crate::bus::SysBus::ram_index) rejects it, because folding
/// `$2004` into the 2KB page would silently watch a different guest address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RamWatch(Watch);

impl RamWatch {
    /// An empty watch list.
    pub fn new() -> RamWatch {
        RamWatch(Watch::new())
    }

    /// Start watching `addr` (any RAM mirror: `$0010`, `$0810`, `$1010`, `$1810` are the same
    /// byte). Returns true when it was added: false when it was already on the list, when the
    /// address is outside work RAM (`$0000-$1FFF`), or when the list is full
    /// ([`tendy_core::watch::WATCH_LIMIT`]).
    pub fn add(&mut self, addr: u16) -> bool {
        SysBus::ram_index(addr).is_some_and(|idx| self.0.add(idx as u32))
    }

    /// Stop watching `addr` (in any of its mirrors); returns true when it had been watched.
    pub fn remove(&mut self, addr: u16) -> bool {
        SysBus::ram_index(addr).is_some_and(|idx| self.0.remove(idx as u32))
    }

    /// Drop every watched address.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many addresses are watched.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The watched addresses, in the order they were added.
    pub fn addrs(&self) -> impl Iterator<Item = u16> + '_ {
        self.0.rows().iter().map(|row| row.addr() as u16)
    }

    /// The current readings, in the order the addresses were added.
    pub fn rows(&self) -> &[WatchRow] {
        self.0.rows()
    }

    /// Re-read every watched address through the bus's side-effect-free
    /// [`peek`](crate::cpu::Bus::peek) - the public read API a debugger may use between frames.
    /// Call once per frame: that repetition is what makes the list a per-frame view. A row the bus
    /// will not peek keeps its last reading.
    pub fn poll(&mut self, bus: &mut SysBus) -> &[WatchRow] {
        self.0.poll(|addr| bus.peek(addr as u16));
        self.0.rows()
    }

    /// The same poll over a page indexed by RAM address: a `cheat_snapshot` kept from an earlier
    /// frame, or a synthetic page in a test. Rows the slice does not cover keep their last reading.
    pub fn poll_snapshot(&mut self, page: &[u8]) -> &[WatchRow] {
        self.0.poll(|addr| page.get(addr as usize).copied());
        self.0.rows()
    }

    /// Whether any address moved since the previous poll.
    pub fn any_changed(&self) -> bool {
        self.0.any_changed()
    }
}

impl fmt::Display for RamWatch {
    /// One line, `$0043=07 $0044=2A*`: `$` and the address in uppercase hex, the value as two hex
    /// digits, and a `*` on every byte that moved since the previous poll.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic 16-byte page: index = address, so a test can name the byte it changes.
    fn page(bytes: [u8; 16]) -> Vec<u8> {
        bytes.to_vec()
    }

    fn watched(watch: &RamWatch) -> Vec<(u32, u8)> {
        watch
            .rows()
            .iter()
            .map(|row| (row.addr(), row.value()))
            .collect()
    }

    #[test]
    fn equal_search_returns_every_address_holding_the_value() {
        let now = page([5, 0, 5, 1, 5, 0, 5, 1, 5, 0, 5, 1, 5, 0, 5, 1]);
        assert_eq!(
            search_between(&now, &now, Condition::Equal(5)),
            vec![0, 2, 4, 6, 8, 10, 12, 14]
        );
        assert_eq!(
            search_between(&now, &now, Condition::Equal(1)),
            vec![3, 7, 11, 15]
        );
        assert!(search_between(&now, &now, Condition::Equal(9)).is_empty());
    }

    #[test]
    fn changed_search_returns_only_the_bytes_that_moved() {
        let before = page([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        let after = page([0, 9, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        assert_eq!(search_between(&before, &after, Condition::Changed), vec![1]);
        // 9 -> 9 did not move even though the value is 9 in both.
        assert_eq!(
            search_between(&before, &after, Condition::NotChanged),
            vec![0, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
        );
    }

    #[test]
    fn a_search_narrows_in_steps_like_the_interactive_loop() {
        // A lives counter at $06 counts down 3 -> 2 -> 1 while a score at $0C climbs and a
        // frame timer at $0A flips every frame.
        let first = page([0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 7, 0, 0, 0, 0, 0]);
        let second = page([0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        let third = page([0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0, 0, 0]);

        let candidates = search_between(&first, &first, Condition::Equal(3));
        assert_eq!(candidates, vec![6]);
        let candidates = narrow_between(&first, &second, &candidates, Condition::Changed);
        assert_eq!(candidates, vec![6]);
        let candidates = narrow_between(&second, &third, &candidates, Condition::Equal(1));
        assert_eq!(candidates, vec![6]);
    }

    #[test]
    fn narrow_keeps_the_candidate_order_and_drops_bad_addresses() {
        let before = page([7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7]);
        let after = page([1, 7, 2, 7, 3, 7, 4, 7, 5, 7, 6, 7, 7, 7, 8, 7]);
        // Candidates deliberately out of address order, plus two outside the snapshot.
        let candidates = [9u16, 2, 0, 40, 6, 4];
        assert_eq!(
            narrow_between(&before, &after, &candidates, Condition::Changed),
            vec![2, 0, 6, 4]
        );
        // `not changed` keeps the one that stayed at 7 - including the out-of-range 40? No:
        // an address the snapshot cannot cover is dropped whatever the condition.
        assert_eq!(
            narrow_between(&before, &after, &candidates, Condition::NotChanged),
            vec![9]
        );
    }

    #[test]
    fn mismatched_snapshot_lengths_search_the_common_prefix() {
        let before = vec![1u8, 2, 3, 4];
        let after = vec![1u8, 9, 3];
        assert_eq!(search_between(&before, &after, Condition::Changed), vec![1]);
        assert_eq!(
            search_between(&before, &after, Condition::Equal(3)),
            vec![2]
        );
        // Address 3 exists only in the longer snapshot.
        assert_eq!(
            narrow_between(&before, &after, &[3], Condition::NotChanged),
            Vec::<u16>::new()
        );
    }

    #[test]
    fn only_changed_and_not_changed_need_an_earlier_snapshot() {
        assert!(!Condition::Equal(0).needs_previous());
        assert!(!Condition::Less(0).needs_previous());
        assert!(!Condition::Greater(0).needs_previous());
        assert!(Condition::Changed.needs_previous());
        assert!(Condition::NotChanged.needs_previous());
    }

    /// The three target relations the cheat search used to own: one `Condition`, one
    /// predicate, over the whole snapshot.
    #[test]
    fn equal_less_and_greater_pin_every_relation() {
        // Synthetic snapshot: ram[a] = a & 0xFF makes every relation easy to pin.
        let ram: Vec<u8> = (0..0x100u32).map(|a| a as u8).collect();
        // == 0x20: only one address.
        assert_eq!(
            search_between(&ram, &ram, Condition::Equal(0x20)),
            vec![0x0020]
        );
        // < 0x03: the first three addresses, nothing between them.
        assert_eq!(
            search_between(&ram, &ram, Condition::Less(0x03)),
            vec![0x0000, 0x0001, 0x0002]
        );
        // > 0xFD: the top two.
        assert_eq!(
            search_between(&ram, &ram, Condition::Greater(0xFD)),
            vec![0x00FE, 0x00FF]
        );
        // The target itself sits in neither open interval, so 0x20 is in neither list.
        let less = search_between(&ram, &ram, Condition::Less(0x20));
        let greater = search_between(&ram, &ram, Condition::Greater(0x20));
        assert!(!less.contains(&0x0020));
        assert!(!greater.contains(&0x0020));
        assert_eq!(less.len(), 0x20);
        assert_eq!(greater.len(), 0xFF - 0x20);
        // An impossible value leaves the candidate list empty (a valid search step).
        assert_eq!(
            search_between(&[0u8; 0x0800], &[0u8; 0x0800], Condition::Equal(0x01)),
            Vec::<u16>::new()
        );
    }

    /// A target relation narrows a candidate list between snapshots, like every other condition.
    #[test]
    fn a_target_relation_narrows_a_candidate_list_between_snapshots() {
        // Frame N: three addresses hold the live value.
        let frame_n = [0x00, 0x40, 0x40, 0x40, 0xFF];
        let candidates = search_between(&frame_n, &frame_n, Condition::Equal(0x40));
        assert_eq!(candidates, vec![1, 2, 3]);
        // Frame N+1: the real live value moved on; only one candidate followed it.
        let frame_n1 = [0x00, 0x41, 0x09, 0x40, 0xFF];
        let kept = narrow_between(&frame_n, &frame_n1, &candidates, Condition::Equal(0x41));
        assert_eq!(kept, vec![1]);
        // A further Less step narrows again with the same list shape.
        assert_eq!(
            narrow_between(&frame_n1, &frame_n1, &kept, Condition::Less(0x80)),
            vec![1]
        );
    }

    /// An address the snapshots cannot cover is dropped whatever the condition.
    #[test]
    fn narrowing_drops_addresses_outside_the_snapshot() {
        let ram = [0x00u8; 4];
        let hits = narrow_between(&ram, &ram, &[0, 1, 0x0800], Condition::Equal(0x00));
        assert_eq!(hits, vec![0, 1]);
    }

    #[test]
    fn adding_mirrors_watches_one_row() {
        let mut watch = RamWatch::new();
        assert!(watch.add(0x0010));
        assert!(!watch.add(0x0810));
        assert!(!watch.add(0x1010));
        assert!(!watch.add(0x1810));
        assert_eq!(watch.addrs().collect::<Vec<_>>(), vec![0x0010]);
        assert_eq!(watch.len(), 1);
    }

    #[test]
    fn addresses_outside_work_ram_are_refused_rather_than_masked() {
        let mut watch = RamWatch::new();
        // $2004 must not fold onto $0004: that is the PPU's OAMDATA, not RAM.
        assert!(!watch.add(0x2004));
        assert!(!watch.add(0x4014));
        assert!(!watch.add(0x8000));
        assert!(watch.is_empty());
        assert!(!watch.remove(0x2004));
    }

    #[test]
    fn the_first_poll_reports_no_change() {
        let mut watch = RamWatch::new();
        watch.add(0x0004);
        let page = [0, 0, 0, 0, 0x2A, 0, 0, 0];
        watch.poll_snapshot(&page);
        let row = watch.rows()[0];
        assert_eq!(row.value(), 0x2A);
        assert_eq!(row.previous(), None);
        assert!(!row.changed());
        assert!(!watch.any_changed());
    }

    #[test]
    fn later_polls_flag_only_the_bytes_that_moved() {
        let mut watch = RamWatch::new();
        watch.add(0x0001);
        watch.add(0x0002);
        watch.poll_snapshot(&[0, 0x11, 0x22, 0]);
        watch.poll_snapshot(&[0, 0x11, 0x23, 0]);
        assert!(!watch.rows()[0].changed());
        assert!(watch.rows()[1].changed());
        assert_eq!(watch.rows()[1].previous(), Some(0x22));
        assert_eq!(watch.rows()[1].value(), 0x23);
        assert!(watch.any_changed());
        // A poll with no movement clears the mark.
        watch.poll_snapshot(&[0, 0x11, 0x23, 0]);
        assert!(!watch.any_changed());
    }

    #[test]
    fn display_marks_moved_bytes_and_pads_clean_ones() {
        let mut watch = RamWatch::new();
        watch.add(0x0043);
        watch.add(0x0044);
        watch.poll_snapshot(&[0; 0x100]);
        watch.poll_snapshot(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // Unchanged bytes keep their trailing slot, so the columns line up frame to frame.
        assert_eq!(watch.to_string(), "$0043=00  $0044=00 ");
    }

    #[test]
    fn display_shows_the_new_value_with_a_star() {
        let mut watch = RamWatch::new();
        watch.add(0x0001);
        let mut page = vec![0u8; 8];
        watch.poll_snapshot(&page);
        page[1] = 0x2A;
        watch.poll_snapshot(&page);
        assert_eq!(watch.to_string(), "$0001=2A*");
    }

    #[test]
    fn rows_added_after_the_first_poll_start_unmarked() {
        let mut watch = RamWatch::new();
        watch.add(0x0000);
        let mut page = vec![0u8; 8];
        watch.poll_snapshot(&page);
        page[3] = 0x55;
        watch.poll_snapshot(&page);
        watch.add(0x0003);
        // A brand-new row has not been read twice, so it cannot be a change yet.
        assert!(!watch.any_changed());
        watch.poll_snapshot(&page);
        assert!(!watch.any_changed());
        page[3] = 0x56;
        watch.poll_snapshot(&page);
        assert!(watch.rows()[1].changed());
    }

    #[test]
    fn removing_and_clearing_addresses_works_through_mirrors() {
        let mut watch = RamWatch::new();
        watch.add(0x0004);
        watch.add(0x0006);
        assert!(watch.remove(0x0804));
        assert!(!watch.remove(0x0804));
        assert_eq!(watch.addrs().collect::<Vec<_>>(), vec![0x0006]);
        watch.clear();
        assert!(watch.is_empty());
        assert_eq!(watched(&watch), Vec::new());
    }
}
