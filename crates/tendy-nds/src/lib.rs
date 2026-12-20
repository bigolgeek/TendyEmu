//! A Nintendo DS that boots a cartridge and runs both CPUs.
//!
//! This is the skeleton the other DS slices sit on (S2 of `docs/specs/m24/05-ds.md`): [`header`]
//! reads and checks the cartridge header, [`boot`] copies both segments into main RAM, writes the
//! loaded header at `$027FFE00`, sets the ARM9 and ARM7 entry points and steps them, and [`bus`] is
//! the map they see.
//!
//! The machine boots **directly**, with no firmware or BIOS files required: by default the
//! generated firmware settings block and HLE BIOS stubs fill in, and owner-supplied images are
//! optional ([`ds::Files`], [`boot::Nds::new_ds`]). Both 2D engines and the 3D rasterizer render
//! the two panels; the SPI bus carries firmware, PMIC and touch, and the SPU plays 16 channels.
//!
//! DSi mode (S11, [`dsi`]): [`Nds::new_dsi`] takes the owner's `bios7i`/`bios9i` images, maps them
//! in the two BIOS windows, uses the 16 MiB of main RAM and boots the extended header's ARM9i and
//! ARM7i segments. The register page at `$04004000` carries the AES unit; the NAND image and the
//! SD/MMC controller it feeds are the rest of the slice.
//!
//! The two CPUs are the shared [`tendy_arm`] interpreter: an ARM946E-S at
//! 67.027964 MHz with CP15 and its two TCMs, and an ARM7TDMI at 33.513982 MHz. A frame is 263
//! scanlines of 4,260 ARM9 cycles (2,130 on the ARM7), 59.8261 Hz; the ARM9 runs first and the
//! ARM7 follows from its own entry.

pub mod bios;
mod bios_tables;
pub mod boot;
pub mod bus;
pub mod cart;
pub mod debug_text;
pub mod dma;
pub mod ds;
pub mod dsi;
pub mod gpu;
pub mod header;
pub mod ipc;
pub mod irq;
pub mod key1;
pub mod key2;
pub mod rtc;
pub mod save;
pub mod spi;
pub mod spu;
pub mod math;
pub mod timers;

pub use boot::{LOADED_HEADER, Nds};
pub use bus::{Bus, MAIN_RAM_BASE, MAIN_RAM_BYTES, MAIN_RAM_WINDOW};
pub use cart::Cart;
pub use ds::Files as DsFiles;
pub use dsi::{Dsi, Files as DsiFiles};
pub use header::{Header, HeaderError, Segment};
pub use save::Chip;
