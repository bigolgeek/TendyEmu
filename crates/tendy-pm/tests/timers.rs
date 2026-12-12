//! PM.S5: the timers, the real-time counter and the interrupt controller
//! (`04-pokemon-mini.md` §11, slice S5). Every byte here is hand-assembled and every rate is
//! counted from the module itself: this tree carries no ROMs.

use tendy_pm::{Bus, Cpu, Exception, Irq, Timers};

/// Program origin, page 0, outside the `$8000` window.
const CODE: usize = 0x0100;

/// How much hardware time one slice of a run covers. Well under the shortest timer period a test
/// below uses, so one slice holds at most one event.
const SLICE: u32 = 16;

/// The timer block, the controller and the bookkeeping a machine loop needs between them.
struct Clock {
    timers: Timers,
    irq: Irq,
}

impl Clock {
    fn new() -> Self {
        Self {
            timers: Timers::new(),
            irq: Irq::new(),
        }
    }

    /// Run `cycles` of hardware time in slices of `step`, counting the slices in which any bit of
    /// `watch` was waiting in active register `active`; each sighting is acknowledged.
    fn run(&mut self, cycles: u32, step: u32, active: u8, watch: u8) -> u32 {
        assert!(step > 0, "a slice has to be at least one cycle");
        let mut hits = 0;
        let mut left = cycles;
        while left > 0 {
            let slice = step.min(left);
            self.timers.sync(slice, &mut self.irq);
            let waiting = self.irq.read_reg(active) & watch;
            if waiting != 0 {
                hits += 1;
                self.irq.write_reg(active, waiting);
            }
            left -= slice;
        }
        hits
    }

    /// Run until `stop` appears in active register `active`, counting the sightings of `watch` on
    /// the way. Returns the cycles spent and the sightings; panics if `limit` runs out first.
    fn until(&mut self, active: u8, stop: u8, watch: u8, limit: u32) -> (u32, u32) {
        let (mut cycles, mut hits) = (0, 0);
        while cycles < limit {
            self.timers.sync(SLICE, &mut self.irq);
            cycles += SLICE;
            let waiting = self.irq.read_reg(active);
            if waiting & watch != 0 {
                hits += 1;
                self.irq.write_reg(active, watch);
            }
            if waiting & stop != 0 {
                return (cycles, hits);
            }
        }
        panic!("nothing fired: {hits} sightings in {cycles} cycles");
    }
}

