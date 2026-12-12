//! PM.S7: the piezo, its volume register and the 48 kHz mix (`04-pokemon-mini.md` §11, slice S7).
//!
//! The sound example ROM is not in this tree, so the acceptance test hand-assembles the register
//! writes it makes - both oscillators on, Timer 3 in 16-bit mode with a 2,000-tick period and the
//! pivot halfway, then the volume byte - and runs them through the real core on a board that maps
//! the timer and audio blocks into the I/O page. No ROMs.

use tendy_pm::{Audio, Bus, Cpu, Exception, Irq, Timers};

/// Program origin, page 0, outside the `$8000` window.
const CODE: usize = 0x0100;

/// The hardware clock: 4 MHz, and 4,000,000 of its cycles are one second.
const CLOCK_HZ: u32 = 4_000_000;

/// The register writes the sound example makes, hand-assembled:
///
/// ```text
/// LD A,#$30      both oscillators on
/// LD [$2019],A
/// LD A,#$88      Timer 3: both halves, system clock divided by two
/// LD [$201C],A
/// LD A,#$00      ... off oscillator 1, which is the system clock
/// LD [$201D],A
/// LD A,#$D0      preset $07D0: 2,000 ticks at 2 MHz, so a 1 kHz period
/// LD [$204A],A
/// LD A,#$07
/// LD [$204B],A
/// LD A,#$E8      pivot $03E8: the pin falls halfway through every period
/// LD [$204C],A
/// LD A,#$03
/// LD [$204D],A
/// LD A,#$03      volume $2071 3: full loud
/// LD [$2071],A
/// LD A,#$86      Timer 3 control: 16-bit mode, the low half counts, reloaded now
/// LD [$2048],A
/// JR $-1         spin
/// ```
const PROGRAM: [u8; 56] = [
    0xB0, 0x30, 0xCE, 0xD4, 0x19, 0x20, // LD A,#$30; LD [$2019],A
    0xB0, 0x88, 0xCE, 0xD4, 0x1C, 0x20, // LD A,#$88; LD [$201C],A
    0xB0, 0x00, 0xCE, 0xD4, 0x1D, 0x20, // LD A,#$00; LD [$201D],A
    0xB0, 0xD0, 0xCE, 0xD4, 0x4A, 0x20, // LD A,#$D0; LD [$204A],A
    0xB0, 0x07, 0xCE, 0xD4, 0x4B, 0x20, // LD A,#$07; LD [$204B],A
    0xB0, 0xE8, 0xCE, 0xD4, 0x4C, 0x20, // LD A,#$E8; LD [$204C],A
    0xB0, 0x03, 0xCE, 0xD4, 0x4D, 0x20, // LD A,#$03; LD [$204D],A
    0xB0, 0x03, 0xCE, 0xD4, 0x71, 0x20, // LD A,#$03; LD [$2071],A
    0xB0, 0x86, 0xCE, 0xD4, 0x48, 0x20, // LD A,#$86; LD [$2048],A
    0xF1, 0xFF, // JR $-1
];

/// The level the pin holds while Timer 3 is above its pivot, at full volume with the pivot halfway:
/// `pwm` is 1000/$07D0 of $1FFF = 4,095, doubled by the volume byte's `pwm_mul` of 2.
const LOW_LEVEL: f32 = 8_190.0 / 32_768.0;

/// And the level it holds at or below the pivot: the same pulse-area term plus `$4000` of volume.
const HIGH_LEVEL: f32 = 24_574.0 / 32_768.0;

/// A machine the size of the slice: flat RAM, the timer block, the interrupt controller and the
/// audio block mapped into the I/O page at `$2000`, stepped one instruction at a time with both
/// blocks synced in between - the loop `04-pokemon-mini.md` §3 describes for the real machine.
struct Board {
    mem: Vec<u8>,
    timers: Timers,
    irq: Irq,
    audio: Audio,
}

impl Board {
    fn new() -> Self {
        Self {
            mem: vec![0; 0x100_0000],
            timers: Timers::new(),
            irq: Irq::new(),
            audio: Audio::new(),
        }
    }

    fn load(&mut self, at: usize, bytes: &[u8]) {
        self.mem[at..at + bytes.len()].copy_from_slice(bytes);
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
            if Audio::handles(reg) {
                return self.audio.read_reg(reg);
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
            if Audio::handles(reg) {
                self.audio.write_reg(reg, value);
                return;
            }
        }
        self.mem[addr] = value;
    }

    fn irq_handle(&mut self, flags: u8, shift_u: u8) -> Option<u8> {
        self.irq.process(flags, shift_u)
    }

