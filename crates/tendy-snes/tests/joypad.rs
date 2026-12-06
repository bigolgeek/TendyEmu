//! The pad port: the auto-read's bit order and busy flag, the manual strobe, "no pad" and the
//! register's inversion (fullsnes "SNES Controllers I/O
//! Ports - Automatic Reading" and "- Manual Reading").

mod common;

use tendy_snes::Machine;
use tendy_snes::addr::Addr;
use tendy_snes::cart::Cartridge;
use tendy_snes::joypad::{Buttons, DeviceKind, Input, MouseInput, ScopeInput};
use tendy_snes::ppu::LineEvents;

fn fresh() -> Machine {
    let rom = common::synth_lorom(0x8000, &[0xEA]);
    let cart = Cartridge::new(rom).expect("the synthesized cartridge loads");
    Machine::new(cart)
}

/// One full auto-read, started the way the hardware starts it: the V-blank event with the joypad
/// enable set in `$4200` bit 0.
fn auto_read(machine: &mut Machine, buttons: Buttons) -> u16 {
    machine.set_buttons(buttons);
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    u16::from_le_bytes([
        machine.bus.read(Addr::new(0, 0x4218)),
        machine.bus.read(Addr::new(0, 0x4219)),
    ])
}

#[test]
fn auto_read_bit_order_is_the_register_order() {
    // fullsnes `$4218`: bit 15 is B ("1st"), bit 4 is R ("12th"), and every button bit reads
    // "(1=Low=Pressed)" — set while the button is down. Its "Controller ID Bits" table gives a normal
    // joypad `0000` in the 13th-16th bits, so a standard pad's low nibble reads 0.
    let mut machine = fresh();
    let image = auto_read(&mut machine, Buttons::B);
    assert_eq!(
        image, 0x8000,
        "B alone sets bit 15 and nothing else: ${image:04X} (idle reads $0000)"
    );
    let image = auto_read(&mut machine, Buttons::Y);
    assert_eq!(image, 0x4000, "Y alone sets bit 14");
    let image = auto_read(&mut machine, Buttons::R);
    assert_eq!(image, 0x0010, "R alone sets bit 4, the twelfth out");
    let image = auto_read(&mut machine, Buttons(Buttons::B.0 | Buttons::A.0));
    assert_eq!(image, 0x8080, "B and A set bits 15 and 7");

    // The four ports' words, low byte first: `$4218` is JOY1L and `$4219` JOY1H. A standard pad's ID
    // nibble is 0000, so an idle low byte is 0 (fullsnes: "no buttons pressed will return 0") rather
    // than the $0F a "no pad connected" line would give.
    machine.set_buttons(Buttons::LEFT);
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4218)),
        0x00,
        "JOY1L holds A, X, L, R and the ID nibble; LEFT is in the high byte"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4219)),
        0x02,
        "JOY1H: LEFT sets bit 1"
    );
    let idle = auto_read(&mut machine, Buttons::NONE);
    assert_eq!(idle, 0x0000, "no buttons pressed reads 0");
    assert_eq!(
        idle & 0x000F,
        0x0000,
        "the low nibble is the controller ID: 0000 for a standard pad"
    );
}

/// The edge the cartridges compute — `(now EOR previous) AND now` — must see a press on the frame the
/// button goes down, not on the frame it comes back up. Super Mario World's `ControllerUpdate` writes
/// exactly that (`$00:8659`–`$00:8660`: `EOR $0DAC / AND $0DA4 / STA $0DA8`) and its jump code reads
/// the result with `BMI` for "B newly pressed" (`$00:D630`, `LDA byetudlrFrame / ORA axlr0000Frame /
/// BMI`), which only works if the register sets a bit for a pressed button — fullsnes `$4218`
/// "(1=Low=Pressed)", the SFC wiki "The button bits are set when the buttons are pressed".
#[test]
fn auto_read_edge_detects_a_press_on_the_press_frame() {
    let mut machine = fresh();
    let mut previous = 0u16;
    let mut edges = Vec::new();
    for buttons in [
        Buttons::NONE,
        Buttons::NONE,
        Buttons::START,
        Buttons::START,
        Buttons::NONE,
        Buttons::NONE,
    ] {
        let now = auto_read(&mut machine, buttons);
        let edge = (now ^ previous) & now;
        edges.push(edge);
        previous = now;
    }
    assert_eq!(
        edges,
        [0x0000, 0x0000, 0x1000, 0x0000, 0x0000, 0x0000],
        "START's edge lands on the press frame, bit 12, and on no other frame"
    );
}

