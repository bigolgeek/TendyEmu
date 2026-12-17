//! The DS's eight timers: four on each CPU, prescalers, cascade, reload and overflow requests.
//!
//! GBATEK, *DS Timers*: "Same as GBA, except F = 33.513982 MHz (for both NDS9 and NDS7)". Each
//! timer has the GBA's two registers at `$0400010n` — a 16-bit reload/counter and a control word
//! (prescaler in bits 0-1, cascade in bit 2, overflow IRQ in bit 6, start in bit 7) — and the four
//! on one CPU chain through the cascade bit exactly as on the GBA, where a write to the reload
//! register does not touch the running counter, the reload value is copied in on an overflow or on
//! the start bit's 0-to-1 edge, and a read of the same address returns the *counter*.
//!
//! This is `tendy-gba`'s timer with the DS's clock and its 32-bit `IF` bits: the hardware is the
//! same, so the code is the same code. The clock is the ARM7's on both sides, which is why
//! [`crate::bus::Bus::tick`] halves the ARM9's cycle count before it gets here.

/// How many timers each CPU has.
pub const TIMER_COUNT: usize = 4;

/// `TM0CNT_L`'s offset in the I/O page.
pub const TIMER_BASE: usize = 0x100;
/// The stride from one timer's registers to the next: `TMnCNT_L`, `TMnCNT_H`.
pub const TIMER_STRIDE: usize = 4;

/// Control bits (GBATEK, *4000102h - TMxCNT_H*).
pub const PRESCALER_MASK: u16 = 0b11;
/// Bit 2: count the timer below instead of the clock.
pub const CASCADE: u16 = 1 << 2;
/// Bit 6: request an interrupt on overflow.
pub const IRQ: u16 = 1 << 6;
/// Bit 7: start/stop.
pub const START: u16 = 1 << 7;
/// The bits a write can change: 0-2, 6 and 7.
pub const CONTROL_MASK: u16 = PRESCALER_MASK | CASCADE | IRQ | START;

/// The prescaler divisors, in control bits 0-1 order: "0=F/1, 1=F/64, 2=F/256, 3=F/1024".
pub const PRESCALERS: [u32; TIMER_COUNT] = [1, 64, 256, 1024];
/// The same divisors as shifts, so the hot path divides by shifting and masks the remainder.
const PRESCALER_SHIFTS: [u32; TIMER_COUNT] = [0, 6, 8, 10];

/// One timer: the two registers a store can set, the counter a read returns, and the cycles it has
/// accumulated towards its next prescaled tick.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timer {
    /// `TMxCNT_L` as written: copied into `counter` on an overflow or a start edge.
    pub reload: u16,
    /// `TMxCNT_L` as read: what the timer has counted to.
    pub counter: u16,
    /// `TMxCNT_H`, masked to the bits that exist.
    pub control: u16,
    /// Clock ticks accumulated towards the next prescaled tick, always below the prescaler.
    pub sub: u32,
}

impl Timer {
    /// The divisor the control word selects.
    pub fn prescaler(&self) -> u32 {
        PRESCALERS[usize::from(self.control & PRESCALER_MASK)]
    }

    /// True while the start bit is set.
    pub fn running(&self) -> bool {
        self.control & START != 0
    }

    /// True when this timer counts the overflow of the timer below it, so the prescaler is ignored.
    pub fn cascaded(&self) -> bool {
        self.control & CASCADE != 0
    }

    /// True when an overflow asks for an interrupt.
    pub fn wants_irq(&self) -> bool {
        self.control & IRQ != 0
    }

    /// One store to `TMxCNT_L` or `TMxCNT_H`, from whichever byte of it was written.
    pub fn write8(&mut self, offset: usize, value: u8) {
        match offset & 3 {
            0 => self.reload = (self.reload & 0xFF00) | u16::from(value),
            1 => self.reload = (self.reload & 0x00FF) | (u16::from(value) << 8),
            2 => self.set_control((self.control & 0xFF00) | u16::from(value)),
            _ => self.set_control((self.control & 0x00FF) | (u16::from(value) << 8)),
        }
    }

