// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/.
//! The V810's on-chip timer (`02-virtual-boy.md` §2): a 16-bit down-counter that reloads from
//! its reload register and raises the timer interrupt when it reaches zero.
//!
//! Upstream packed the TCR control register through `tartan_bitfield`; plain masks do the same
//! job with no dependency, the way `psw.rs` replaced `bitvec`. The deferred-interrupt and
//! level-triggered behaviour are the port's.

use crate::state::{StateError, StateReader, StateWriter};

/// The timer ticks at the minimum interval of 20 µs, or every fifth one (100 µs), both counted
/// in V810 clock cycles. 20 µs at 20 MHz is 400 cycles.
const MIN_INTERVAL_CYCLES: usize = 20 * crate::CYCLES_PER_US;

pub struct Timer {
    reload: u16,
    counter: u16,

    enabled: bool,
    did_zero: bool,
    interrupt_enabled: bool,
    /// If true, 20us timer. If false, 100us timer
    timer_interval: bool,

    tick_interval_counter: usize,

    /// The current tick state of the timer, 0-4. Setting the value to 0 is a 100us tick
    tick_20us_counter: usize,

    /// Reload value was set to zero by software, interrupt is queued to next tick
    deferred_interrupt: bool,

    /// Tracks whether an interrupt is pending (level-triggered behavior)
    interrupt_pending: bool,
}

/// The TCR control register: bit 0 timer enable, bit 1 zero status (read-only), bit 2 zero-status
/// clear (write-only), bit 3 interrupt enable, bit 4 interval (1 = 20 µs, 0 = 100 µs).
#[derive(Clone, Copy)]
struct Tcr(u8);

impl Tcr {
    const ENABLED: u8 = 1 << 0;
    const DID_ZERO: u8 = 1 << 1;
    const DID_ZERO_CLEAR: u8 = 1 << 2;
    const INTERRUPT_ENABLED: u8 = 1 << 3;
    const INTERVAL_20US: u8 = 1 << 4;

    fn enabled(self) -> bool {
        self.0 & Self::ENABLED != 0
    }

    fn did_zero_clear(self) -> bool {
        self.0 & Self::DID_ZERO_CLEAR != 0
    }

    fn interrupt_enabled(self) -> bool {
        self.0 & Self::INTERRUPT_ENABLED != 0
    }

    fn timer_interval(self) -> bool {
        self.0 & Self::INTERVAL_20US != 0
    }

    fn set(&mut self, bit: u8, value: bool) {
        if value {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }
}

impl Timer {
    pub fn new() -> Self {
        Timer {
            reload: 0,
            counter: 0xFFFF,
            enabled: false,
            did_zero: false,
            interrupt_enabled: false,
            timer_interval: false,
            tick_interval_counter: 0,
            tick_20us_counter: 0,
            deferred_interrupt: false,
            interrupt_pending: false,
        }
    }

    pub fn get_counter(&self) -> u16 {
        self.counter
    }

    pub fn set_reload(&mut self, reload_half: u8, upper: bool) {
        if upper {
            self.reload = ((reload_half as u16) << 8) | (self.reload & 0xFF);
        } else {
            self.reload = (self.reload & 0xFF00) | (reload_half as u16);
        }

        if self.enabled && self.reload == 0 {
            self.deferred_interrupt = true;
        }

        // Reset counter to current reload
        self.counter = self.reload;
        // Reset timer tick count
        // "When either register is written, the entire 16-bit value will be loaded into the counter and reset the current timer tick to the beginning of its wait interval."
        self.tick_interval_counter = 0;
    }

    pub fn get_config(&self) -> u8 {
        // TCR Timer control register
        // Default all bits to set
        let mut value = Tcr(0xFF);

        value.set(Tcr::ENABLED, self.enabled);
        value.set(Tcr::DID_ZERO, self.did_zero);
        value.set(Tcr::INTERRUPT_ENABLED, self.interrupt_enabled);
        value.set(Tcr::INTERVAL_20US, self.timer_interval);

        value.0
    }