#[test]
fn auto_read_sets_the_busy_flag_for_4224_clocks() {
    // fullsnes: the auto-read "begins between H=32.5 and H=95.5 of the first V-Blank scanline, and
    // ends 4224 master cycles later. Register $4212 bit 0 is set during this time."
    let mut machine = fresh();
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    assert!(machine.bus.joypad.auto, "the auto-read started");
    assert_eq!(
        machine.bus.joypad.auto_timer, 4224,
        "it is 4224 clocks long"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4212)) & 0x01,
        0x01,
        "$4212 bit 0 is the busy flag"
    );
    let remaining = machine.bus.joypad.auto_timer;
    machine.bus.joypad.tick(u32::from(remaining) - 1);
    assert!(
        machine.bus.joypad.auto,
        "still busy one clock before the window closes"
    );
    machine.bus.joypad.tick(1);
    assert!(
        !machine.bus.joypad.auto,
        "not busy once the 4224 clocks are up"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4212)) & 0x01,
        0,
        "$4212 bit 0 cleared"
    );

    // Without `$4200` bit 0 there is no auto-read, so the flag never sets: fullsnes's summary of
    // the port is "Initially disabled on reset" for the joypad enable.
    let mut machine = fresh();
    machine.bus.io.nmitimen = 0x00;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    assert!(
        !machine.bus.joypad.auto,
        "the disabled auto-read did not start"
    );
}

#[test]
fn manual_strobe_shifts_sixteen_bits() {
    // fullsnes "Manual Reading": write 1 to `$4016` (the shift register latches and holds its first
    // bit), write 0 (the register starts shifting), then read `$4016` sixteen times for bit 0.
    let mut machine = fresh();
    machine.set_buttons(Buttons(Buttons::A.0 | Buttons::START.0));
    let register = Buttons(Buttons::A.0 | Buttons::START.0).register();
    machine.bus.write(Addr::new(0, 0x4016), 0x01);
    for _ in 0..4 {
        assert_eq!(
            machine.bus.read(Addr::new(0, 0x4016)) & 0x01,
            u8::from(register & 0x8000 != 0),
            "with the strobe high the register holds its first bit"
        );
    }
    machine.bus.write(Addr::new(0, 0x4016), 0x00);
    let mut shifted = 0u16;
    for _ in 0..16 {
        shifted = (shifted << 1) | u16::from(machine.bus.read(Addr::new(0, 0x4016)) & 0x01);
    }
    assert_eq!(
        shifted, register,
        "the sixteen bits are the register image ${register:04X}, B first"
    );
    assert_eq!(
        shifted & 0x000F,
        0x0000,
        "the last four bits are the ID nibble, 0000 for a standard pad"
    );
    assert_eq!(
        shifted & 0x1000,
        0x1000,
        "START is down, so its bit is set (fullsnes: 1=Low=Pressed)"
    );

    // A seventeenth read has nothing left to shift and reads one.
    assert_eq!(machine.bus.read(Addr::new(0, 0x4016)) & 0x01, 1);
}

/// The auto-read spends the manual shift register it shares with `$4016`.
///
/// fullsnes "Standard Controllers Joypad", the serial table: "17th and up: Padding (always 1=Low)".
/// The auto-read is sixteen clocks of the controller's register, so with `$4016` bit 0 low the next
/// manual read is the seventeenth and answers 1. With Out0 high the register never shifts (fullsnes
/// "Automatic Reading"), so the same read still lands on the first bit.
#[test]
fn an_auto_read_spends_the_manual_shift_register() {
    let mut machine = fresh();
    machine.set_buttons(Buttons::NONE);
    machine.bus.write(Addr::new(0, 0x4016), 0x00);
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4016)) & 0x01,
        1,
        "with nothing held the first bit is 0, so a 1 here is the spent register's padding, \
         not a button"
    );

    // Strobe held high across the auto-read: the register is stuck on its first bit, so the same
    // read answers B released (0) even though the auto-read ran.
    let mut machine = fresh();
    machine.set_buttons(Buttons::NONE);
    machine.bus.write(Addr::new(0, 0x4016), 0x01);
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4016)) & 0x01,
        0,
        "a high Out0 keeps the register on its first bit, so nothing was spent"
    );
}

