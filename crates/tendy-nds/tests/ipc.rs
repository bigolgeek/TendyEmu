//! IPC (`05-ds.md` §14 S3): `IPCSYNC`'s nibble each way and the two FIFOs, proved by programs the
//! two CPUs run against each other.

mod common;

use common::{SCRATCH, SPIN, image, ldr_pc, lsl_self, mov};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::Nds;
use tendy_nds::bus::{FIFO_RECV, IF, IPCFIFOCNT, IPCFIFOSEND, IPCSYNC, Side};
use tendy_nds::irq;

/// `ldrh rd, [rn]`.
const fn ldrh(rd: u32, rn: u32) -> u32 {
    0xE1D0_00B0 | (rn << 16) | (rd << 12)
}

/// `strh rd, [rn]`.
const fn strh(rd: u32, rn: u32) -> u32 {
    0xE1C0_00B0 | (rn << 16) | (rd << 12)
}

/// `and rd, rn, #imm` for an 8-bit immediate.
const fn and(rd: u32, rn: u32, imm: u32) -> u32 {
    0xE200_0000 | (rn << 16) | (rd << 12) | imm
}

/// `cmp rn, #imm`.
const fn cmp(rn: u32, imm: u32) -> u32 {
    0xE350_0000 | (rn << 16) | imm
}

/// `bne` back to `target` from `insn`, both in words.
const fn bne(insn: usize, target: usize) -> u32 {
    let offset = (target as u32).wrapping_sub(insn as u32 + 2) & 0x00FF_FFFF;
    0x1A00_0000 | offset
}

/// `str rd, [rn]`.
const fn str(rd: u32, rn: u32) -> u32 {
    0xE580_0000 | (rn << 16) | (rd << 12)
}

/// ARM9: publish `5` in its `IPCSYNC` nibble, wait for `$A` from the ARM7, then mark RAM.
#[rustfmt::skip]
const ARM9_PING: [u32; 14] = [
    ldr_pc(1, 0, 12),
    mov(0, 5),
    lsl_self(0, 8),
    strh(0, 1),
    ldrh(2, 1),
    and(2, 2, 0xF),
    cmp(2, 0xA),
    bne(7, 4),
    ldr_pc(1, 8, 13),
    mov(0, 0x39),
    str(0, 1),
    SPIN,
    0x0400_0180,
    SCRATCH,
];

/// ARM7: publish `$A`, wait for `5`, then mark RAM four bytes along.
#[rustfmt::skip]
const ARM7_PONG: [u32; 14] = [
    ldr_pc(1, 0, 12),
    mov(0, 0xA),
    lsl_self(0, 8),
    strh(0, 1),
    ldrh(2, 1),
    and(2, 2, 0xF),
    cmp(2, 5),
    bne(7, 4),
    ldr_pc(1, 8, 13),
    mov(0, 0x5A),
    str(0, 1),
    SPIN,
    0x0400_0180,
    SCRATCH + 4,
];

#[test]
fn the_two_cpus_ping_pong_through_the_sync_register() {
    let mut machine = Nds::new(image(&ARM9_PING, &ARM7_PONG)).unwrap();
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x1000],
        0x39,
        "the ARM9 saw the ARM7's nibble"
    );
    assert_eq!(
        machine.main_ram()[0x1004],
        0x5A,
        "and the ARM7 saw the ARM9's"
    );
}

/// ARM9: enable its FIFO, send `1`, `2`, `3`, raise the sync nibble, wait for a reply, keep it.
#[rustfmt::skip]
const ARM9_FIFO: [u32; 29] = [
    ldr_pc(5, 0, 24),       // r5 = IPCFIFOCNT
    mov(0, 1),
    lsl_self(0, 15),        // $8000: enabled
    strh(0, 5),
    ldr_pc(2, 4, 25),       // r2 = IPCFIFOSEND
    mov(0, 1),
    str(0, 2),
    mov(0, 2),
    str(0, 2),
    mov(0, 3),
    str(0, 2),
    ldr_pc(1, 11, 26),      // r1 = IPCSYNC
    mov(0, 1),
    lsl_self(0, 8),         // the ARM7's turn to read
    strh(0, 1),
    ldr_pc(3, 15, 27),      // r3 = IPCFIFORECV
    ldrh(4, 5),
    0xE204_4C01,            // and r4, r4, #$100: bit 8, the receive FIFO is still empty
    cmp(4, 0),
    bne(19, 16),
    0xE593_0000,            // ldr r0, [r3]
    ldr_pc(1, 21, 28),      // r1 = the marker
    str(0, 1),
    SPIN,
    0x0400_0184,
    0x0400_0188,
    0x0400_0180,
    0x0410_0000,
    SCRATCH,
];