    /// A store to the control word, with the start edge's side effect.
    fn set_control(&mut self, value: u16) {
        let was_running = self.running();
        self.control = value & CONTROL_MASK;
        // "The reload value is copied into the counter ... when the timer start bit becomes changed
        // from 0 to 1."
        if !was_running && self.running() {
            self.counter = self.reload;
            self.sub = 0;
        }
    }

    /// One byte of this timer's two registers, as a read of `TMxCNT_L`/`TMxCNT_H` returns it.
    pub fn read8(&self, offset: usize) -> u8 {
        match offset & 3 {
            0 => self.counter as u8,
            1 => (self.counter >> 8) as u8,
            2 => self.control as u8,
            _ => (self.control >> 8) as u8,
        }
    }

    /// Count `increments` clock ticks, returning how many times the counter overflowed.
    fn advance(&mut self, increments: u32) -> u32 {
        let room = u32::from(u16::MAX) - u32::from(self.counter);
        if increments <= room {
            self.counter += increments as u16;
            return 0;
        }
        // The first overflow happens when the counter passes `$FFFF`; after that the period is
        // `0x10000 - reload`, and the counter restarts at the reload value.
        let left = increments - room - 1;
        let period = 0x1_0000 - u32::from(self.reload);
        self.counter = self.reload.wrapping_add((left % period) as u16);
        1 + left / period
    }
}

/// One CPU's four timers, in the order the hardware chains them.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timers {
    pub t: [Timer; TIMER_COUNT],
}

impl Timers {
    /// Four stopped timers with every register zero.
    pub fn new() -> Timers {
        Timers::default()
    }

    /// One byte of a timer register, `offset` being `$100`-`$10F`'s offset in the I/O page.
    pub fn read8(&self, offset: usize) -> u8 {
        let index = (offset - TIMER_BASE) / TIMER_STRIDE;
        self.t[index].read8(offset - TIMER_BASE - index * TIMER_STRIDE)
    }

    /// One store to a timer register; `offset` as in [`Timers::read8`].
    pub fn write8(&mut self, offset: usize, value: u8) {
        let index = (offset - TIMER_BASE) / TIMER_STRIDE;
        self.t[index].write8(offset - TIMER_BASE - index * TIMER_STRIDE, value);
    }

    /// True for an I/O offset that belongs to a timer.
    pub fn owns(offset: usize) -> bool {
        (TIMER_BASE..TIMER_BASE + TIMER_COUNT * TIMER_STRIDE).contains(&offset)
    }

    /// Advance every running timer `ticks` clock cycles, returning the `IF` bits of the overflows
    /// that asked for an interrupt.
    #[inline]
    pub fn tick(&mut self, ticks: u32) -> u32 {
        if (self.t[0].control | self.t[1].control | self.t[2].control | self.t[3].control) & START
            == 0
        {
            // shortcut: every timer stopped, which is most of a frame's instructions; the loop
            // below costs a call's worth of prologue for a machine that has nothing to count.
            return 0;
        }
        // How many times each timer is told to count this tick. A cascaded timer is told the
        // number of times the one below it overflowed, which is why this is computed in order.
        let mut increments = [0u32; TIMER_COUNT];
        for (index, timer) in self.t.iter_mut().enumerate() {
            if !timer.running() || timer.cascaded() {
                continue;
            }
            timer.sub += ticks;
            let shift = PRESCALER_SHIFTS[usize::from(timer.control & PRESCALER_MASK)];
            increments[index] = timer.sub >> shift;
            timer.sub &= (1 << shift) - 1;
        }
        let mut flags = 0u32;
        for index in 0..TIMER_COUNT {
            let mut timer = self.t[index];
            if !timer.running() {
                continue;
            }
            let count = if timer.cascaded() {
                if index == 0 {
                    // GBATEK: "This function cannot be used for Timer 0"; a cascade bit there
                    // counts nothing.
                    continue;
                }
                increments[index - 1]
            } else {
                increments[index]
            };
            if count == 0 {
                continue;
            }
            let overflows = timer.advance(count);
            self.t[index] = timer;
            increments[index] = overflows;
            if overflows > 0 && timer.wants_irq() {
                flags |= 1 << (index as u32 + 3);
            }
        }
        flags
    }