#[test]
fn a_second_manual_poll_reads_the_pad_again() {
    // The latch is the `$4016` **write**'s: snes.nesdev.org "Controller reading", §Manual controller
    // reading — "writing a 1, then a 0 to this register will reset the controllers". A cartridge
    // polls by writing 1, writing 0, then reading sixteen bits, and does it again next frame. If the
    // shift position is only reset by a read that lands inside the high pulse, the second poll never
    // resets at all: the position has run past sixteen, the register answers `1` on every read, and
    // the cartridge sees all twelve buttons held down for ever.
    let mut machine = fresh();
    machine.set_buttons(Buttons(Buttons::Y.0 | Buttons::LEFT.0));
    let register = Buttons(Buttons::Y.0 | Buttons::LEFT.0).register();
    for poll in 0..3 {
        machine.bus.write(Addr::new(0, 0x4016), 0x01);
        machine.bus.write(Addr::new(0, 0x4016), 0x00);
        let mut shifted = 0u16;
        for _ in 0..16 {
            shifted = (shifted << 1) | u16::from(machine.bus.read(Addr::new(0, 0x4016)) & 0x01);
        }
        assert_eq!(
            shifted, register,
            "poll {poll} must shift the same pad word ${register:04X}: the 1-then-0 write sequence \
             latches the register, and nothing else does"
        );
    }
}

#[test]
fn a_port_with_no_pad_reads_a_zero_word() {
    // v1 has one pad, so ports 2-4 have nothing on the line: no button bit can be set, and the four
    // ID bits read the same 0000 a plain pad sends (fullsnes "Controller ID Bits": "13th-16th bits
    // 0000" is shared by "no controller connected" and "normal joypad"; they differ only in the
    // extended bits 17-24, which `$4218`-`$421F` do not carry).
    let mut machine = fresh();
    machine.set_buttons(Buttons::B);
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    for offset in [0x421A, 0x421B, 0x421C, 0x421D, 0x421E, 0x421F] {
        assert_eq!(
            machine.bus.read(Addr::new(0, offset)),
            0x00,
            "${offset:04X} is a port with no pad: no button is pressed there"
        );
    }
    // The manual port 2 register's data line reads zero — no controller, no button bit — and its
    // JOY4 line (bit 1) is the empty port's pin-5 line, which reads 0 (spec 10 §2, Decision:
    // "bit 1 is the attached device's pin-5 line, `0` when it has none"), not v1's high.
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4017)) & 0x01,
        0x00,
        "$4017's data line reads 0 with no pad, so no button is ever 'pressed' there"
    );
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4017)) & 0x02,
        0x00,
        "$4017's JOY4 line (bit 1) is an empty port's pin 5 and reads 0"
    );
    // And the auto-read of port 1 still carries the pressed button.
    assert_eq!(
        machine.bus.read(Addr::new(0, 0x4219)) & 0x80,
        0x80,
        "B is pressed"
    );
}

#[test]
fn buttons_register_sets_the_pressed_bits() {
    // "1 = pressed" in `Buttons`, and the register image is that same word: bit 15 is B down to
    // bit 4 R, with bits 3-0 the controller's ID nibble — 0000 for a standard pad (fullsnes `$4218`
    // "(1=Low=Pressed)" and "Controller ID Bits"). DESIGN.md the "pressed buttons read 0" is the
    // inverted reading this card corrects.
    assert_eq!(Buttons::NONE.register(), 0x0000);
    assert_eq!(Buttons::B.register(), 0x8000);
    assert_eq!(Buttons::ALL[0].register(), 0x8000);
    let all = Buttons(0xFFF0);
    assert_eq!(
        all.register(),
        0xFFF0,
        "all twelve pressed sets every button bit"
    );
    assert_eq!(
        all.register() & 0x000F,
        0x0000,
        "bits 3-0 are the ID nibble, never button bits"
    );
    assert!(Buttons::UP.any());
    assert!(!Buttons::NONE.any());
    assert_eq!(Buttons::ALL.len(), 12);
    // The twelve constants are in `$4218` order, bit 15 down to bit 4.
    for (i, button) in Buttons::ALL.iter().enumerate() {
        assert_eq!(
            button.0,
            1 << (15 - i),
            "Buttons::ALL[{i}] is bit {}",
            15 - i
        );
    }
}