/// ARM7: enable its FIFO, wait for the ARM9's nibble, add the three words, send the sum back.
#[rustfmt::skip]
const ARM7_FIFO: [u32; 22] = [
    ldr_pc(5, 0, 18),       // r5 = IPCFIFOCNT
    mov(0, 1),
    lsl_self(0, 15),
    strh(0, 5),
    ldr_pc(1, 4, 19),       // r1 = IPCSYNC
    ldrh(0, 1),
    and(0, 0, 0xF),
    cmp(0, 1),
    bne(8, 5),
    ldr_pc(3, 9, 20),       // r3 = IPCFIFORECV
    ldr_pc(2, 10, 21),      // r2 = IPCFIFOSEND
    0xE593_0000,            // ldr r0, [r3]
    0xE593_4000,            // ldr r4, [r3]
    0xE080_0004,            // add r0, r0, r4
    0xE593_4000,            // ldr r4, [r3]
    0xE080_0004,            // add r0, r0, r4
    str(0, 2),
    SPIN,
    0x0400_0184,
    0x0400_0180,
    0x0410_0000,
    0x0400_0188,
];

#[test]
fn the_fifos_carry_words_both_ways() {
    let mut machine = Nds::new(image(&ARM9_FIFO, &ARM7_FIFO)).unwrap();
    machine.run_frame();

    assert_eq!(
        machine.main_ram()[0x1000..0x1004],
        6u32.to_le_bytes(),
        "the ARM9 got the ARM7's sum of 1, 2 and 3"
    );
}

#[test]
fn the_fifo_status_bits_and_irq_edges_follow_the_queues() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);

    // Enabled, both FIFOs empty.
    bus.write16(0x0400_0000 + IPCFIFOCNT as u32, 0x8000);
    let cnt = bus.read16(0x0400_0000 + IPCFIFOCNT as u32);
    assert_eq!(cnt & 0x0101, 0x0101, "send and receive are both empty");
    assert_eq!(cnt & 0x0002, 0, "and neither is full");

    // The ARM7 asks for bit 18 on arrival, so the ARM9's first word is an edge.
    bus.set_side(Side::Arm7);
    bus.write16(0x0400_0000 + IPCFIFOCNT as u32, 0x8000 | 0x0400);
    bus.set_side(Side::Arm9);
    for word in [7u32, 8, 9] {
        bus.write32(0x0400_0000 + IPCFIFOSEND as u32, word);
    }
    bus.set_side(Side::Arm7);
    assert_ne!(
        bus.irq_flags(Side::Arm7) & irq::IPC_RECV_NOT_EMPTY,
        0,
        "the first word put IF bit 18 up on the receiving CPU"
    );
    let cnt = bus.read16(0x0400_0000 + IPCFIFOCNT as u32);
    assert_eq!(
        cnt & 0x0101,
        0x0001,
        "the ARM7's receive FIFO is no longer empty"
    );

    // Reading takes the oldest word and moves the sender's status with it.
    assert_eq!(bus.read32(FIFO_RECV), 7);
    assert_eq!(bus.read32(FIFO_RECV), 8);
    bus.set_side(Side::Arm9);
    let cnt = bus.read16(0x0400_0000 + IPCFIFOCNT as u32);
    assert_eq!(cnt & 0x0001, 0, "one word is still queued for the ARM7");

    bus.set_side(Side::Arm7);
    assert_eq!(bus.read32(FIFO_RECV), 9);
    bus.set_side(Side::Arm9);
    let cnt = bus.read16(0x0400_0000 + IPCFIFOCNT as u32);
    assert_eq!(cnt & 0x0001, 0x0001, "and now the send FIFO is empty again");
}

