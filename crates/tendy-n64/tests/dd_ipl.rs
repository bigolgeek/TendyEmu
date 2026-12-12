//! The 64DD's IPL ROM and the boot it performs (`01-addons.md` §4.10, slice D3: "boot test").
//!
//! The IPL is Nintendo firmware and is never committed: every test here hand-assembles a 4 MiB
//! stub IPL, so the window, the drive's ASIC ID and the boot path are exercised with bytes this
//! file can explain. The stub sets its region, seeks to LBA 24 — the block a type 0 disk's ROM
//! area starts at — reads that block's first sector through the drive and the PI's domain 2,
//! parks the disk's identifying word where the real IPL parks it (`$8000_01A0`), and jumps to
//! the game the sector carries at `$8026_0000`.

use tendy_n64::boot::IPL3_ENTRY_VADDR;
use tendy_n64::dd::drive::{ASIC_ID, ASIC_CMD_STATUS};
use tendy_n64::dd::ipl::{IPL_BASE, IPL_BYTES, IplRom};
use tendy_n64::dd::{retail_offsets, RETAIL_BYTES, SECTORS_PER_BLOCK};
use tendy_n64::pi::Pi;
use tendy_n64::{Bus, DdDisk, Machine, N64Bus, DEFAULT_RDRAM_BYTES};

/// The PI domain 1 timing the stub's header carries (`$00..$04`): the ROM's own IPL3 timing.
const TIMING: [u8; 4] = [0x80, 0x37, 0x12, 0x40];

/// The word the stub reads from the boot sector and parks at `$8000_01A0`: this disk's identity.
const ID_WORD: u32 = 0x4445_4D4F; // "DEMO"

/// The marker the booted game writes to `$8000_0200`.
const GAME_MARKER: u32 = 0x600D;

/// Where a 64DD game's boot block is loaded and entered (§4.3, "code `$8026_0000`").
const GAME_ENTRY: u32 = 0x8026_0000;

/// MIPS I-type instruction word.
const fn i_type(op: u32, rs: u32, rt: u32, imm: i16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | ((imm as u16) as u32)
}

/// MIPS I-type instruction word with an unsigned 16-bit immediate.
const fn u_type(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (imm as u32)
}