/// Runs the auto-read the way the hardware starts it, with a whole `Input`.
fn auto_read_input(machine: &mut Machine, input: &Input) {
    machine.set_input(input);
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
}

#[test]
fn second_pad_reads_in_joy2() {
    // Spec 10 acceptance 3: `port2 = pad` puts pad 2's bits in `$421A`/`$421B` (fullsnes
    // "Automatic Reading": "421Ah/421Bh - JOY2 ... (gameport 2, pin 4)").
    let mut machine = fresh();
    machine.set_ports(DeviceKind::Pad, DeviceKind::Pad).unwrap();
    let mut input = Input::default();
    input.pads[1] = Buttons::A;
    auto_read_input(&mut machine, &input);
    assert_eq!(
        u16::from_le_bytes([
            machine.bus.read(Addr::new(0, 0x421A)),
            machine.bus.read(Addr::new(0, 0x421B)),
        ]),
        0x0080,
        "pad 2's A is JOY2 bit 7"
    );
    assert_eq!(
        u16::from_le_bytes([
            machine.bus.read(Addr::new(0, 0x4218)),
            machine.bus.read(Addr::new(0, 0x4219)),
        ]),
        0x0000,
        "port 1 is untouched"
    );
}

#[test]
fn second_pad_manual_read_on_4017() {
    // A manual poll of port 2: `$4017` bit 0 is JOY2 (gameport 2, pin 4), fullsnes "Manual
    // Reading".
    let mut machine = fresh();
    machine.set_ports(DeviceKind::Pad, DeviceKind::Pad).unwrap();
    let mut input = Input::default();
    input.pads[1] = Buttons(Buttons::B.0 | Buttons::START.0);
    machine.set_input(&input);
    let register = input.pads[1].register();
    machine.bus.write(Addr::new(0, 0x4016), 0x01);
    machine.bus.write(Addr::new(0, 0x4016), 0x00);
    let mut shifted = 0u16;
    for _ in 0..16 {
        shifted = (shifted << 1) | u16::from(machine.bus.read(Addr::new(0, 0x4017)) & 0x01);
    }
    assert_eq!(shifted, register, "the same serial order as port 1");
}

#[test]
fn multitap_detect_and_read() {
    // Spec 10 acceptance 4 and fullsnes MP5's detection: with the strobe on, the multitap forces
    // its second line high (A = $FF); with the strobe low, pad 3's first eight bits follow (B).
    let mut machine = fresh();
    machine
        .set_ports(DeviceKind::Pad, DeviceKind::Multitap)
        .unwrap();
    let mut input = Input::default();
    input.pads[1] = Buttons::B; // pad 2
    input.pads[2] = Buttons::A; // pad 3
    machine.set_input(&input);
    // WRIO bit 7 selects pads 2/3 (1) or 4/5 (0); the reset value is $FF, so it already
    // puts the auto-read on pads 2/3.
    machine.bus.io.wrio = 0x80;

    machine.bus.write(Addr::new(0, 0x4016), 0x01);
    let mut a = 0u8;
    for _ in 0..8 {
        a = (a << 1) | u8::from(machine.bus.read(Addr::new(0, 0x4017)) & 0x02 != 0);
    }
    machine.bus.write(Addr::new(0, 0x4016), 0x00);
    let mut b = 0u8;
    for _ in 0..8 {
        b = (b << 1) | u8::from(machine.bus.read(Addr::new(0, 0x4017)) & 0x02 != 0);
    }
    assert_eq!(a, 0xFF, "the strobe forces the multitap's bit 1 high");
    assert_ne!(b, 0xFF, "a pad answers, so the port is a multitap");

    // With the auto-read, pad 2 is JOY2 and pad 3 is JOY4 (fullsnes MP5: "Player 3 data will
    // obviously show up in JOY4 register, not in JOY3 register").
    machine.bus.io.nmitimen = 0x01;
    machine.bus.ppu.line = 225;
    machine.bus.on_line_events(LineEvents(LineEvents::VBLANK));
    assert_eq!(
        u16::from_le_bytes([
            machine.bus.read(Addr::new(0, 0x421A)),
            machine.bus.read(Addr::new(0, 0x421B)),
        ]),
        0x8000,
        "pad 2's B is JOY2"
    );
    assert_eq!(
        u16::from_le_bytes([
            machine.bus.read(Addr::new(0, 0x421E)),
            machine.bus.read(Addr::new(0, 0x421F)),
        ]),
        0x0080,
        "pad 3's A is JOY4"
    );
}

