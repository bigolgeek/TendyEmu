//! The cartridge window at `$2100-$1FFFFF` (`04-pokemon-mini.md` §2, §3.1).
//!
//! A `.min` file is the whole 21-bit address space from `$0000`, so file offset equals CPU
//! address: the cartridge's first byte sits at `$2100` and the header begins there. The window
//! is mirrored with a power-of-two mask, so an 11,968-byte image repeats every 16 KiB and a
//! 2 MiB image fills the window exactly. Non-power-of-two images are legal; the mask rounds up
//! and the gap reads as erased flash (`$FF`).

/// First byte of the cartridge window. Below it are the BIOS, RAM and I/O overlays.
pub const WINDOW_START: u32 = 0x2100;

/// The largest cartridge the machine maps: 2 MiB.
pub const MAX_LEN: usize = 0x20_0000;

/// Why an image cannot be a cartridge (§3.1): the size gate is exact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CartError {
    /// At or below `$2100`: there is no code after the header.
    Short,
    /// Above 2 MiB: the address bus stops at `$1FFFFF`.
    TooLarge,
}

/// A cartridge image in the window, rounded up to its mirror size.
#[derive(Clone)]
pub struct Cart {
    /// `mask + 1` bytes: the file, then `$FF` up to the mirror size.
    bytes: Vec<u8>,
    /// The file's own length, before the mirror padding.
    size: usize,
    /// Power-of-two address mask one below the mirror size.
    mask: u32,
}

impl Cart {
    /// Takes the image's bytes. Refuses the two sizes §3.1 refuses, and nothing else.
    pub fn new(image: &[u8]) -> Result<Self, CartError> {
        let size = image.len();
        if size <= WINDOW_START as usize {
            return Err(CartError::Short);
        }
        if size > MAX_LEN {
            return Err(CartError::TooLarge);
        }
        let mask = power_of_two_mask(size);
        let mut bytes = vec![0xFF; mask as usize + 1];
        bytes[..size].copy_from_slice(image);
        Ok(Self { bytes, size, mask })
    }

    /// The file's own length.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The address mask the window mirrors through.
    pub fn mask(&self) -> u32 {
        self.mask
    }

    /// One byte of the window. Writes never reach the cartridge, so this is read-only.
    pub fn read(&self, addr: u32) -> u8 {
        self.bytes[(addr & self.mask) as usize]
    }
}

/// The mirror size is one below the next power of two, so the mask is `size - 1` with every
/// lower bit smeared down.
fn power_of_two_mask(size: usize) -> u32 {
    let mut mask = (size - 1) as u32;
    mask |= mask >> 1;
    mask |= mask >> 2;
    mask |= mask >> 4;
    mask |= mask >> 8;
    mask |= mask >> 16;
    mask
}
