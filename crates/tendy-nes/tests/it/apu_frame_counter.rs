use tendy_nes::apu::{Apu, POWER_ON_FRAME_LEAD};
use tendy_nes::cpu::Bus;
use tendy_nes::nes::Nes;

use crate::common::rom_file;
use crate::common::run_blargg;

#[test]
fn frame_irq_after_4_step_sequence() {
    let mut a = Apu::new();

    for _ in 0..29827 {
        a.clock();
    }
    assert!(!a.frame_irq);

    a.clock();
    assert!(a.frame_irq);
    assert!(a.irq());
}

#[test]
fn reading_status_clears_frame_irq() {
    let mut a = Apu::new();

    for _ in 0..30000 {
        a.clock();
    }

    assert_eq!(a.read_status(), 0x40);
    a.clock(); // the flag clear takes effect one clock after the read
    assert_eq!(a.read_status(), 0x00);
    assert!(!a.irq());
}

#[test]
fn irq_inhibit_blocks_frame_irq() {
    let mut a = Apu::new();

    a.write_register(0x4017, 0x40);

    for _ in 0..30000 {
        a.clock();
    }

    assert!(!a.frame_irq);
}

#[test]
fn five_step_mode_has_no_irq() {
    let mut a = Apu::new();

    a.write_register(0x4017, 0x80);

    for _ in 0..40000 {
        a.clock();
    }

    assert!(!a.frame_irq);
}

#[test]
fn status_reports_length_counters() {
    let mut a = Apu::new();

    a.write_register(0x4015, 0x0F);
    a.write_register(0x4003, 0x08);
    a.write_register(0x4007, 0x08);
    a.write_register(0x400B, 0x08);
    a.write_register(0x400F, 0x08);

    assert_eq!(a.read_status(), 0x0F);

    a.write_register(0x4015, 0x00);
    assert_eq!(a.read_status(), 0x00);
}

#[test]
fn length_expires_on_second_half_frame() {
    let mut a = Apu::new();

    a.write_register(0x4015, 0x01);
    a.write_register(0x4003, 0x18);

    let mut n = 0;
    while a.read_status() & 1 != 0 {
        a.clock();
        n += 1;
    }

    assert_eq!(n, 29829);
}

#[test]
fn five_step_write_clocks_half_frame() {
    let mut a = Apu::new();

    a.write_register(0x4015, 0x01);
    a.write_register(0x4003, 0x18);
    a.write_register(0x4017, 0x80);

    for _ in 0..4 {
        a.clock();
    }

    assert_eq!(a.pulse1.length.value, 1);
}

/// The `$4017` reset is not immediate: "If the write occurs during an APU cycle, the effects occur
/// 3 CPU cycles after the write cycle, and if the write occurs between APU cycles, the effects
/// occurs 4 CPU cycles after the write cycle" (NESdev, *APU frame counter*, Control register).
/// The counter keeps counting through those cycles and only then restarts at 0, so the sequence
/// position advances for `delay - 1` clocks and is back at 0 on the `delay`-th.
///
/// The document gives only the 3-or-4 alternative, never which phase takes which, so what this pins
/// is the pair itself and the property those delays exist for: the two write phases differ by one
/// cycle and their resets land on the same half of a cycle pair. Which phase takes which is pinned
/// by `frame_counter_reset_is_three_cycles_on_the_even_phase_and_four_on_the_odd`.
#[test]
fn frame_counter_reset_lands_three_or_four_cycles_after_the_write() {
    let mut delays = [0u8; 2];
    let mut landing = [0u64; 2];
    for (i, pre_clocks) in [0u32, 1].into_iter().enumerate() {
        let mut a = Apu::new();
        for _ in 0..pre_clocks {
            a.clock();
        }
        // Away from every step, so only the reset can move the counter.
        a.frame_cycle = 10_000;
        let written_at = a.cycle;

        a.write_register(0x4017, 0x00);
        let delay = a.reset_delay;
        delays[i] = delay;
        landing[i] = (written_at + u64::from(delay)) % 2;
        assert!(
            matches!(delay, 3 | 4),
            "the reset is 3 or 4 CPU cycles out, got {delay}"
        );
        assert!(!a.five_step);
        assert!(!a.irq_inhibit);

        for step in 1..delay {
            a.clock();
            assert_eq!(a.frame_cycle, 10_000 + u32::from(step));
            assert_eq!(a.reset_delay, delay - step);
        }
        a.clock();
        assert_eq!(a.frame_cycle, 0, "the reset restarts the sequence at 0");
        assert_eq!(a.reset_delay, 0);
    }
    delays.sort_unstable();
    assert_eq!(delays, [3, 4], "the two write phases differ by one cycle");
    assert_eq!(landing[0], landing[1], "both resets land on the same phase");
}