#[test]
fn multitap_wrio_bit7_clear_selects_pads_4_and_5() {
    // fullsnes MP5: "[4201h].Bit7=0 ;-select Player 4/5 ... [4201h].Bit7=1 ;-select Player 2/3" —
    // with bit 7 clear the manual read returns pads 4/5 instead of 2/3.
    let mut machine = fresh();
    machine
        .set_ports(DeviceKind::Pad, DeviceKind::Multitap)
        .unwrap();
    let mut input = Input::default();
    input.pads[1] = Buttons::B;
    input.pads[2] = Buttons::A;
    input.pads[3] = Buttons::START; // pad 4
    input.pads[4] = Buttons::SELECT; // pad 5
    machine.set_input(&input);
    machine.bus.io.wrio = 0;
    machine.bus.write(Addr::new(0, 0x4016), 0x01);
    machine.bus.write(Addr::new(0, 0x4016), 0x00);
    // Pads 4 and 5 are the two data lines in the same sixteen clocks: bit 0 is pad 4 and bit 1
    // pad 5, exactly as pads 2/3 are with bit 7 set.
    let mut pad4 = 0u16;
    let mut pad5 = 0u16;
    for _ in 0..16 {
        let byte = machine.bus.read(Addr::new(0, 0x4017));
        pad4 = (pad4 << 1) | u16::from(byte & 0x01);
        pad5 = (pad5 << 1) | u16::from(byte & 0x02 != 0);
    }
    assert_eq!(pad4, input.pads[3].register(), "bit 0 is pad 4");
    assert_eq!(pad5, input.pads[4].register(), "bit 1 is pad 5");
}

#[test]
fn mouse_report_layout() {
    // fullsnes "SNES Controllers Mouse": 1-8 unused 0, 9 right, 10 left, 11-12 sensitivity,
    // 13-16 ID 0001, 17 vertical direction, 18-24 vertical offset, 25 horizontal direction,
    // 26-32 horizontal offset.
    let mut machine = fresh();
    machine
        .set_ports(DeviceKind::Mouse, DeviceKind::None)
        .unwrap();
    let input = Input {
        mouse: MouseInput {
            dx: -5,
            dy: 3,
            left: true,
            right: false,
        },
        ..Input::default()
    };
    machine.set_input(&input);
    machine.bus.write(Addr::new(0, 0x4016), 0x01);
    machine.bus.write(Addr::new(0, 0x4016), 0x00);
    let mut report = 0u32;
    for _ in 0..32 {
        report = (report << 1) | u32::from(machine.bus.read(Addr::new(0, 0x4016)) & 0x01);
    }
    let expected = (1 << 22) | (1 << 16) | (3 << 8) | (1 << 7) | 5;
    assert_eq!(report, expected, "report ${report:08X}");
    assert_eq!(report & 0x0F00_0000, 0, "the first eight bits are 0");
    assert_eq!((report >> 16) & 0xF, 0b0001, "the ID nibble is 0001");
}

#[test]
fn mouse_offsets_clear_on_read() {
    let mut machine = fresh();
    machine
        .set_ports(DeviceKind::Mouse, DeviceKind::None)
        .unwrap();
    let input = Input {
        mouse: MouseInput {
            dx: 10,
            dy: 0,
            left: false,
            right: false,
        },
        ..Input::default()
    };
    machine.set_input(&input);
    for pass in 0..2 {
        machine.bus.write(Addr::new(0, 0x4016), 0x01);
        machine.bus.write(Addr::new(0, 0x4016), 0x00);
        let mut report = 0u32;
        for _ in 0..32 {
            report = (report << 1) | u32::from(machine.bus.read(Addr::new(0, 0x4016)) & 0x01);
        }
        if pass == 0 {
            assert_eq!(report & 0x7F, 10, "the first read carries the motion");
        } else {
            assert_eq!(report & 0x7F, 0, "a read resets the offsets");
        }
    }
}