/// GBATEK, *IPCFIFO Notes*: the two FIFO IRQs are the rising edge of `IPCFIFOCNT.10 AND NOT .8`
/// (receive not empty) and `.2 AND .0` (send empty). Writing the control word can create that edge
/// when the condition already holds, and a read of an already empty FIFO is not a new one.
#[test]
fn enabling_an_ipc_irq_while_its_condition_holds_raises_it_once() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();

    // ARM9 queues a word for the ARM7 while the ARM7's receive IRQ is still off.
    bus.set_side(Side::Arm9);
    bus.write16(0x0400_0000 + IPCFIFOCNT as u32, 0x8000);
    bus.write32(0x0400_0000 + IPCFIFOSEND as u32, 0x1234);
    bus.set_side(Side::Arm7);
    assert_eq!(bus.irq_flags(Side::Arm7) & irq::IPC_RECV_NOT_EMPTY, 0);
    bus.write16(0x0400_0000 + IPCFIFOCNT as u32, 0x8000 | 0x0400);
    assert_ne!(
        bus.irq_flags(Side::Arm7) & irq::IPC_RECV_NOT_EMPTY,
        0,
        "enabling the receive IRQ with a word already queued puts IF bit 18 up"
    );

    // The ARM7 takes the word, which empties the ARM9's send FIFO.
    assert_eq!(bus.read32(FIFO_RECV), 0x1234);
    bus.set_side(Side::Arm9);
    assert_eq!(bus.irq_flags(Side::Arm9) & irq::IPC_SEND_EMPTY, 0);
    bus.write16(0x0400_0000 + IPCFIFOCNT as u32, 0x8000 | 0x0004);
    assert_ne!(
        bus.irq_flags(Side::Arm9) & irq::IPC_SEND_EMPTY,
        0,
        "enabling the send-empty IRQ with the FIFO already empty puts IF bit 17 up"
    );

    // An empty read gives the last word back, but it is not a second empty edge.
    bus.write32(0x0400_0000 + IF as u32, irq::IPC_SEND_EMPTY);
    bus.set_side(Side::Arm7);
    assert_eq!(bus.read32(FIFO_RECV), 0x1234);
    bus.set_side(Side::Arm9);
    assert_eq!(bus.irq_flags(Side::Arm9) & irq::IPC_SEND_EMPTY, 0);
}

#[test]
fn a_disabled_fifo_ignores_writes_and_peeks_on_a_read() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm9);
    bus.write32(0x0400_0000 + IPCFIFOSEND as u32, 0x1234);
    bus.set_side(Side::Arm7);
    assert_eq!(
        bus.read16(0x0400_0000 + IPCFIFOCNT as u32) & 0x0100,
        0x0100,
        "the write was ignored: the FIFO is still empty"
    );

    // With the FIFO enabled the word goes over, but the ARM7's own enable stays clear.
    bus.set_side(Side::Arm9);
    bus.write16(0x0400_0000 + IPCFIFOCNT as u32, 0x8000);
    bus.write32(0x0400_0000 + IPCFIFOSEND as u32, 0xABCD);
    bus.set_side(Side::Arm7);
    assert_eq!(
        bus.read32(FIFO_RECV),
        0xABCD,
        "disabled: the oldest word comes out but stays queued"
    );
    assert_eq!(bus.read32(FIFO_RECV), 0xABCD, "and again");

    // Enable it and the queue moves.
    bus.write16(0x0400_0000 + IPCFIFOCNT as u32, 0x8000);
    assert_eq!(bus.read32(FIFO_RECV), 0xABCD);
    assert_eq!(
        bus.read16(0x0400_0000 + IPCFIFOCNT as u32) & 0x0100,
        0x0100,
        "and now it is empty"
    );

    // An empty read gives the last word back and puts the error bit up.
    assert_eq!(bus.read32(FIFO_RECV), 0xABCD, "the last word comes back");
    assert_eq!(
        bus.read16(0x0400_0000 + IPCFIFOCNT as u32) & 0x4000,
        0x4000,
        "the error bit says the FIFO had nothing to give"
    );
}

#[test]
fn the_sync_register_passes_a_nibble_and_its_interrupt() {
    let mut machine = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    let bus = machine.bus();
    bus.set_side(Side::Arm7);
    bus.write16(0x0400_0000 + IPCSYNC as u32, 0x4000 | 0x0500); // enable IRQs, output 5
    bus.set_side(Side::Arm9);
    assert_eq!(bus.read16(0x0400_0000 + IPCSYNC as u32) & 0xF, 5);
    assert_eq!(
        bus.irq_flags(Side::Arm9) & 0x1_0000,
        0,
        "writing alone raises nothing"
    );

    bus.write16(0x0400_0000 + IPCSYNC as u32, 0x2000 | 0x0A00); // ask the ARM7, output $A
    assert_eq!(
        bus.irq_flags(Side::Arm7) & 0x1_0000,
        0x1_0000,
        "bit 13 puts IF bit 16 up on the other CPU"
    );
    assert_eq!(
        bus.read16(0x0400_0000 + IPCSYNC as u32) & 0x2000,
        0,
        "bit 13 clears itself"
    );
}