/// MIPS R-type instruction word.
const fn r_type(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

/// Waits for the PI's direct-write window to close. The host writes the ASIC one register at a
/// time and cannot touch the bus again until the access has landed — a write into a busy bus is
/// dropped and latches the PI's error — so every register write in the stub is spaced by a poll
/// of `PI_STATUS` bit 1 (`IO_BUSY`).
fn wait_pi_io(program: &mut Vec<u32>) {
    program.push(i_type(0x23, 18, 9, 0x0010)); // lw   t1, 0x10(s2)  PI_STATUS
    program.push(u_type(0x0C, 9, 9, 0x0002)); // andi t1, t1, 2     IO_BUSY
    program.push(i_type(0x05, 9, 0, -3)); // bne  t1, zero, -3
    program.push(0); // nop
}

/// Writes one halfword of the drive's register block: the value goes into `ASIC_DATA`-style `t0`,
/// then `sh t0, offset(s0)`, then the bus waits.
fn write_drive_half(program: &mut Vec<u32>, offset: i16, value: u16) {
    program.push(u_type(0x0D, 0, 8, value)); // ori t0, zero, value
    program.push(i_type(0x29, 16, 8, offset)); // sh  t0, offset(s0)
    wait_pi_io(program);
}

/// The stub IPL's hand-assembled program, as big-endian words.
///
/// It runs from SP DMEM at `$A400_0040`, where PIF put the ROM's first block; `s0` is the drive's
/// window in KSEG1 and `s2` the PI's registers. Every address is written the way the real IPL
/// writes one: physical addresses into the PI's registers, KSEG1 for the ASIC's window.
fn stub_program() -> Vec<u32> {
    let mut p = Vec::new();
    p.push(u_type(0x0F, 0, 16, 0xA500)); // lui s0, 0xA500     the drive's window
    p.push(u_type(0x0F, 0, 18, 0xA460)); // lui s2, 0xA460     the PI's registers

    // The host sets the sector length it will read: 232 bytes on the disk's outer zone.
    write_drive_half(&mut p, 0x0528, 0x00E7); // ASIC_HOST_SECBYTE
    // LBA 24 is block 24: head 0, track 12, first block.
    write_drive_half(&mut p, 0x0500, 12); // ASIC_DATA: the seek's track
    write_drive_half(&mut p, 0x0508, 0x0001); // ASIC_CMD: ReadSeek

    // The mecha answers when the head is on the track: ASIC_STATUS bit 7 (BUSY) clears.
    // A 32-bit read puts the register in the high halfword (the block is 16 bits wide).
    p.push(i_type(0x23, 16, 9, 0x0508)); // lw   t1, 0x508(s0)  ASIC_STATUS
    p.push(u_type(0x0C, 9, 9, 0x0080)); // andi t1, t1, 0x0080_0000  BUSY
    p.push(i_type(0x05, 9, 0, -3)); // bne  t1, zero, -3
    p.push(0); // nop

    // Start the buffer manager in read mode and acknowledge the mecha interrupt.
    write_drive_half(&mut p, 0x0510, 0xD100); // ASIC_BM_CTL: start | read | ack

    // It fills the sector buffer and raises BM_INT (ASIC_STATUS bit 10), which the read that
    // sees it also acknowledges.
    p.push(i_type(0x23, 16, 9, 0x0508)); // lw   t1, 0x508(s0)  ASIC_STATUS
    p.push(u_type(0x0C, 9, 9, 0x0400)); // andi t1, t1, 0x0400_0000  BM_INT
    p.push(i_type(0x04, 9, 0, -3)); // beq  t1, zero, -3
    p.push(0); // nop

    // Program PI domain 2 — the drive's window — before draining the sector. The power-on
    // timing is slow enough that a 232-byte DMA would outlast the 38,000-cycle gap before the
    // buffer manager's next sector, and the copy would read the refilled buffer. The IPL
    // programs its own PI timing for the same reason.
    p.push(u_type(0x0D, 0, 8, 0x0000)); // ori t0, zero, 0
    for offset in [0x0024i16, 0x0028, 0x002C, 0x0030] {
        p.push(i_type(0x2B, 18, 8, offset)); // sw t0, offset(s2)  DOM2 LAT/PWD/PGS/RLS
    }

    // PI DMA: the sector buffer to the game's entry point. The PI's registers take physical
    // addresses, not the KSEG1 forms the CPU uses.
    p.push(u_type(0x0F, 0, 8, 0x0026)); // lui t0, 0x0026     DRAM 0x0026_0000
    p.push(i_type(0x2B, 18, 8, 0x0000)); // sw  t0, 0x0(s2)    PI_DRAM_ADDR
    p.push(u_type(0x0F, 0, 8, 0x0500)); // lui t0, 0x0500     the sector buffer
    p.push(u_type(0x0D, 8, 8, 0x0400)); // ori t0, t0, 0x400
    p.push(i_type(0x2B, 18, 8, 0x0004)); // sw  t0, 0x4(s2)    PI_CART_ADDR
    p.push(u_type(0x0D, 0, 8, 0x00E7)); // ori t0, zero, 0xE7 232 - 1
    p.push(i_type(0x2B, 18, 8, 0x000C)); // sw  t0, 0xC(s2)    PI_WR_LEN
    // Wait for the DMA: PI_STATUS bit 0 (DMA busy) clears when the transfer has landed.
    p.push(i_type(0x23, 18, 9, 0x0010)); // lw   t1, 0x10(s2)  PI_STATUS
    p.push(u_type(0x0C, 9, 9, 0x0001)); // andi t1, t1, 1     DMA busy
    p.push(i_type(0x05, 9, 0, -3)); // bne  t1, zero, -3
    p.push(0); // nop

    // The disk's identifying word, from the sector, to `$8000_01A0` where the IPL leaves it.
    p.push(i_type(0x23, 16, 10, 0x04E0)); // lw  t2, 0x4E0(s0)  sector + $E0
    p.push(u_type(0x0F, 0, 11, 0x8000)); // lui t3, 0x8000
    p.push(i_type(0x2B, 11, 10, 0x01A0)); // sw  t2, 0x1A0(t3)  $8000_01A0

    // Jump to the booted program.
    p.push(u_type(0x0F, 0, 12, 0x8026)); // lui t4, 0x8026
    p.push(r_type(12, 0, 0, 0, 0x08)); // jr  t4
    p.push(0); // nop (delay slot)
    p
}

/// The game's first sector: code at its first word, its identifying word at `$E0`.
fn game_program() -> Vec<u32> {
    vec![
        u_type(0x0F, 0, 8, 0x8000), // lui t0, 0x8000
        u_type(0x0D, 8, 8, 0x0200), // ori t0, t0, 0x0200
        u_type(0x0D, 0, 9, 0x600D), // ori t1, zero, 0x600D
        i_type(0x2B, 8, 9, 0x0000), // sw  t1, 0(t0)  $8000_0200
        i_type(0x04, 0, 0, -1),     // beq zero, zero, -1
        0,                          // nop
    ]
}

/// A 4 MiB stub IPL: header timing, the four characters at `$3B`, the region byte at `$9FF00`,
/// and the program at `$40` — the byte PIF's copy lands on the entry point.
fn ipl_image(id: [u8; 4], region: u8, program: &[u32]) -> Vec<u8> {
    let mut bytes = vec![0u8; IPL_BYTES];
    bytes[..4].copy_from_slice(&TIMING);
    bytes[0x3B..0x3F].copy_from_slice(&id);
    bytes[0x09_FF00] = region;
    for (at, word) in bytes[0x40..].chunks_exact_mut(4).zip(program) {
        at.copy_from_slice(&word.to_be_bytes());
    }
    bytes
}

/// One synthetic type 0 retail disk with the game in LBA 24's first sector, plus the retail
/// system record the container parser checks.
fn disk() -> DdDisk {
    let mut image = vec![0u8; RETAIL_BYTES];
    let offsets = retail_offsets(0).expect("a type 0 disk");
    let at = offsets[24];
    for (i, word) in game_program().iter().enumerate() {
        image[at + i * 4..at + i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    image[at + 0xE0..at + 0xE4].copy_from_slice(&ID_WORD.to_be_bytes());
    let mut record = vec![0u8; 0xE8];
    record[..4].copy_from_slice(&0xE848_D316u32.to_be_bytes()); // Japan
    record[4] = 0x10;
    record[5] = 0x10; // format type and a type 0 disk
    record[6..8].copy_from_slice(&1u16.to_be_bytes());
    record[0x1C..0x20].copy_from_slice(&0x8000_0400u32.to_be_bytes());
    record[0xE6..0xE8].copy_from_slice(&0xFFFFu16.to_be_bytes());
    for slot in [0usize, 1, 8, 9] {
        let at = offsets[slot];
        for sector in 0..SECTORS_PER_BLOCK {
            let from = at + sector * 0xE8;
            image[from..from + 0xE8].copy_from_slice(&record);
        }
    }
    DdDisk::parse(image).expect("a synthetic retail disk")
}

/// The window the ROM answers in, the ASIC ID its characters name, and the PIF boot status PIF
/// would hand a drive boot.
#[test]
fn the_ipl_window_and_asic_id_follow_the_fitted_rom() {
    let program = stub_program();
    for (id, asic) in [(*b"NDDJ", 3u32), (*b"NDXJ", 4)] {
        let mut machine = Machine::with_disk(
            IplRom::parse(ipl_image(id, 0xC3, &program)).expect("a stub IPL"),
            Some(disk()),
        );
        // PIF leaves the CPU in the IPL's own IPL3, booting the drive rather than a cartridge.
        assert_eq!(machine.cpu.pc, IPL3_ENTRY_VADDR);
        assert_eq!(machine.cpu.gpr[19], 1, "s3: the boot device is the drive");
        assert_eq!(machine.cpu.gpr[22], 0, "s6: a disk boot carries no CIC seed");
        // The window is the ROM's own bytes: header, characters, region byte and size.
        assert_eq!(machine.bus.read_u8(IPL_BASE), TIMING[0]);
        assert_eq!(machine.bus.read_u8(IPL_BASE + 0x3B), b'N');
        assert_eq!(machine.bus.read_u8(IPL_BASE + 0x09_FF00), 0xC3);
        assert_eq!(machine.bus.read_u8(IPL_BASE + IPL_BYTES as u32 - 1), 0);
        // The four characters set the drive's ASIC ID: 3 retail, 4 development.
        assert_eq!(machine.bus.read_u32(ASIC_ID), asic << 16);
        // PIF's boot status word says the drive is present (bit 3).
        assert_eq!(machine.bus.read_u32(0x1FC0_07E4), 1 << 3);
    }
}

/// The acceptance test: a stub IPL boots, reads its game from the disk's ROM area through the
/// drive and the PI's domain 2, and the entry runs with `$8000_01A0` filled.
#[test]
fn a_stub_ipl_boots_the_rom_area_game() {
    let mut machine = Machine::with_disk(
        IplRom::parse(ipl_image(*b"NDDJ", 0xC3, &stub_program())).expect("a stub IPL"),
        Some(disk()),
    );

    // The stub runs from SP DMEM until it has booked its seek to LBA 24's track.
    let mut steps = 0;
    while machine
        .bus
        .dd
        .as_ref()
        .expect("a drive")
        .mecha_response_due()
        .is_none()
    {
        machine.step();
        steps += 1;
        assert!(steps < 10_000, "the stub IPL never issued its seek");
    }
    // Let the command's write land on the PI bus before reading the register behind it.
    machine.bus.tick(1_200);
    assert_eq!(
        machine.bus.read_u32(ASIC_CMD_STATUS) & 0x0080_0000,
        0x0080_0000,
        "the drive is busy with the seek"
    );

    // The mecha's answer is two hundred million cycles out. Elapse the bus's clock rather than
    // execute the stub's poll loop for that long: every drive timer fires in order either way.
    let drive = machine.bus.dd.as_ref().expect("a drive");
    let due = drive.mecha_response_due().expect("a booked seek");
    let now = drive.now();
    machine.bus.tick(due - now + 1);

    // The rest — the buffer manager's sector, its DMA and the jump — is the CPU's work.
    let mut cycles = 0;
    while machine.bus.read_u32(0x0200) != GAME_MARKER {
        machine.run_cycles(20_000);
        cycles += 20_000;
        if cycles >= 2_000_000 {
            let ds = machine.bus.dd.as_ref().unwrap().sector_buffer()[..8].to_vec();
            eprintln!(
                "pc={:#x} cycles={} drive_now={} ds={:02x?} pi={:#x} status={:#x}",
                machine.cpu.pc,
                machine.cpu.cycles,
                machine.bus.dd.as_ref().unwrap().now(),
                ds,
                machine.bus.pi.read_u32(0x0460_0010),
                machine.bus.read_u32(ASIC_CMD_STATUS),
            );
        }
        assert!(cycles < 2_000_000, "the booted game never ran");
    }

    // The game the sector carried ran from `$8026_0000` and wrote its marker at `$8000_0200`.
    assert_eq!(
        machine.bus.read_u32(GAME_ENTRY & 0x1FFF_FFFF),
        game_program()[0],
        "the sector was DMA'd to the entry point"
    );
    // The stub left the disk's identifying word where the real IPL leaves it.
    assert_eq!(machine.bus.read_u32(0x01A0), ID_WORD);
    assert_eq!(machine.bus.read_u32(0x0200), GAME_MARKER);
}

/// A drive with no IPL fitted leaves the window exactly as it was, and the firmware never takes
/// a write: fitting the ROM must change nothing but the window.
#[test]
fn the_ipl_window_is_read_only_and_absent_without_a_rom() {
    let mut bus = N64Bus::new(DEFAULT_RDRAM_BYTES);
    bus.attach_drive(None);
    let probe = IPL_BASE + 0x234;
    assert_eq!(bus.read_u32(probe), Pi::open_bus_u32(probe));

    let mut rom = ipl_image(*b"NDDJ", 0xC3, &stub_program());
    rom[0x234] = 0x5A;
    bus.attach_ipl(IplRom::parse(rom).expect("a stub IPL"));
    assert_eq!(bus.read_u8(probe), 0x5A);
    bus.write_u32(probe, 0xDEAD_BEEF);
    bus.tick(1_200);
    assert_eq!(bus.read_u8(probe), 0x5A, "the firmware took a write");
}
