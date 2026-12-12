//! Hand-assembled V810 programs (`02-virtual-boy.md` §8.2): boot from the reset slot,
//! exceptions through the vector table, an interrupt, and the instruction cache.
//!
//! Every program is assembled here from the manual's instruction formats; the image is
//! synthetic and carries no Nintendo bytes.

use tendy_vb::v810::interrupt::InterruptRequest;
use tendy_vb::{Bus, CpuV810};

/// A 256 KiB image, the size of a real pak.
const SIZE: usize = 0x40000;
/// Where a cartridge's first instruction lands in the V810 address space.
const LOAD: u32 = 0x0700_0000;
/// The reset slot: the last 16 bytes of the image, fetched from `0xFFFFFFF0`.
const RESET_SLOT: u32 = (SIZE - 0x10) as u32;

// Instruction encodings, from the V810 manual's formats. Format I packs reg2 in bits 9-5 and
// reg1 in bits 4-0; format II puts a 5-bit immediate where reg1 would be.

fn movea(reg1: u16, reg2: u16, immediate: u16) -> [u16; 2] {
    [(0b101000 << 10) | (reg2 << 5) | reg1, immediate]
}

fn movhi(reg1: u16, reg2: u16, immediate: u16) -> [u16; 2] {
    [(0b101111 << 10) | (reg2 << 5) | reg1, immediate]
}

fn add_imm(reg2: u16, immediate: i16) -> u16 {
    (0b010001 << 10) | (reg2 << 5) | (immediate as u16 & 0x1F)
}

fn cmp_imm(reg2: u16, immediate: i16) -> u16 {
    (0b010011 << 10) | (reg2 << 5) | (immediate as u16 & 0x1F)
}

fn div(reg1: u16, reg2: u16) -> u16 {
    (0b001001 << 10) | (reg2 << 5) | reg1
}

fn jmp(reg1: u16) -> u16 {
    (0b000110 << 10) | reg1
}

fn jr(displacement: i32) -> [u16; 2] {
    let displacement = displacement as u32;
    [
        (0b101010 << 10) | ((displacement >> 16) & 0x3FF) as u16,
        displacement as u16,
    ]
}

fn bne(displacement: i16) -> u16 {
    (0b10 << 14) | (0xA << 9) | (displacement as u16 & 0x1FF)
}

fn ldsr(system_register: u16, source: u16) -> u16 {
    (0b011100 << 10) | (source << 5) | system_register
}

fn stsr(system_register: u16, destination: u16) -> u16 {
    (0b011101 << 10) | (destination << 5) | system_register
}

fn cli() -> u16 {
    0b010110 << 10
}

fn trap(vector: u16) -> u16 {
    (0b011000 << 10) | vector
}

fn reti() -> u16 {
    0b011001 << 10
}

fn halt() -> u16 {
    0b011010 << 10
}

struct Image {
    rom: Vec<u8>,
}

impl Image {
    fn new() -> Self {
        Image { rom: vec![0; SIZE] }
    }

    fn put(&mut self, at: u32, halfwords: &[u16]) {
        for (i, halfword) in halfwords.iter().enumerate() {
            let at = at as usize + 2 * i;
            self.rom[at..at + 2].copy_from_slice(&halfword.to_le_bytes());
        }
    }

    fn bus(self) -> Bus {
        Bus::new(self.rom)
    }

    /// The image offset of a halfword fetched through the top mirror at `0xFFFF_0000 | code`.
    fn vector_at(code: u32) -> u32 {
        let address = 0xFFFF_0000 | code;
        let word_mask = (SIZE / 2 - 1) as u32;
        ((address >> 1) & word_mask) * 2
    }
}

fn run_until_halted(cpu: &mut CpuV810, bus: &mut Bus, max_steps: usize) {
    for _ in 0..max_steps {
        if cpu.is_halted() {
            return;
        }
        cpu.step(bus);
    }
    panic!(
        "the program did not halt in {max_steps} instructions (pc {:08X})",
        cpu.pc()
    );
}