/// A `$4017` write on the cycle whose next clock would finish the four-step frame IRQ, i.e. the
/// same-cycle write/clock race. The write's reset is still `delay` cycles out, so the step inside
/// that window runs and wraps the counter, but the inhibit bit the write latched suppresses the
/// flag on the last of its three cycles and acknowledges the one already pending. The sequence then
/// restarts from the reset, so the next half-frame clock lands 14,913 cycles later.
#[test]
fn frame_irq_race_write_restarts_the_sequence_on_the_documented_cycle() {
    for even in [true, false] {
        let mut a = Apu::new();
        if even {
            // The power-on lead puts frame 29,829 on an even CPU cycle.
            a.power_on();
        }
        while a.frame_cycle < 29_829 {
            a.clock();
        }
        assert_eq!(a.frame_cycle, 29_829);
        assert_eq!(a.cycle.is_multiple_of(2), even);
        // The frame IRQ is already pending: its first of three cycles raised it.
        assert!(a.frame_irq);
        a.pulse1.length.value = 6;

        a.write_register(0x4017, 0x40);
        let delay = a.reset_delay;
        assert!(matches!(delay, 3 | 4));
        assert!(a.irq_inhibit);
        assert!(
            !a.frame_irq,
            "the inhibit write acknowledges the pending flag"
        );
        assert!(!a.irq());
        assert_eq!(
            a.pulse1.length.value, 6,
            "a four-step write clocks no frames"
        );

        // The next clock runs the counter's last step: four-step wraps to 0, the inhibit keeps the
        // flag clear, and the write's reset is still pending.
        a.clock();
        assert_eq!(a.frame_cycle, 0);
        assert!(!a.frame_irq);
        assert_eq!(a.reset_delay, delay - 1);

        // The remaining clocks count the sequence up from the wrap; the last one is the reset.
        for step in 2..delay {
            a.clock();
            assert_eq!(a.frame_cycle, u32::from(step - 1));
            assert_eq!(a.reset_delay, delay - step);
        }
        a.clock();
        assert_eq!(a.frame_cycle, 0, "the write restarted the counter");
        assert_eq!(a.reset_delay, 0);
        assert_eq!(a.pulse1.length.value, 6);
        assert!(!a.frame_irq);
        assert!(!a.irq());

        // The restart is the reference point, not the write cycle: the next half-frame clock (step
        // 2 of four) is 14,913 clocks away.
        for _ in 0..14_912 {
            a.clock();
        }
        assert_eq!(a.pulse1.length.value, 6);
        a.clock();
        assert_eq!(a.pulse1.length.value, 5, "half-frame clock after the reset");
    }
}

/// The five-step `M` write on the cycle before the four-step IRQ step. The mode bit moves the
/// sequencer onto the five-step table before the step lands, so the flag is never set ("In this
/// mode, the interrupt flag is never set"), and the write's own quarter and half frame clocks
/// arrive with the reset `delay` cycles later - not at the write.
#[test]
fn five_step_write_on_the_irq_cycle_clocks_at_the_reset() {
    for even in [true, false] {
        let mut a = Apu::new();
        if even {
            a.power_on();
        }
        while a.frame_cycle < 29_827 {
            a.clock();
        }
        assert_eq!(a.frame_cycle, 29_827);
        assert_eq!(a.cycle.is_multiple_of(2), even);
        assert!(!a.frame_irq, "the four-step flag is not pending yet");
        a.pulse1.length.value = 6;
        // Both quarter- and half-frame paths, so the reset's immediate clocks are visible.
        a.pulse1.envelope.start = true;
        a.pulse1.envelope.decay = 0;

        a.write_register(0x4017, 0x80);
        let delay = a.reset_delay;
        assert!(matches!(delay, 3 | 4));
        assert!(a.five_step);
        assert!(!a.irq_inhibit);
        assert_eq!(
            a.pulse1.length.value, 6,
            "no frame clock at the write itself"
        );
        assert!(a.pulse1.envelope.start);

        // Every clock up to the reset lands on a five-step no-op: the four-step step that would
        // have set the flag at 29,828 must not run, and nothing is clocked early.
        for _ in 1..delay {
            a.clock();
            assert!(!a.frame_irq);
            assert_eq!(a.pulse1.length.value, 6);
            assert!(a.pulse1.envelope.start);
        }
        a.clock();
        assert_eq!(a.frame_cycle, 0);
        assert_eq!(a.reset_delay, 0);
        assert_eq!(
            a.pulse1.length.value, 5,
            "the five-step reset clocks the half frame once"
        );
        assert!(!a.pulse1.envelope.start, "and the quarter frame too");
        assert_eq!(a.pulse1.envelope.decay, 15);
        assert!(!a.frame_irq);
        assert!(!a.irq());

        a.clock();
        assert_eq!(a.pulse1.length.value, 5, "one half-frame clock, not two");
        assert_eq!(a.frame_cycle, 1);
    }
}