/// The slice's acceptance test: all three timers run at the rates their prescalers promise, the
/// 256 Hz divider turns into the slow clock interrupts, and the second counter keeps time.
#[test]
fn timers_and_rtc_tick() {
    let mut clock = Clock::new();

    // Timer 1, low half, on the system clock divided by two - 2 MHz, so one tick is an eighth of
    // the preset's byte per cycle... Preset 16 is 32 decrements of a half tick. The borrow that
    // reloads it lands one cycle later than that, because the counter rests on zero for a cycle
    // before it wraps; 990 cycles are exactly 30 underflows.
    clock.timers.write_reg(0x18, 0x88); // both halves: oscillator 1, divided by 2
    clock.timers.write_reg(0x19, 0x30); // both oscillators run
    clock.timers.write_reg(0x32, 16); // the low half's preset
    clock.timers.write_reg(0x30, 0x06); // the low half counts, reloaded from the preset now
    assert_eq!(
        clock.run(989, 1, 0x27, 0x04),
        29,
        "29 underflows by 989 cycles"
    );
    assert_eq!(clock.run(1, 1, 0x27, 0x04), 1, "and the thirtieth at 990");
    assert_eq!(
        clock.timers.read_reg(0x36),
        16,
        "the counter reloaded its preset"
    );

    // Timer 2 on the crystal divided by one: 32768 Hz straight from oscillator 2. A preset of 128
    // is the 256 Hz tick the picture and the slow clock interrupts are both built on.
    clock.timers.write_reg(0x1A, 0x08); // low half: oscillator 2, divided by 1
    clock.timers.write_reg(0x1B, 0x01); // the low half selects oscillator 2
    clock.timers.write_reg(0x3A, 128);
    clock.timers.write_reg(0x38, 0x06);
    // One cycle at a time: a slice of several cycles can only report the tick at its end, and the
    // reload would then start the next period from there.
    assert_eq!(clock.run(15_616, 1, 0x27, 0x10), 0, "one cycle short");
    assert_eq!(clock.run(1, 1, 0x27, 0x10), 1, "the first tick");
    assert_eq!(
        clock.run(4_000_000 - 15_617, 1, 0x27, 0x10),
        255,
        "256 ticks in four million cycles, so the tick is 256 Hz"
    );

    // The second counter. Four million cycles are one second, so the readout is still zero one
    // cycle before the mark and one one cycle after it.
    clock.timers.write_reg(0x08, 0x03); // run, and start the counter from zero
    assert_eq!(clock.run(3_999_999, SLICE, 0x27, 0x00), 0);
    assert_eq!(clock.timers.read_reg(0x09), 0, "not a second yet");
    assert_eq!(clock.run(1, 1, 0x27, 0x00), 0);
    assert_eq!(clock.timers.read_reg(0x09), 1, "one second");
    assert_eq!(clock.run(4_000_000, SLICE, 0x27, 0x00), 0);
    assert_eq!(clock.timers.read_reg(0x09), 2, "two seconds");

    // The 256 Hz divider: bit 27 changing is the 32 Hz interrupt, and the wrap is the 1 Hz one, so
    // thirty-two 32 Hz interrupts fit in one wrap.
    clock.timers.write_reg(0x40, 0x03); // run, counter to zero
    let (cycles, hits) = clock.until(0x28, 0x04, 0x20, 8_000_000);
    assert_eq!(hits, 32, "32 Hz means 32 transitions per wrap");
    assert!(
        (4_000_000..4_010_000).contains(&cycles),
        "the wrap is one second of cycles: {cycles}"
    );

    // Timer 3's pivot: the high half counts and the interrupt comes when the 16-bit value crosses
    // the set point, not when a counter passes zero. Preset 4 at 2 MHz drops a byte every two
    // cycles, so the word 0x0300 becomes 0x0200 on the third cycle and the pivot is 0x0200.
    clock.timers.write_reg(0x1C, 0x88); // both halves: oscillator 1, divided by 2
    clock.timers.write_reg(0x1D, 0x00); // ... which is what it selects
    clock.timers.write_reg(0x4C, 0x00); // pivot low byte
    clock.timers.write_reg(0x4D, 0x02); // pivot high byte, so the pivot is 0x0200
    clock.timers.write_reg(0x4B, 4); // the high half's preset
    clock.timers.write_reg(0x49, 0x06); // the high half counts, reloaded from the preset now
    assert_eq!(
        clock.run(2, 1, 0x27, 0x01),
        0,
        "the word is still above the pivot"
    );
    assert_eq!(clock.run(1, 1, 0x27, 0x01), 1, "the word crossed it");
    assert_eq!(
        clock.run(5, 1, 0x27, 0x02),
        0,
        "the counter is not past zero yet"
    );
    assert_eq!(
        clock.run(1, 1, 0x27, 0x02),
        1,
        "and now it reloaded: 16-bit underflow"
    );
}

/// The controller's three jobs: hold off, pick a winner, and clear on acknowledge.
#[test]
fn interrupts_prioritise_and_acknowledge() {
    let mut irq = Irq::new();
    assert_eq!(
        irq.process(0x00, 0),
        None,
        "nothing is enabled and nothing waits"
    );

    // Timer 1's high half is interrupt `$07`: enable byte 1 bit 3, active byte 1 bit 3, and the
    // `$C0` nibble of the first priority byte arms that group.
    irq.write_reg(0x23, 0x08);
    irq.raise(0x07);
    assert_eq!(irq.process(0x00, 0), None, "a zero nibble arms nothing");
    irq.write_reg(0x20, 0x0C);
    assert_eq!(
        irq.process(0x00, 0),
        Some(0x0E),
        "the vector is the interrupt number doubled"
    );
    assert_eq!(
        irq.process(0xC0, 0),
        None,
        "`$C0` in F holds interrupts off"
    );
    assert_eq!(irq.process(0x00, 1), None, "a staging U holds them off");
    assert_eq!(irq.process(0x00, 0), Some(0x0E), "and it is still waiting");
    irq.write_reg(0x27, 0x08);
    assert_eq!(irq.process(0x00, 0), None, "acknowledging clears it");

    // Two sources at once: the picture coprocessor's copy-complete is earlier in the scan than
    // the timers, so it wins even though nothing distinguishes their priority nibbles.
    irq.write_reg(0x20, 0xFF);
    irq.write_reg(0x23, 0x88);
    irq.raise(0x07);
    irq.raise(0x03);
    assert_eq!(irq.process(0x00, 0), Some(0x06), "the earlier group wins");
    irq.write_reg(0x27, 0x88);
    assert_eq!(irq.process(0x00, 0), None, "both cleared");

    // Reads keep the bits the part actually has.
    irq.write_reg(0x22, 0xFF);
    irq.write_reg(0x24, 0xFF);
    irq.write_reg(0x26, 0xFF);
    assert_eq!(irq.read_reg(0x22), 0x03);
    assert_eq!(irq.read_reg(0x24), 0x3F);
    assert_eq!(irq.read_reg(0x26), 0xF7);
    assert!(
        Irq::handles(0x20) && Irq::handles(0x2A),
        "$2020-$202A are ours"
    );
    assert!(!Irq::handles(0x2B), "and `$202B` is not");
}