    fn sleep(&mut self, _stopped: bool) {}

    fn exception(&mut self, kind: Exception, value: u8) {
        panic!("the core raised {kind:?} at {value:02X}");
    }
}

/// Steps the core for `cycles` hardware cycles, syncing the timers and then the audio block on
/// every instruction, and drains the ring after each one - the way a front end drains it every
/// frame - appending the mono samples to `out`. Draining as it goes means the ring's one-second
/// cap can never hide a mix running at the wrong rate. Returns the cycles actually run.
fn run(board: &mut Board, cpu: &mut Cpu, cycles: u64, out: &mut Vec<f32>) -> u64 {
    let mut pair = [0.0f32; 2];
    let mut ran = 0;
    while ran < cycles {
        let step = cpu.step(board);
        board.timers.sync(step, &mut board.irq);
        board.audio.sync(step, &board.timers);
        ran += u64::from(step);
        while board.audio.drain(&mut pair) > 0 {
            assert_eq!(pair[0], pair[1], "the machine is mono: both channels match");
            out.push(pair[0]);
        }
    }
    ran
}

/// The slice's acceptance test: the pulse the console makes reaches the ring at 48 kHz, without
/// clipping, and its duty is the pivot the game set.
#[test]
fn pwm_audio_drains_48k() {
    let mut board = Board::new();
    board.load(CODE, &PROGRAM);
    let mut cpu = Cpu::new();
    cpu.pc = CODE as u16;

    // Let the twenty register writes land, then drop what they made: the volume byte comes on
    // line partway through and the samples before it are the silence that preceded it.
    let mut mono = Vec::with_capacity(48_000);
    run(&mut board, &mut cpu, 1_000, &mut mono);
    mono.clear();

    // One second of console time.
    let cycles = run(&mut board, &mut cpu, u64::from(CLOCK_HZ), &mut mono);
    let expected = (cycles * u64::from(48_000u32) / u64::from(CLOCK_HZ)) as usize;
    assert_eq!(expected, 48_000, "{cycles} cycles are one second");
    assert_eq!(mono.len(), expected, "the mix runs at 48 kHz");
    assert!(board.audio.samples.is_empty(), "and nothing was left over");

    let high = mono.iter().filter(|&&s| s == HIGH_LEVEL).count();
    let low = mono.iter().filter(|&&s| s == LOW_LEVEL).count();
    assert!(
        mono.iter().all(|&s| s == HIGH_LEVEL || s == LOW_LEVEL),
        "the pin is on one of its two levels and nothing else"
    );
    assert!(
        high > 0 && low > 0,
        "the tone sounds: {high} high, {low} low"
    );
    assert!(
        (0.45..=0.55).contains(&(high as f32 / mono.len() as f32)),
        "the pivot is halfway through the period: {high} of {} samples high",
        mono.len()
    );
    assert!(
        mono.iter().all(|&s| (-1.0..1.0).contains(&s)),
        "full volume at half duty leaves headroom"
    );

    // A pivot past the preset is a pulse that never falls - the loudest the machine can be - and
    // the pulse-area cap keeps it inside `$7FFC`, so the ring still does not clip.
    board.write(0x204C, 0xB8); // pivot low: $0BB8 = 3,000, past the 2,000-tick preset
    board.write(0x204D, 0x0B); // pivot high
    mono.clear();
    let cycles = run(&mut board, &mut cpu, u64::from(CLOCK_HZ), &mut mono);
    assert_eq!(
        mono.len(),
        (cycles * u64::from(48_000u32) / u64::from(CLOCK_HZ)) as usize,
        "and the second one too"
    );
    let loudest = 32_764.0 / 32_768.0;
    assert!(
        mono.iter().all(|&s| s == loudest),
        "capped at $7FFC, under full scale"
    );
    assert!(loudest < 1.0, "no clipping at the top of the range");
}

/// Timer 3 as the sound example sets it: 16-bit, the system clock halved, a 2,000-tick period and
/// the pivot halfway, so the pin falls at the middle of every 1 kHz cycle.
fn sound_example_timers() -> Timers {
    let mut timers = Timers::new();
    timers.write_reg(0x19, 0x30); // both oscillators run
    timers.write_reg(0x1C, 0x88); // Timer 3: both halves, system clock divided by two
    timers.write_reg(0x1D, 0x00); // ... off oscillator 1
    timers.write_reg(0x4B, 0x07); // preset $07D0, high byte first
    timers.write_reg(0x4A, 0xD0);
    timers.write_reg(0x4D, 0x03); // pivot $03E8
    timers.write_reg(0x4C, 0xE8);
    timers.write_reg(0x48, 0x86); // 16-bit, the low half counts, reloaded now
    timers
}