#[test]
fn blargg_len_ctr() {
    crate::skip_without_roms!();
    let (status, text) = run_blargg("1-len_ctr.nes", 600);
    assert_eq!(status, 0, "{text}");
}

#[test]
fn blargg_len_table() {
    crate::skip_without_roms!();
    let (status, text) = run_blargg("2-len_table.nes", 600);
    assert_eq!(status, 0, "{text}");
}

#[test]
fn blargg_irq_flag() {
    crate::skip_without_roms!();
    let (status, text) = run_blargg("3-irq_flag.nes", 600);
    assert_eq!(status, 0, "{text}");
}

#[test]
fn dmc_enable_even_write_request_after_2_cycles() {
    let mut a = Apu::new();
    assert_eq!(a.cycle % 2, 0);
    a.write_register(0x4015, 0x10);
    assert_eq!(a.dmc.fetch_addr(), None);
    a.clock();
    assert_eq!(a.dmc.fetch_addr(), None);
    a.clock();
    assert_eq!(a.dmc.fetch_addr(), Some(0xC000));
}

#[test]
fn dmc_enable_odd_write_request_after_3_cycles() {
    let mut a = Apu::new();
    a.clock();
    a.write_register(0x4015, 0x10);
    a.clock();
    a.clock();
    assert_eq!(a.dmc.fetch_addr(), None);
    a.clock();
    assert_eq!(a.dmc.fetch_addr(), Some(0xC000));
}

#[test]
fn dmc_disable_during_delay_never_exposes_fetch_addr() {
    let mut a = Apu::new();
    a.write_register(0x4015, 0x10);
    a.clock();
    a.write_register(0x4015, 0x00);
    assert_eq!(a.dmc.load_delay, 0);
    for _ in 0..10 {
        assert_eq!(a.dmc.fetch_addr(), None);
        a.clock();
    }
}

#[test]
fn dmc_disable_cancels_visible_request() {
    let mut a = Apu::new();
    a.write_register(0x4015, 0x10);
    a.clock();
    a.clock();
    assert!(a.dmc.fetch_addr().is_some());
    a.write_register(0x4015, 0x00);
    assert_eq!(a.dmc.fetch_addr(), None);
}

/// Power-on alone carries the frame-counter lead: `Apu::new` keeps phase 0 (the frame-counter clocks
/// counted above), and a console applies `POWER_ON_FRAME_LEAD` before its reset-vector reads, so a
/// fresh `Nes` is 2 cycles further in — 2 more APU clocks from `Cpu::reset`'s two vector reads.
#[test]
fn power_on_leads_the_frame_counter_by_three() {
    crate::skip_without_roms!();
    assert_eq!(POWER_ON_FRAME_LEAD, 3);
    assert_eq!(Apu::new().frame_cycle, 0);

    let mut a = Apu::new();
    a.power_on();
    assert_eq!(a.frame_cycle, POWER_ON_FRAME_LEAD);

    let nes = Nes::new(&rom_file("nestest.nes")).unwrap();
    assert_eq!(nes.bus.apu.frame_cycle, POWER_ON_FRAME_LEAD + 2);
}

#[test]
fn soft_reset_clears_the_irq_state_and_keeps_the_step_mode() {
    let mut a = Apu::new();

    // Into the 4-step sequence past the frame IRQ, then switch to 5-step: the IRQ flag is still set
    // and the mode is what a reset must preserve.
    for _ in 0..29828 {
        a.clock();
    }
    assert!(a.frame_irq);
    a.write_register(0x4017, 0x80);
    assert!(a.five_step);

    a.soft_reset();

    assert!(!a.frame_irq);
    assert!(!a.irq());
    assert!(!a.irq_inhibit);
    assert_eq!(a.reset_delay, 0);
    assert_eq!(a.frame_cycle, POWER_ON_FRAME_LEAD);
    assert!(a.five_step, "$4017 mode is unchanged by a reset");
    assert_eq!(a.read_status() & 0x40, 0);
}

#[test]
fn soft_reset_restarts_the_sequence_from_the_power_on_phase() {
    let mut a = Apu::new();
    for _ in 0..10000 {
        a.clock();
    }
    // A $4017 write would reset the sequence 3-4 clocks later and the IRQ inhibit would suppress the
    // next frame IRQ: a reset drops that pending write and clears the inhibit.
    a.write_register(0x4017, 0x40);
    assert!(a.reset_delay > 0);

    a.soft_reset();

    let mut n = 0;
    while !a.frame_irq {
        a.clock();
        n += 1;
    }
    assert_eq!(n, 29828 - POWER_ON_FRAME_LEAD);
}