#[test]
fn reset_slot_enters_the_cartridge() {
    let mut image = Image::new();

    // The cartridge's entry point at the start of the ROM window.
    image.put(0, &movea(0, 2, 0x1234));
    image.put(4, &[halt()]);

    // The reset slot loads the window address into r1 and jumps through it.
    image.put(
        RESET_SLOT,
        &[
            movea(0, 1, 0)[0],
            movea(0, 1, 0)[1],
            movhi(1, 1, 0x0700)[0],
            movhi(1, 1, 0x0700)[1],
            jmp(1),
        ],
    );

    let mut bus = image.bus();
    let mut cpu = CpuV810::new();
    assert_eq!(cpu.pc(), 0xFFFF_FFF0, "reset fetches the last 16 bytes");

    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.register(1), LOAD);
    cpu.step(&mut bus);
    assert_eq!(cpu.pc(), LOAD, "the jump landed at the start of the image");

    run_until_halted(&mut cpu, &mut bus, 8);
    assert_eq!(cpu.register(2), 0x1234, "the entry point ran");
    assert_eq!(cpu.pc(), LOAD + 6);
}

#[test]
fn trap_enters_the_vector_table_and_reti_returns() {
    let mut image = Image::new();

    // Real boot code clears the reset PSW's NMI-pending bit before it can take exceptions.
    image.put(0, &movea(0, 1, 0));
    image.put(4, &[ldsr(5, 1)]);
    image.put(6, &[trap(0)]);
    image.put(8, &[halt()]);

    // TRAP 0 vectors to 0xFFFFFFA0; the handler sets a marker and returns.
    image.put(
        Image::vector_at(0xFFA0),
        &[movea(0, 2, 0x2222)[0], movea(0, 2, 0x2222)[1], reti()],
    );

    let mut bus = image.bus();
    let mut cpu = CpuV810::new();
    cpu.set_pc(LOAD);

    cpu.step(&mut bus);
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.pc(), 0xFFFF_FFA0, "the trap went through the table");
    assert_eq!(cpu.ecr(), 0xFFA0);
    assert_eq!(cpu.eipc(), LOAD + 8, "EIPC holds the return address");
    assert_eq!(
        (cpu.psw_value() >> 14) & 1,
        1,
        "EP is set inside the handler"
    );

    run_until_halted(&mut cpu, &mut bus, 8);
    assert_eq!(cpu.register(2), 0x2222);
    assert_eq!(cpu.pc(), LOAD + 10);
    assert_eq!((cpu.psw_value() >> 14) & 1, 0, "RETI restored PSW");
}

#[test]
fn an_exception_with_nmi_pending_is_fatal() {
    let mut image = Image::new();
    image.put(0, &[trap(0)]);

    let mut bus = image.bus();
    let mut cpu = CpuV810::new();
    cpu.set_pc(LOAD);

    cpu.step(&mut bus);
    assert!(cpu.is_halted(), "NP set at reset makes an exception fatal");
    assert_eq!(cpu.ecr(), 0xFFA0);
    assert_eq!(cpu.pc(), LOAD + 2);
}

#[test]
fn a_divide_by_zero_raises_the_fatal_vector() {
    let mut image = Image::new();

    image.put(0, &movea(0, 1, 0)); // divisor 0
    image.put(4, &[ldsr(5, 1)]); // clear the reset NMI-pending bit first
    image.put(6, &movea(0, 2, 10)); // dividend
    image.put(10, &[div(1, 2)]);
    image.put(12, &[halt()]);

    // 0xFF80 is the integer divide-by-zero exception, reaching 0xFFFFFF80.
    image.put(Image::vector_at(0xFF80), &[halt()]);

    let mut bus = image.bus();
    let mut cpu = CpuV810::new();
    cpu.set_pc(LOAD);

    for _ in 0..4 {
        cpu.step(&mut bus);
    }

    assert_eq!(cpu.pc(), 0xFFFF_FF80);
    assert_eq!(cpu.ecr(), 0xFF80);
    assert_eq!(cpu.eipc(), LOAD + 12);
    assert_eq!(cpu.register(2), 10, "the dividend is untouched");
}