/// Runs `cycles` of hardware time in slices short enough that the pulse moves between them and
/// returns the mono mix the block made.
fn mix(timers: &mut Timers, audio: &mut Audio, cycles: u32) -> Vec<f32> {
    let mut irq = Irq::new();
    let mut buffer = [0.0f32; 2];
    let mut out = Vec::new();
    let mut left = cycles;
    while left > 0 {
        let slice = 83.min(left);
        timers.sync(slice, &mut irq);
        audio.sync(slice, timers);
        left -= slice;
        while audio.drain(&mut buffer) > 0 {
            out.push(buffer[0]);
        }
    }
    out
}

/// The volume byte's three settings and the control byte's mute, which leaves the pulse-area term
/// where it was - upstream's quirk, kept because the pulse is what the piezo plays.
#[test]
fn volume_register_scales_and_mutes() {
    assert!(
        Audio::handles(0x70) && Audio::handles(0x71),
        "the two bytes"
    );
    assert!(!Audio::handles(0x72), "and `$2072` is not audio");

    let mut timers = sound_example_timers();
    let mut audio = Audio::new();

    // The three bits are all the part has, both ways.
    audio.write_reg(0x70, 0xFF);
    assert_eq!(audio.read_reg(0x70), 0x07);
    audio.write_reg(0x71, 0xFF);
    assert_eq!(audio.read_reg(0x71), 0x07);
    audio.write_reg(0x70, 0x00);

    // `$2071` 3 is full loud: `$4000` of volume over a pulse-area term of 4,095 doubled.
    audio.write_reg(0x71, 0x03);
    let loud = mix(&mut timers, &mut audio, 4_000);
    assert_eq!(audio.volume, 0x4000);
    assert_eq!(audio.pwm_mul, 2);
    assert!(loud.contains(&HIGH_LEVEL) && loud.contains(&LOW_LEVEL));

    // 1 and 2 are both half loud: `$2000` and one step of pulse area.
    for setting in [0x01, 0x02] {
        audio.write_reg(0x71, setting);
        assert_eq!(audio.volume, 0x2000, "half loud for {setting}");
        assert_eq!(audio.pwm_mul, 1);
        let half = mix(&mut timers, &mut audio, 4_000);
        assert!(half.contains(&(12_287.0 / 32_768.0)) && half.contains(&(4_095.0 / 32_768.0)));
    }

    // 0 is silence: no volume and no pulse area, so the ring gets zeros.
    audio.write_reg(0x71, 0x00);
    let quiet = mix(&mut timers, &mut audio, 4_000);
    assert_eq!(audio.volume, 0);
    assert_eq!(audio.pwm_mul, 0);
    assert!(quiet.iter().all(|&s| s == 0.0), "silence is zero");

    // The control byte's low bits drop the volume term only: the pulse-area term still sounds.
    audio.write_reg(0x71, 0x03);
    audio.write_reg(0x70, 0x01);
    assert_eq!(audio.volume, 0, "the volume term is muted");
    assert_eq!(audio.pwm_mul, 2, "and the pulse area is not");
    let muted = mix(&mut timers, &mut audio, 4_000);
    assert!(
        muted.iter().all(|&s| s == LOW_LEVEL),
        "a flat level at the pulse area, not silence"
    );

    // Clearing the mute brings the full level back.
    audio.write_reg(0x70, 0x00);
    let loud = mix(&mut timers, &mut audio, 4_000);
    assert!(loud.contains(&HIGH_LEVEL) && loud.contains(&LOW_LEVEL));
}

/// The sample clock is exact however the caller splits the cycles: the same stretch of hardware
/// time always yields the same number of samples, with nothing repeated at a batch boundary.
#[test]
fn the_sample_clock_is_split_invariant() {
    let mut timers = sound_example_timers();
    let mut audio = Audio::new();
    audio.write_reg(0x71, 0x03);

    let one_call = mix(&mut timers, &mut audio, 4_000);

    let mut timers = sound_example_timers();
    let mut audio = Audio::new();
    audio.write_reg(0x71, 0x03);
    let mut chopped = Vec::new();
    for cycles in [1, 7, 83, 500, 3_409] {
        chopped.extend(mix(&mut timers, &mut audio, cycles));
    }

    assert_eq!(
        one_call.len(),
        chopped.len(),
        "4000 cycles are 48 samples either way"
    );
    assert_eq!(one_call.len(), 48, "one millisecond at 48 kHz");
}