/// A machine the size of the slice: flat RAM, the timer block and the controller mapped into the
/// I/O page at `$2000`, stepped one instruction at a time with the timers synced in between - the
/// loop `04-pokemon-mini.md` §3 describes for the real machine.
struct Board {
    mem: Vec<u8>,
    timers: Timers,
    irq: Irq,
    halts: u32,
}

impl Board {
    fn new() -> Self {
        Self {
            mem: vec![0; 0x100_0000],
            timers: Timers::new(),
            irq: Irq::new(),
            halts: 0,
        }
    }

    fn load(&mut self, at: usize, bytes: &[u8]) {
        self.mem[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Put a 16-bit little-endian value in memory, which is how the vector table holds addresses.
    fn vector(&mut self, at: usize, handler: u16) {
        self.load(at, &handler.to_le_bytes());
    }
}

impl Bus for Board {
    fn read(&mut self, addr: u32) -> u8 {
        let addr = (addr & 0xFF_FFFF) as usize;
        if (0x2000..=0x20FF).contains(&addr) {
            let reg = addr as u8;
            if Timers::handles(reg) {
                return self.timers.read_reg(reg);
            }
            if Irq::handles(reg) {
                return self.irq.read_reg(reg);
            }
        }
        self.mem[addr]
    }

    fn write(&mut self, addr: u32, value: u8) {
        let addr = (addr & 0xFF_FFFF) as usize;
        if (0x2000..=0x20FF).contains(&addr) {
            let reg = addr as u8;
            if Timers::handles(reg) {
                self.timers.write_reg(reg, value);
                return;
            }
            if Irq::handles(reg) {
                self.irq.write_reg(reg, value);
                return;
            }
        }
        self.mem[addr] = value;
    }

    fn irq_handle(&mut self, flags: u8, shift_u: u8) -> Option<u8> {
        self.irq.process(flags, shift_u)
    }

    fn sleep(&mut self, stopped: bool) {
        if !stopped {
            self.halts += 1;
        }
    }

    fn exception(&mut self, kind: Exception, value: u8) {
        panic!("the core raised {kind:?} at {value:02X}");
    }
}

/// The interrupt reaches a handler through the vector table, and it gets there while the core is
/// halted - the case a flag-change-only poll would never wake from.
#[test]
fn timer_interrupt_wakes_the_core() {
    let mut board = Board::new();

    // Timer 1's low half at 2 MHz, preset 64: 129 cycles to the first underflow, well after the
    // core has gone to sleep and well before the handler is done.
    board.timers.write_reg(0x18, 0x88);
    board.timers.write_reg(0x19, 0x20);
    board.timers.write_reg(0x32, 0x40);
    board.timers.write_reg(0x30, 0x06);
    board.irq.write_reg(0x20, 0x0C); // arm the timer 1 group
    board.irq.write_reg(0x23, 0x04); // enable the low half's interrupt, `$08`

    // `$08` sits at address `$10` in the vector table.
    board.vector(0x10, 0x0200);

    // The handler acknowledges, then leaves a mark: A is `$42` inside it and `$55` after RETI.
    // `LD B,#$04` then `LD [$2027],B` writes the active bit back and clears it.
    board.load(
        0x0200,
        &[0xB1, 0x04, 0xCE, 0xD5, 0x27, 0x20, 0xB0, 0x42, 0xF9],
    );

    // `LD F,#$00` turns interrupts on, `HALT` sleeps, `LD A,#$55` is what RETI returns to, and the
    // last jump is a one-instruction loop to sit in.
    board.load(CODE, &[0x9F, 0x00, 0xCE, 0xAE, 0xB0, 0x55, 0xF1, 0xFF]);

    let mut cpu = Cpu::new();
    cpu.pc = CODE as u16;
    let mut steps = 0;
    while cpu.a != 0x55 && steps < 500 {
        let cycles = cpu.step(&mut board);
        board.timers.sync(cycles, &mut board.irq);
        steps += 1;
    }

    assert_eq!(cpu.a, 0x55, "the handler ran and RETI came back");
    assert_eq!(board.halts, 1, "the core was asleep when the timer fired");
    assert_eq!(
        board.irq.read_reg(0x27) & 0x04,
        0,
        "the handler acknowledged the active bit"
    );
}
