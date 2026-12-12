//! PM.S3: the memory map, the cartridge mask and the FreeBIOS boot (`04-pokemon-mini.md`
//! §2, §3.1, §4, §8). The acceptance test is `freebios_boots_to_the_cartridge`: the bundled
//! FreeBIOS starts at the reset vector, finds a cartridge header at `$2100`, jumps through the
//! entry at `$2102`, and the cartridge's own code writes a marker into RAM.

use tendy_pm::Bus;
use tendy_pm::bios::{BIOS_LEN, Bios, FREEBIOS};
use tendy_pm::cart::{Cart, CartError, MAX_LEN, WINDOW_START};
use tendy_pm::cpu::{Cpu, Status};
use tendy_pm::memory::{IO_LEN, Memory, RAM_LEN};

/// How many instructions a cold boot may take before the test calls it stuck. FreeBIOS clears
/// RAM twice (8,192 iterations) and the LCD once, which is a few tens of thousands of steps.
const BOOT_BUDGET: u32 = 200_000;

#[test]
fn freebios_checksum() {
    assert_eq!(FREEBIOS.len(), BIOS_LEN);
    assert_eq!(tendy_core::crc32(&FREEBIOS), 0xB858_7FA1);

    // The image starts with the hard-reset vector, and the banner names the build.
    let bios = Bios::free();
    assert_eq!(bios.reset_vector(), 0x009A);
    let banner = &FREEBIOS[0x0FC0..];
    assert!(banner.starts_with(b"    Freeware    PokemonMini BIOS"));
    assert!(banner.windows(12).any(|word| word == b"Version  1.3"));

    // A user's dump is 4 KiB or it is not a BIOS.
    assert!(Bios::from_bytes(&FREEBIOS).is_some());
    assert!(Bios::from_bytes(&FREEBIOS[..BIOS_LEN - 1]).is_none());
    assert!(Bios::from_bytes(&[0; BIOS_LEN + 1]).is_none());

    // The window is 12 address lines wide, so the top of the space wraps onto the bottom.
    assert_eq!(bios.read(0x1000), bios.read(0x0000));
}

#[test]
fn memory_windows() {
    let mut memory = Memory::freebios();
    assert_eq!(memory.read(0x0000), 0x9A);
    assert_eq!(memory.read(0x0001), 0x00);

    // BIOS is read-only; RAM and the I/O register file take writes.
    memory.write(0x0000, 0x00);
    assert_eq!(memory.read(0x0000), 0x9A);
    memory.write(0x1FFE, 0x5A);
    assert_eq!(memory.read(0x1FFE), 0x5A);
    assert_eq!(memory.read(0x2000), 0x7F, "PM_IO_INIT's first register");
    memory.write(0x20FF, 0x00);
    assert_eq!(memory.read(0x20FF), 0x00);

    // With no cartridge the window and the rest of the bus read as erased.
    assert_eq!(memory.read(WINDOW_START), 0xFF);
    assert_eq!(memory.read(0x1F_FFFF), 0xFF);
    assert_eq!(memory.read(0x20_0000), 0xFF);
    assert_eq!(memory.read(0xFF_FFFF), 0xFF);

    assert_eq!(memory.ram().len(), RAM_LEN);
    assert_eq!(memory.io().len(), IO_LEN);
}

#[test]
fn cartridge_mask_mirrors() {
    // 8,704 bytes: not a power of two, so the window mirrors every 16 KiB and the gap between
    // the file and the mirror reads as erased flash.
    let mut image = vec![0u8; 0x2200];
    image[0x2100] = b'M';
    image[0x2101] = b'N';
    image[0x21FF] = 0x11;
    let cart = Cart::new(&image).unwrap();
    assert_eq!(cart.size(), 0x2200);
    assert_eq!(cart.mask(), 0x3FFF);
    assert_eq!(cart.read(0x2100), b'M');
    assert_eq!(cart.read(0x2100 + 0x4000), b'M');
    assert_eq!(cart.read(0x21FF), 0x11);
    assert_eq!(cart.read(0x22FF), 0xFF);

    let mut memory = Memory::freebios();
    memory.insert_cart(cart);
    assert_eq!(memory.read(0x2100), b'M');
    assert_eq!(memory.read(0x2101), b'N');
    assert_eq!(memory.read(0x2100 + 0x4000), b'M');

    // A power of two needs no padding: 2 MiB fills the window exactly.
    let full = Cart::new(&vec![0x5A; MAX_LEN]).unwrap();
    assert_eq!(full.mask(), MAX_LEN as u32 - 1);
    assert_eq!(full.read(0x1F_FFFF), 0x5A);
}

#[test]
fn cartridge_size_gate() {
    let short = vec![0u8; WINDOW_START as usize];
    assert!(matches!(Cart::new(&short), Err(CartError::Short)));
    assert!(Cart::new(&vec![0; WINDOW_START as usize + 1]).is_ok());
    assert!(Cart::new(&vec![0; MAX_LEN]).is_ok());
    let long = vec![0u8; MAX_LEN + 1];
    assert!(matches!(Cart::new(&long), Err(CartError::TooLarge)));
}

#[test]
fn freebios_boots_to_the_cartridge() {
    let mut image = vec![0xFFu8; 0x2218];
    image[0x2100] = b'M';
    image[0x2101] = b'N';

    // `$2102` is the header's reset location: a 16-bit relative jump to the code after the
    // header, exactly as a real cartridge's `F3 0B 01` does. FreeBIOS jumps here blindly.
    let entry = 0x220Fusize;
    image[0x2102] = 0xF3;
    let offset = (entry - 0x2105 + 1) as u16;
    image[0x2103..0x2105].copy_from_slice(&offset.to_le_bytes());
    assert_eq!(offset, 0x010B);

    // The cartridge's code: point X at RAM, load A with a marker, store it, halt. Only the
    // cartridge can write the marker, so it proves control reached here.
    image[entry..entry + 9].copy_from_slice(&[
        0xC6, 0xF0, 0x1F, // MOV X,#$1FF0
        0xC4, 0x5A, 0x5A, // MOV BA,#$5A5A
        0x60, // MOV [X],A
        0xCE, 0xAE, // HALT
    ]);

    let mut memory = Memory::freebios();
    memory.insert_cart(Cart::new(&image).unwrap());

    let mut cpu = Cpu::new();
    cpu.reset(&mut memory, true);
    assert_eq!(cpu.pc, 0x009A, "hard reset takes the word at $0000");

    let mut steps = 0;
    while cpu.status == Status::Normal && steps < BOOT_BUDGET {
        cpu.step(&mut memory);
        steps += 1;
    }

    assert_eq!(
        cpu.status,
        Status::Halt,
        "the cartridge's HALT ended the boot"
    );
    assert_eq!(
        cpu.pc,
        (entry + 9) as u16,
        "control stopped in the cartridge"
    );
    assert_eq!(memory.ram()[0xFF0], 0x5A, "the cartridge's marker");
    assert_eq!(
        memory.ram()[0],
        0x00,
        "FreeBIOS cleared RAM before the jump"
    );
    assert!(steps < BOOT_BUDGET, "boot took {steps} steps");
}
