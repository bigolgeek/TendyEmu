//! The RAM search (#48), shared by every core: a filter over the adapters' side-effect-free
//! `peek`. The watch list itself is [`tendy_core::watch`] — one model, also used by the NES crate's
//! watch tool — re-exported here so the panel and the search share one vocabulary.
//!
//! The search model is `crates/tendy-nes/src/watch.rs`'s slice-based search lifted to a stateful
//! one over the console's own `u32` bus, so the 24-bit and 32-bit cores search too. The read is
//! `Machine::debug_peek`, the debugger's documented side-effect-free read, so a search observes the
//! machine and never clocks it: no frame can change because of one.

pub use tendy_core::watch::{Row, WATCH_LIMIT, Watch};

/// Bytes one search covers: the 64 KiB block the memory cursor is in. `shortcut:` a wider console
/// searches that block rather than all of its space, which keeps one step to 65536 peeks; widen it
/// when a search over several megabytes is wanted.
pub const SPAN: u32 = 0x1_0000;

/// What one search step asks of an address, comparing its byte with the previous step's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// The address holds this value now (`== value`).
    Equal(u8),
    /// The address holds a value below this one (`< value`).
    Less(u8),
    /// The address holds a value above this one (`> value`).
    Greater(u8),
    /// The byte differs from the previous step's reading.
    Changed,
    /// The byte is the same as the previous step's reading.
    Unchanged,
}

impl Filter {
    /// Whether this filter needs an earlier reading. The value filters do not, so they can be the
    /// first step of a search.
    pub fn needs_previous(self) -> bool {
        matches!(self, Filter::Changed | Filter::Unchanged)
    }

    /// The predicate itself: `prev` is the previous step's reading (`None` on the first step).
    fn holds(self, prev: Option<u8>, now: u8) -> bool {
        match self {
            Filter::Equal(value) => now == value,
            Filter::Less(value) => now < value,
            Filter::Greater(value) => now > value,
            Filter::Changed => prev.is_some_and(|prev| prev != now),
            Filter::Unchanged => prev.is_some_and(|prev| prev == now),
        }
    }
}

/// One RAM search: the candidates left after the steps taken, and the byte each held then.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    start: u32,
    end: u32,
    candidates: Vec<u32>,
    values: Vec<u8>,
    step: u32,
    message: String,
}

impl Search {
    /// A search over the 64 KiB block holding `cursor`, clipped to the console's address space
    /// (`mask` has every bit of an address on, as the panel's has).
    pub fn new(cursor: u32, mask: u32) -> Search {
        let start = cursor & mask & !(SPAN - 1);
        let end = start.saturating_add(SPAN).min(mask.saturating_add(1));
        Search {
            start,
            end,
            candidates: Vec::new(),
            values: Vec::new(),
            step: 0,
            message: String::new(),
        }
    }

    /// One step: keeps the candidates whose byte satisfies `filter`, reads each through `peek`, and
    /// returns how many are left. On the first step every address in the region is a candidate, so
    /// a `Changed`/`Unchanged` first step is refused rather than reported as no hits.
    ///
    /// `peek` is `Machine::debug_peek`: an address it refuses (an I/O register, open bus) is dropped
    /// from the candidates, because a byte the debugger cannot read cannot be searched.
    pub fn step(&mut self, mut peek: impl FnMut(u32) -> Option<u8>, filter: Filter) -> usize {
        if self.step == 0 {
            if filter.needs_previous() {
                self.message = "start with a value: equal, less or greater".to_string();
                return 0;
            }
            self.candidates = (self.start..self.end).collect();
            self.values.clear();
        }
        let mut kept = Vec::new();
        let mut values = Vec::new();
        for (index, &addr) in self.candidates.iter().enumerate() {
            let Some(now) = peek(addr) else {
                continue;
            };
            let prev = self.values.get(index).copied();
            if filter.holds(prev, now) {
                kept.push(addr);
                values.push(now);
            }
        }
        self.message = format!("{} hit(s) after step {}", kept.len(), self.step + 1);
        self.candidates = kept;
        self.values = values;
        self.step += 1;
        self.candidates.len()
    }

    /// The region searched, `start..end`.
    pub fn region(&self) -> (u32, u32) {
        (self.start, self.end)
    }

    /// The addresses still standing, ascending.
    pub fn hits(&self) -> &[u32] {
        &self.candidates
    }

    /// The byte each hit held at the last step, aligned with [`Search::hits`].
    pub fn values(&self) -> &[u8] {
        &self.values
    }

    /// How many steps have been taken.
    pub fn step_count(&self) -> u32 {
        self.step
    }