#[test]
fn an_interrupt_enters_its_vector_and_reti_restores_the_level() {
    let mut image = Image::new();

    image.put(0, &movea(0, 1, 0));
    image.put(4, &[ldsr(5, 1)]); // PSW = 0: clear NMI pending and the interrupt mask
    image.put(6, &[cli()]);
    image.put(8, &jr(0)); // wait here

    // Timer 0 vectors to 0xFFFFFE10; the handler counts and returns.
    image.put(Image::vector_at(0xFE10), &[add_imm(2, 1), reti()]);

    let mut bus = image.bus();
    let mut cpu = CpuV810::new();
    cpu.set_pc(LOAD);

    cpu.step(&mut bus);
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.pc(), LOAD + 8);

    cpu.request_interrupt(InterruptRequest::TimerZero);
    assert_eq!(cpu.pc(), 0xFFFF_FE10);
    assert_eq!(cpu.ecr(), 0xFE10);
    assert_eq!(
        (cpu.psw_value() >> 16) & 0xF,
        2,
        "masked at this level and below"
    );
    assert_eq!(cpu.psw_value() & (1 << 12), 1 << 12, "ID is set");

    // The handler counts and returns; the program then waits in its loop.
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.register(2), 1);
    assert_eq!(cpu.pc(), LOAD + 8, "RETI returned to the wait loop");
    assert_eq!((cpu.psw_value() >> 16) & 0xF, 0, "the level was restored");
}

#[test]
fn the_bus_timer_interrupt_reaches_the_cpu_vector() {
    let mut image = Image::new();

    image.put(0, &movea(0, 1, 0));
    image.put(4, &[ldsr(5, 1)]); // PSW = 0: clear NMI pending, mask no interrupts
    image.put(6, &jr(0)); // wait here

    // Timer 0's vector is 0xFFFFFE10; the handler counts and returns.
    image.put(Image::vector_at(0xFE10), &[add_imm(2, 1), reti()]);

    let mut bus = image.bus();
    // Reload 1, the 20 µs interval, timer and its interrupt enabled: TCR bits 0, 3 and 4.
    bus.set_u16(0x0200_0018, 1);
    bus.set_u16(0x0200_0020, 0x19);

    let mut cpu = CpuV810::new();
    cpu.set_pc(LOAD);

    let mut raised = false;
    for _ in 0..1000 {
        let cycles = cpu.step(&mut bus);
        if let Some(request) = bus.step(cycles) {
            cpu.request_interrupt(request);
            raised = true;
            break;
        }
    }
    assert!(raised, "the bus's timer line reached the CPU");
    assert_eq!(
        cpu.pc(),
        0xFFFF_FE10,
        "the interrupt entered the timer vector"
    );

    // The handler counts and returns to the wait loop.
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert_eq!(cpu.register(2), 1);
    assert_eq!(cpu.pc(), LOAD + 6, "RETI returned to the loop");
}

#[test]
fn the_instruction_cache_runs_a_loop_and_reads_its_control_word() {
    let mut image = Image::new();

    image.put(0, &movea(0, 1, 2)); // CHCW: enable the instruction cache
    image.put(4, &[ldsr(24, 1)]);
    image.put(6, &[stsr(24, 3)]);
    image.put(8, &movea(0, 2, 0));
    image.put(12, &[add_imm(2, 1)]);
    image.put(14, &[cmp_imm(2, 15)]);
    image.put(16, &[bne(-4)]);
    image.put(18, &[halt()]);

    let mut bus = image.bus();
    let mut cpu = CpuV810::new();
    cpu.set_pc(LOAD);

    run_until_halted(&mut cpu, &mut bus, 200);
    assert_eq!(cpu.register(2), 15, "the cached loop counted to 15");
    assert_eq!(cpu.register(3), 2, "CHCW reads back the enable bit");
    assert!(cpu.cache_enabled());
}