    pub fn set_config(&mut self, value: u8) {
        let value = Tcr(value);

        let prev_enabled = self.enabled;
        self.enabled = value.enabled();

        // Z-Stat-Clr only clears did_zero when:
        // - Timer was already disabled, OR
        // - Timer is staying enabled AND counter is non-zero
        // If we're disabling the timer in this set, do not clear
        if value.did_zero_clear() && (!prev_enabled || (self.enabled && self.counter != 0)) {
            self.did_zero = false;
        }

        // Clear interrupt pending if did_zero was cleared or interrupt is being disabled
        if !self.did_zero || !value.interrupt_enabled() {
            self.interrupt_pending = false;
        }

        self.interrupt_enabled = value.interrupt_enabled();

        let new_timer_interval = value.timer_interval();

        // When switching from 100us to 20us, if internal 20us counter isn't at 0, decrement timer
        if !self.timer_interval && new_timer_interval && self.tick_20us_counter != 0 {
            self.tick(true);
        }

        self.timer_interval = new_timer_interval;
    }

    /// Appends the timer (`02-virtual-boy.md` §7's timer row): the reload and counter, the
    /// control bits, and both tick counters, down to the deferred interrupt.
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        w.u16(self.reload);
        w.u16(self.counter);
        w.bool(self.enabled);
        w.bool(self.did_zero);
        w.bool(self.interrupt_enabled);
        w.bool(self.timer_interval);
        w.usize(self.tick_interval_counter);
        w.usize(self.tick_20us_counter);
        w.bool(self.deferred_interrupt);
        w.bool(self.interrupt_pending);
    }

    /// Restores what [`Self::save_state`] wrote.
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let reload = r.u16()?;
        let counter = r.u16()?;
        let enabled = r.bool()?;
        let did_zero = r.bool()?;
        let interrupt_enabled = r.bool()?;
        let timer_interval = r.bool()?;
        let tick_interval_counter = r.usize()?;
        let tick_20us_counter = r.usize()?;
        let deferred_interrupt = r.bool()?;
        let interrupt_pending = r.bool()?;

        self.reload = reload;
        self.counter = counter;
        self.enabled = enabled;
        self.did_zero = did_zero;
        self.interrupt_enabled = interrupt_enabled;
        self.timer_interval = timer_interval;
        self.tick_interval_counter = tick_interval_counter;
        self.tick_20us_counter = tick_20us_counter;
        self.deferred_interrupt = deferred_interrupt;
        self.interrupt_pending = interrupt_pending;
        Ok(())
    }

    /// Run the timer for `cycles` cycles.
    ///
    /// Timer does not tick every cycle, so this will run every so often.
    ///
    /// Returns true if an interrupt should fire.
    pub fn step(&mut self, cycles: usize) -> bool {
        if !self.enabled {
            // Do nothing
            return false;
        }

        let was_deferred_interrupt = self.deferred_interrupt;

        if self.deferred_interrupt {
            self.deferred_interrupt = false;
        }

        for _ in 0..cycles {
            self.tick_interval_counter += 1;

            if self.tick_interval_counter >= MIN_INTERVAL_CYCLES {
                // Fire 20us timer tick
                self.tick_interval_counter = 0;

                self.tick_20us_counter = (self.tick_20us_counter + 1) % 5;

                let timer_tick = self.timer_interval || self.tick_20us_counter == 0;

                if timer_tick && self.tick(false) && self.interrupt_enabled {
                    // This technically allows the interrupt to become desynced with the timer, as it fires, but the timer can keep running
                    self.interrupt_pending = true;
                }
            }
        }

        // Set interrupt_pending if a deferred interrupt was generated
        if was_deferred_interrupt {
            self.interrupt_pending = true;
        }

        // Return the persistent interrupt state (level-triggered behavior)
        self.interrupt_pending
    }

    /// Tick the timer.
    ///
    /// Returns true if an interrupt should fire
    fn tick(&mut self, defer_interrupt: bool) -> bool {
        if self.counter == 0 {
            // Reset counter
            // Separating this from the interrupt (1) case allows setting the timer to 0
            // to not infinitely interrupt
            self.counter = self.reload;

            false
        } else if self.counter == 1 {
            // Value will be 0 after this
            // Fire interrupt and zero
            self.counter -= 1;
            self.did_zero = true;

            if defer_interrupt {
                self.deferred_interrupt = true;
            }

            true
        } else {
            self.counter -= 1;

            false
        }
    }
}

impl Default for Timer {
    fn default() -> Self {
        Self::new()
    }
}