    /// The last thing the search said.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Whether any step has run.
    pub fn is_active(&self) -> bool {
        self.step > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page whose index is its address, so a test can name the byte it changes.
    fn page<const N: usize>(bytes: [u8; N]) -> Vec<u8> {
        bytes.to_vec()
    }

    /// A search over `page`, where an address past the page reads as `None` like an I/O register.
    fn search(page: &[u8]) -> Search {
        let mut search = Search::new(0, 0x0F);
        search.end = page.len() as u32;
        search
    }

    #[test]
    fn an_equal_step_returns_every_address_holding_the_value() {
        let now = page([5, 0, 5, 1, 5, 0, 5, 1, 5, 0, 5, 1, 5, 0, 5, 1]);
        let mut search = search(&now);
        assert_eq!(
            search.step(|a| now.get(a as usize).copied(), Filter::Equal(5)),
            8
        );
        assert_eq!(
            search.hits(),
            &[0, 2, 4, 6, 8, 10, 12, 14],
            "every address, ascending"
        );
        assert_eq!(search.values()[0], 5);
        assert!(search.is_active());
        assert_eq!(search.message(), "8 hit(s) after step 1");
    }

    #[test]
    fn less_and_greater_are_open_intervals() {
        let ram: Vec<u8> = (0..0x10u8).collect();
        let mut less = search(&ram);
        assert_eq!(
            less.step(|a| ram.get(a as usize).copied(), Filter::Less(3)),
            3
        );
        assert_eq!(less.hits(), &[0, 1, 2]);
        let mut greater = search(&ram);
        assert_eq!(
            greater.step(|a| ram.get(a as usize).copied(), Filter::Greater(0x0C)),
            3
        );
        assert_eq!(greater.hits(), &[0x0D, 0x0E, 0x0F]);
    }

    #[test]
    fn a_search_narrows_in_steps_like_the_interactive_loop() {
        // A lives counter at 6 counts down 3 -> 2 -> 1 while a score at 10 climbs.
        let first = page([0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 7, 0, 0, 0, 0, 0]);
        let second = page([0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        let third = page([0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0, 0, 0]);
        let mut search = search(&first);
        assert_eq!(
            search.step(|a| first.get(a as usize).copied(), Filter::Equal(3)),
            1
        );
        assert_eq!(
            search.step(|a| second.get(a as usize).copied(), Filter::Changed),
            1
        );
        assert_eq!(
            search.step(|a| third.get(a as usize).copied(), Filter::Equal(1)),
            1
        );
        assert_eq!(search.hits(), &[6]);
        assert_eq!(search.values(), &[1]);
        assert_eq!(search.step_count(), 3);
    }

    #[test]
    fn unchanged_keeps_the_bytes_that_did_not_move() {
        let before = page([7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7]);
        let after = page([1, 7, 2, 7, 3, 7, 4, 7, 5, 7, 6, 7, 7, 7, 8, 7]);
        let mut search = search(&before);
        search.step(|a| before.get(a as usize).copied(), Filter::Equal(7));
        // Every odd address kept its 7, and so did 12 (`after[12]` is 7 as well).
        assert_eq!(
            search.step(|a| after.get(a as usize).copied(), Filter::Unchanged),
            9
        );
        assert_eq!(search.hits(), &[1, 3, 5, 7, 9, 11, 12, 13, 15]);
    }

    #[test]
    fn a_changed_or_unchanged_first_step_is_refused_not_reported_as_no_hits() {
        let ram = page([1, 2, 3, 4]);
        let mut search = search(&ram);
        assert_eq!(
            search.step(|a| ram.get(a as usize).copied(), Filter::Changed),
            0
        );
        assert_eq!(search.hits(), &[] as &[u32]);
        assert_eq!(search.step_count(), 0, "a refused step is not a step");
        assert_eq!(
            search.message(),
            "start with a value: equal, less or greater"
        );
    }

    #[test]
    fn an_unreadable_address_is_dropped_and_a_short_page_is_not_an_error() {
        // The page covers the region's first eight bytes; the rest read as I/O (`None`).
        let ram = page([9, 9, 9, 9, 9, 9, 9, 9]);
        let mut search = Search::new(0, 0x0F);
        search.end = 16;
        assert_eq!(
            search.step(|a| ram.get(a as usize).copied(), Filter::Equal(9)),
            8
        );
        assert_eq!(search.hits(), &[0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn the_region_is_the_block_holding_the_cursor_clipped_to_the_space() {
        // A 16-bit console: every cursor is in the one 64 KiB block.
        assert_eq!(Search::new(0xC123, 0xFFFF).region(), (0, 0x1_0000));
        // A 24-bit console: the cursor's own 64 KiB block, clipped at the top of the space.
        assert_eq!(
            Search::new(0x7E_1234, 0xFF_FFFF).region(),
            (0x7E_0000, 0x7F_0000)
        );
        let (start, end) = Search::new(0xFF_9000, 0xFF_FFFF).region();
        assert_eq!(start, 0xFF_0000);
        assert_eq!(end, 0x100_0000, "the end is exclusive and never wraps");
    }
}
