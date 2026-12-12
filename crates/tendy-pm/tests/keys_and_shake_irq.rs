//! PM.S6: the pad, the shake sensor and the interrupts they latch
//! (`04-pokemon-mini.md` §11 slice S6, §8.2 `keys_and_shake_irq`).

use tendy_core::Buttons;
use tendy_pm::cpu::{FLAG_C, FLAG_I0, FLAG_I1, FLAG_Z};
use tendy_pm::keys::{
    ACT4_SHOCK, IRQ_A, IRQ_B, IRQ_C, IRQ_DOWN, IRQ_LEFT, IRQ_POWER, IRQ_RIGHT, IRQ_SHOCK, IRQ_UP,
    Keys, PAD_A, PAD_B, PAD_C, PAD_DOWN, PAD_LEFT, PAD_POWER, PAD_RELEASED, PAD_RIGHT, PAD_UP,
};
use tendy_pm::{Bus, Cpu};

/// Each button, its `$2052` bit, its `$2029` status bit and its interrupt number, in the order
/// the hardware numbers them.
const BUTTONS: [(Buttons, u8, u8, u8); 8] = [
    (Buttons::A, PAD_A, 0x01, IRQ_A),
    (Buttons::B, PAD_B, 0x02, IRQ_B),
    (Buttons::X, PAD_C, 0x04, IRQ_C),
    (Buttons::UP, PAD_UP, 0x08, IRQ_UP),
    (Buttons::DOWN, PAD_DOWN, 0x10, IRQ_DOWN),
    (Buttons::LEFT, PAD_LEFT, 0x20, IRQ_LEFT),
    (Buttons::RIGHT, PAD_RIGHT, 0x40, IRQ_RIGHT),
    (Buttons::START, PAD_POWER, 0x80, IRQ_POWER),
];

/// The one rule the interrupt controller applies to the pad, so the test can follow a press all
/// the way to the vector the core enters: PokeMini walks the key status from bit 7 down (power
/// first, A last), and a key's vector is its interrupt number times two (`MinxCPU_CallIRQ(intr
/// << 1)`). The priority walk and the enable bytes are the controller's (`04-pokemon-mini.md`
/// §11 slice S5).
fn pending_key(keys: &Keys) -> Option<u8> {
    let status = keys.key_irq_status();
    if status == 0 {
        return None;
    }
    // Bit 0 is A (`$1C`) and bit 7 is power (`$15`): the numbers run backwards.
    let bit = 7 - status.leading_zeros() as u8;
    Some((IRQ_A - bit) << 1)
}

/// A flat RAM bus with an empty `irq_handle`: the test asks the core for the interrupt itself.
struct Ram(Vec<u8>);

impl Ram {
    fn new() -> Self {
        Self(vec![0; 0x100_0000])
    }
}

impl Bus for Ram {
    fn read(&mut self, addr: u32) -> u8 {
        self.0[(addr & 0xFF_FFFF) as usize]
    }

    fn write(&mut self, addr: u32, value: u8) {
        self.0[(addr & 0xFF_FFFF) as usize] = value;
    }
}