#[test]
fn mouse_sensitivity_cycles() {
    // fullsnes "SNES Controllers Mouse": a clock while the strobe is high increments the
    // sensitivity, wrapping 2 → 0.
    let mut machine = fresh();
    machine
        .set_ports(DeviceKind::Mouse, DeviceKind::None)
        .unwrap();
    for expected in [1u32, 2, 0] {
        machine.bus.write(Addr::new(0, 0x4016), 0x01);
        machine.bus.read(Addr::new(0, 0x4016)); // the clock while STB=1
        machine.bus.write(Addr::new(0, 0x4016), 0x00);
        let mut report = 0u32;
        for _ in 0..32 {
            report = (report << 1) | u32::from(machine.bus.read(Addr::new(0, 0x4016)) & 0x01);
        }
        assert_eq!((report >> 20) & 0x3, expected, "sensitivity {expected}");
    }
}

#[test]
fn scope_report_layout() {
    // fullsnes "SNES Controllers SuperScope": 1 fire, 2 cursor, 3 turbo, 4 pause, 5-6 0,
    // 7 offscreen, 8 noise, 9-12 1, 13-16 ID 1111.
    let mut machine = fresh();
    machine
        .set_ports(DeviceKind::Pad, DeviceKind::Scope)
        .unwrap();
    let input = Input {
        scope: ScopeInput {
            x: 100,
            y: 50,
            on_picture: true,
            fire: true,
            cursor: true,
            turbo: false,
            pause: false,
        },
        ..Input::default()
    };
    machine.set_input(&input);
    machine.bus.write(Addr::new(0, 0x4016), 0x01);
    machine.bus.write(Addr::new(0, 0x4016), 0x00);
    let mut report = 0u16;
    for _ in 0..16 {
        report = (report << 1) | u16::from(machine.bus.read(Addr::new(0, 0x4017)) & 0x01);
    }
    assert_eq!(
        report, 0xC0FF,
        "fire and cursor, the $0F ID, report ${report:04X}"
    );
    assert_eq!(report & 0x0F, 0x0F, "the ID nibble is 1111");
}

#[test]
fn a_scope_in_port_1_is_refused_in_one_line() {
    // spec 10 §2: the gun "will only function properly when plugged into Port 2".
    let mut machine = fresh();
    let why = machine
        .set_ports(DeviceKind::Scope, DeviceKind::Pad)
        .unwrap_err();
    assert_eq!(why, "refused: the Super Scope is port 2 only");
    let why = machine
        .set_ports(DeviceKind::Multitap, DeviceKind::Multitap)
        .unwrap_err();
    assert_eq!(why, "refused: one multitap, not one on each port");
}

#[test]
fn two_runs_with_the_same_input_agree() {
    // spec 10 §3.2: the input is a per-frame value, so the same script gives the same frames.
    let script = |frame: u64| {
        let mut input = Input::default();
        input.pads[0] = if frame.is_multiple_of(2) {
            Buttons::B
        } else {
            Buttons::NONE
        };
        input.mouse.dx = if frame.is_multiple_of(3) { 4 } else { -2 };
        input.mouse.dy = 1;
        input.scope.fire = frame.is_multiple_of(5);
        input
    };
    let run = || {
        let rom = common::synth_lorom(0x8000, &[0xEA]);
        let cart = Cartridge::new(rom).unwrap();
        let mut machine = Machine::new(cart);
        machine
            .set_ports(DeviceKind::Mouse, DeviceKind::Scope)
            .unwrap();
        for frame in 0..60 {
            machine.set_input(&script(frame));
            machine.run_frame();
        }
        machine.frame_checksum()
    };
    assert_eq!(run(), run());
}

///
/// fullsnes "SNES Unpredictable Things", the unused-bits table: "4016h FCh JOYA Bit7-2 are open
/// bus" and "4017h E0h JOYB Bit7-5 are open bus". `$4017`'s bits 4-2 are its own data lines, so
/// they read zero with no pad rather than repeating the data bus.
#[test]
fn the_manual_registers_take_only_their_documented_open_bus_bits() {
    let mut m = fresh();
    m.bus.mdr = 0xFC;
    m.bus.joypad.strobe = 0;
    assert_eq!(
        m.bus.read(Addr::new(0, 0x4016)),
        0xFC,
        "fullsnes: JOYA's bits 7-2 are open bus ($FC) and bits 1-0 are the port's own lines"
    );
    assert_eq!(
        m.bus.read(Addr::new(0, 0x4017)),
        0xFC,
        "fullsnes: JOYB's bits 7-5 are open bus ($E0), bits 4-2 are grounded and read 1, and \
         bits 1-0 are the empty port's own lines"
    );
}