/// NROM image whose program is `JMP $8000`, so the machine only idles in the frame counter.
fn idle_rom() -> Vec<u8> {
    let mut v = vec![0x4E, 0x45, 0x53, 0x1A, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    v.resize(16 + 16384 + 8192, 0);
    v[16..19].copy_from_slice(&[0x4C, 0x00, 0x80]);
    v[16 + 0x3FFC] = 0x00;
    v[16 + 0x3FFD] = 0x80;
    v
}

/// `idle_rom()` with `program` at $8000: a two-byte NROM header's PRG starts at offset 16.
fn program_rom(program: &[u8]) -> Vec<u8> {
    let mut v = idle_rom();
    v[16..16 + program.len()].copy_from_slice(program);
    v
}

/// Which CPU-cycle phase takes the 3-cycle `$4017` reset and which takes the 4-cycle one.
///
/// NESdev's *APU frame counter* gives only the alternative: "If the write occurs during an APU
/// cycle, the effects occur 3 CPU cycles after the write cycle, and if the write occurs between APU
/// cycles, the effects occurs 4 CPU cycles after the write cycle." Which side of the CPU/APU cycle
/// pair is "during an APU cycle" is not written down there, and the sequence table's GET/PUT
/// annotations pin the phase of the counter's own steps, not the write's. The mapping is measured
/// instead by the public AccuracyCoin *Frame Counter IRQ* test, which writes `$4017` on a known
/// phase of the pair and reads `$4015` one CPU cycle either side of the cycle the flag is due; a
/// core that swaps the phases sets the flag one cycle late and fails. The pair that test accepts is
/// the one below: a write on the even (put) phase takes 3 CPU cycles, a write on the odd (get)
/// phase takes 4. Both delays are odd, so either write lands its reset on the same phase.
#[test]
fn frame_counter_reset_is_three_cycles_on_the_even_phase_and_four_on_the_odd() {
    // `LDA #$00 / STA $4017 / JMP *`: two cycles, then the store's fourth cycle is CPU cycle 8.
    let even_write = [0xA9, 0x00, 0x8D, 0x17, 0x40, 0x4C, 0x05, 0x80];
    // A three-cycle `LDA $00` first moves every later cycle one across, so the same store writes
    // on cycle 11.
    let odd_write = [0xA5, 0x00, 0xA9, 0x00, 0x8D, 0x17, 0x40, 0x4C, 0x07, 0x80];

    for (program, even, delay) in [(&even_write[..], true, 3u8), (&odd_write[..], false, 4u8)] {
        let mut nes = Nes::new(&program_rom(program)).unwrap();
        // Power-on leaves the machine two CPU cycles in (the reset vector's two reads), and the
        // program's opcodes take it to the cycle its comment names.
        assert_eq!(nes.bus.apu.cycle, 2);
        for _ in 0..8 {
            if nes.bus.apu.reset_delay != 0 {
                break;
            }
            nes.step();
        }
        assert_ne!(nes.bus.apu.reset_delay, 0, "the program writes $4017");
        let phase = if even { "even" } else { "odd" };
        assert_eq!(
            nes.bus.apu.cycle.is_multiple_of(2),
            even,
            "the store's write cycle is the {phase} phase"
        );
        assert_eq!(
            nes.bus.apu.reset_delay, delay,
            "the {phase} phase takes the {delay}-cycle reset"
        );
        let write_cycle = nes.bus.apu.cycle;
        assert!(
            !(write_cycle + u64::from(delay)).is_multiple_of(2),
            "the {phase} write's reset lands on the odd phase"
        );

        // The counter keeps counting through the delay and restarts on the delay-th clock.
        for _ in 1..delay {
            nes.bus.apu.clock();
        }
        nes.bus.apu.clock();
        assert_eq!(
            nes.bus.apu.frame_cycle, 0,
            "the {phase} write restarts the sequence at 0"
        );
        assert_eq!(nes.bus.apu.reset_delay, 0);
    }
}

#[test]
fn nes_reset_clears_the_frame_irq_flag() {
    let mut nes = Nes::new(&idle_rom()).unwrap();
    while !nes.bus.apu.frame_irq {
        nes.step();
    }

    nes.reset();

    assert!(
        !nes.bus.apu.frame_irq,
        "the flag must be clear at the first $4015 read after a reset"
    );
    // The CPU's two reset-vector reads clock the APU twice after the soft reset, so the phase is the
    // power-on lead plus those two clocks -- not the phase the machine had before the reset.
    assert_eq!(nes.bus.apu.frame_cycle, POWER_ON_FRAME_LEAD + 2);
    assert_eq!(nes.bus.apu.reset_delay, 0);
    assert_eq!(nes.bus.read(0x4015) & 0x40, 0x00);
    assert_eq!(nes.cpu.pc, 0x8000);
}