/// The acceptance test: A/B/C/Power and the D-pad land on their own `$2052` bit and raise their
/// own interrupt once per press, the shake sensor on `L` raises `$10`, and the pending key
/// reaches the core as the vector it enters.
#[test]
fn keys_and_shake_irq() {
    for (button, pad_bit, status_bit, irq) in BUTTONS {
        let mut keys = Keys::new();
        assert_eq!(
            keys.pad(),
            PAD_RELEASED,
            "{button:?}: the pad starts released"
        );

        keys.set_buttons(button);
        assert_eq!(keys.pad(), PAD_RELEASED & !pad_bit, "{button:?} on $2052");
        assert_eq!(keys.key_irq_status(), status_bit, "{button:?} on $2029");
        assert_eq!(keys.read(0x52), Some(keys.pad()), "{button:?}: $2052 read");
        assert_eq!(keys.read(0x29), Some(status_bit), "{button:?}: $2029 read");
        assert_eq!(pending_key(&keys), Some(irq << 1), "{button:?} vector");

        // Held down: no second interrupt.
        keys.ack_key_irq(0xFF);
        keys.set_buttons(button);
        assert_eq!(keys.key_irq_status(), 0, "{button:?} held: no repeat");

        // Released and pressed again: a new interrupt.
        keys.set_buttons(Buttons::NONE);
        assert_eq!(keys.pad(), PAD_RELEASED);
        assert_eq!(
            keys.key_irq_status(),
            0,
            "{button:?} released: no interrupt"
        );
        keys.set_buttons(button);
        assert_eq!(
            keys.key_irq_status(),
            status_bit,
            "{button:?} pressed again"
        );
    }

    // A press can come two at once: both bits latch, and the high bit (right) is the first vector.
    let mut keys = Keys::new();
    keys.set_buttons(Buttons::B.with(Buttons::RIGHT));
    assert_eq!(keys.key_irq_status(), 0x42);
    assert_eq!(pending_key(&keys), Some(IRQ_RIGHT << 1));

    // The sensor is not a pad bit: `L` moves no bit of `$2052` and latches `$202A` bit 6.
    let mut keys = Keys::new();
    keys.set_buttons(Buttons::L);
    assert_eq!(
        keys.pad(),
        PAD_RELEASED,
        "L is the shake sensor, not a button"
    );
    assert_eq!(keys.read_act4(), ACT4_SHOCK, "$202A bit 6");
    assert_eq!(IRQ_SHOCK, 0x10);

    // Shaken again only after it is released, and the game clears the bit by writing a one.
    keys.set_buttons(Buttons::L);
    assert_eq!(keys.read_act4(), ACT4_SHOCK, "holding L is one shake");
    keys.write_act4(ACT4_SHOCK);
    assert_eq!(keys.read_act4(), 0, "the write acknowledged it");
    keys.set_buttons(Buttons::L);
    assert_eq!(keys.read_act4(), 0, "still held: no second shake");
    keys.set_buttons(Buttons::NONE);
    keys.set_buttons(Buttons::L);
    assert_eq!(keys.read_act4(), ACT4_SHOCK, "a new shake raises it again");

    // The pending key reaches the core: the vector table at page 0 says where the handler is,
    // and entering pushes the interrupted state (bank, PC, flags) and disables interrupts.
    let mut keys = Keys::new();
    let mut ram = Ram::new();
    ram.0[usize::from(IRQ_A << 1)] = 0x00;
    ram.0[usize::from((IRQ_A << 1) + 1)] = 0x02;

    let mut cpu = Cpu::new();
    cpu.pc = 0x0100;
    cpu.sp = 0x1FF0;
    cpu.f = FLAG_C | FLAG_Z; // Both interrupt-enable bits clear: interrupts on.

    keys.set_buttons(Buttons::A);
    let vector = pending_key(&keys).expect("A key pending");
    assert_eq!(vector, 0x38);
    assert!(cpu.request_irq(vector));
    assert_eq!(cpu.step(&mut ram), 20);

    assert_eq!(cpu.pc, 0x0200, "the handler from the vector table");
    assert_eq!(cpu.sp, 0x1FEC, "bank, PC and flags pushed");
    assert_eq!(ram.0[0x1FEC], FLAG_C | FLAG_Z, "the interrupted flags");
    assert_eq!((ram.0[0x1FED], ram.0[0x1FEE]), (0x00, 0x01), "PC pushed");
    assert_eq!(cpu.f, FLAG_I0 | FLAG_I1 | FLAG_C | FLAG_Z, "handler flags");
}

/// The register interface a memory map wires in, and the reset state.
#[test]
fn registers_and_reset() {
    let mut keys = Keys::new();
    assert_eq!(keys.read(0x52), Some(0xFF));
    assert_eq!(keys.read(0x29), Some(0x00));
    assert_eq!(keys.read(0x2A), None, "$202A belongs to the controller");
    assert_eq!(keys.read(0x50), None);

    // The pad is read-only: a write is taken and ignored.
    assert!(keys.write(0x52, 0x00));
    assert_eq!(keys.pad(), 0xFF);
    // `$2029` clears the bits the write names and leaves the rest.
    keys.press(PAD_A | PAD_B);
    assert_eq!(keys.key_irq_status(), 0x03);
    assert!(keys.write(0x29, 0x01));
    assert_eq!(keys.key_irq_status(), 0x02);
    // A register this module does not own is not taken.
    assert!(!keys.write(0x50, 0x00));

    keys.reset();
    assert_eq!(keys.pad(), PAD_RELEASED);
    assert_eq!(keys.key_irq_status(), 0);
    assert_eq!(keys.read_act4(), 0);
    keys.shake(true);
    assert_eq!(keys.read_act4(), ACT4_SHOCK);
    keys.reset();
    assert_eq!(keys.read_act4(), 0, "a reset drops the sensor latch too");
}