    /// Clock ticks until a running timer would raise an overflow interrupt, or `u32::MAX` when
    /// no running chain has an interrupt enabled. A watcher above a cascade is followed down to
    /// the timer that clocks it, since only the overflow that reaches an IRQ-enabled timer
    /// changes `IF`.
    pub fn ticks_until_irq(&self) -> u32 {
        let mut soonest = u64::from(u32::MAX);
        for index in 0..TIMER_COUNT {
            let base = self.t[index];
            if !base.running() || base.cascaded() {
                continue;
            }
            let shift = PRESCALER_SHIFTS[usize::from(base.control & PRESCALER_MASK)];
            let mut level = index;
            loop {
                if self.t[level].wants_irq() {
                    // Invert the chain: how many overflows of each lower timer make this one
                    // overflow once, ending at the base timer's prescaled clock ticks.
                    let mut need = 1u64;
                    let mut l = level;
                    let increments = loop {
                        let t = self.t[l];
                        let room = u64::from(u16::MAX) - u64::from(t.counter);
                        let period = 0x1_0000 - u64::from(t.reload);
                        let inputs = room + 1 + (need - 1).saturating_mul(period);
                        if l == index {
                            break inputs;
                        }
                        need = inputs;
                        l -= 1;
                    };
                    let ticks = increments
                        .saturating_mul(1u64 << shift)
                        .saturating_sub(u64::from(base.sub));
                    soonest = soonest.min(ticks);
                }
                let next = level + 1;
                if next >= TIMER_COUNT {
                    break;
                }
                let above = self.t[next];
                if !above.running() || !above.cascaded() {
                    break;
                }
                level = next;
            }
        }
        soonest.min(u64::from(u32::MAX)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_started_timer_counts_at_its_prescaler_and_asks_for_its_overflow() {
        let mut timers = Timers::new();
        // Timer 0: /1, IRQ on, start; reload $FFFE, so the second tick overflows.
        timers.write8(TIMER_BASE, 0xFE);
        timers.write8(TIMER_BASE + 1, 0xFF);
        timers.write8(TIMER_BASE + 2, (START | IRQ) as u8);
        assert_eq!(
            timers.t[0].counter, 0xFFFE,
            "the start edge copies the reload"
        );

        assert_eq!(timers.tick(1), 0, "no overflow yet");
        assert_eq!(timers.t[0].counter, 0xFFFF);
        assert_eq!(timers.tick(1), 1 << 3, "timer 0's request, `IF` bit 3");
        assert_eq!(timers.t[0].counter, 0xFFFE, "the counter reloads");
    }

    #[test]
    fn the_prescaler_divides_the_clock_and_the_remainder_is_kept() {
        let mut timers = Timers::new();
        // Timer 1: /64, no IRQ, start; reload 0.
        timers.write8(TIMER_BASE + 4, 0);
        timers.write8(TIMER_BASE + 5, 0);
        timers.write8(TIMER_BASE + 6, (START | 1) as u8);
        timers.tick(63);
        assert_eq!(timers.t[1].counter, 0, "63 cycles is under one tick");
        timers.tick(1);
        assert_eq!(timers.t[1].counter, 1);
        timers.tick(64);
        assert_eq!(timers.t[1].counter, 2);
    }

    #[test]
    fn each_prescaler_takes_its_remainder_and_a_start_edge_clears_it() {
        for (bits, divisor) in PRESCALERS.into_iter().enumerate() {
            let control = TIMER_BASE + 2;
            // /1, /64, /256, /1024 in bits 0-1 order.
            let shift = [0u32, 6, 8, 10][bits];
            assert_eq!(
                1 << shift,
                divisor,
                "the shift table matches the prescalers"
            );
            let mut timers = Timers::new();
            timers.write8(TIMER_BASE, 0);
            timers.write8(TIMER_BASE + 1, 0);
            timers.write8(control, (START | bits as u16) as u8);

            timers.tick(divisor - 1);
            assert_eq!(timers.t[0].counter, 0, "{divisor}: under one tick");
            assert_eq!(timers.t[0].sub, divisor - 1, "{divisor}: remainder kept");
            timers.tick(1);
            assert_eq!(timers.t[0].counter, 1, "{divisor}: first tick lands");
            assert_eq!(timers.t[0].sub, 0, "{divisor}: remainder cleared");
            timers.tick(divisor * 3);
            assert_eq!(timers.t[0].counter, 4, "{divisor}: three ticks");
            assert_eq!(timers.t[0].sub, 0, "{divisor}: nothing left over");

            timers.write8(control, 0);
            timers.write8(control, (START | bits as u16) as u8);
            assert_eq!(timers.t[0].counter, 0, "{divisor}: reload on restart");
            assert_eq!(timers.t[0].sub, 0, "{divisor}: prescaler remainder cleared");
        }
    }

    #[test]
    fn a_cascade_counts_the_overflow_below_it() {
        let mut timers = Timers::new();
        // Timer 0: /1 from $FFFF, so it overflows on every tick.
        timers.write8(TIMER_BASE, 0xFF);
        timers.write8(TIMER_BASE + 1, 0xFF);
        timers.write8(TIMER_BASE + 2, START as u8);
        // Timer 1: cascade, start.
        timers.write8(TIMER_BASE + 4, 0);
        timers.write8(TIMER_BASE + 5, 0);
        timers.write8(TIMER_BASE + 6, (START | CASCADE) as u8);
        timers.tick(3);
        assert_eq!(
            timers.t[0].counter, 0xFFFF,
            "it reloads to $FFFF on every overflow"
        );
        assert_eq!(timers.t[1].counter, 3, "three overflows of timer 0");
    }

    #[test]
    fn the_control_word_keeps_only_its_own_bits() {
        let mut timers = Timers::new();
        timers.write8(TIMER_BASE + 3, 0xFF);
        assert_eq!(
            timers.t[0].control, 0,
            "the high byte holds no control bits"
        );
        timers.write8(TIMER_BASE + 2, 0xFF);
        assert_eq!(timers.t[0].control, CONTROL_MASK);
    }

    #[test]
    fn the_distance_to_an_irq_matches_the_tick_that_raises_it() {
        // Timer 0: /64, IRQ on, start, reload $FFFD: the start edge loads $FFFD, so three
        // prescaled ticks overflow it: one to reach $FFFE, one to $FFFF, one over.
        let mut timers = Timers::new();
        timers.write8(TIMER_BASE, 0xFD);
        timers.write8(TIMER_BASE + 1, 0xFF);
        timers.write8(TIMER_BASE + 2, (START | IRQ | 1) as u8);
        assert_eq!(
            timers.ticks_until_irq(),
            3 * 64,
            "three prescaled ticks at /64"
        );
        assert_eq!(timers.tick(3 * 64 - 1), 0, "one clock short");
        assert_eq!(timers.tick(1), 1 << 3, "the predicted clock overflows");
        // A base timer without IRQ feeding a cascaded watcher is followed down the chain:
        // timer 0 /1 from $FFFF overflows every tick; timer 1 cascaded from reload $FFFE needs
        // two overflows below to overflow once.
        let mut timers = Timers::new();
        timers.write8(TIMER_BASE, 0xFF);
        timers.write8(TIMER_BASE + 1, 0xFF);
        timers.write8(TIMER_BASE + 2, START as u8);
        timers.write8(TIMER_BASE + 4, 0xFE);
        timers.write8(TIMER_BASE + 5, 0xFF);
        timers.write8(TIMER_BASE + 6, (START | CASCADE | IRQ) as u8);
        assert_eq!(timers.ticks_until_irq(), 2, "two overflows below");
        assert_eq!(timers.tick(1), 0);
        assert_eq!(timers.tick(1), 1 << 4, "timer 1's request");
        // No IRQ bit anywhere: no interrupt event to predict.
        let mut timers = Timers::new();
        timers.write8(TIMER_BASE + 2, START as u8);
        assert_eq!(timers.ticks_until_irq(), u32::MAX);
    }
}
