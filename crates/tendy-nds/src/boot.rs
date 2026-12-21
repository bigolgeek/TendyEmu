//! Direct boot (`05-ds.md` §4.1) and the machine that runs after it.
//!
//! By default the boot has no owner-supplied BIOS or firmware images: [`Nds::new`] parses the
//! cartridge header, copies both segments to the RAM address the header names, writes the header
//! itself to `$027FFE00`, sets the ARM9 and ARM7 entry points and hands back a machine whose
//! ARM9 runs first.
//!
//! [`Nds::new_ds`] is the same boot with any of the owner's DS-mode files (`05-ds.md` §4.2): a
//! 256 KiB `firmware.bin` backs the SPI flash, a 16 KiB `bios7.bin` maps at `$00000000` on the
//! ARM7, and a 4 KiB or 32 KiB `bios9.bin` maps at `$FFFF0000` on the ARM9 (and leaves CP15's
//! high-vector bit set, as the firmware does). Any piece left out keeps its generated or HLE
//! fallback.
//!
//! [`Nds::new_dsi`] is the same boot on a DSi (S11): the owner's BIOS7i and BIOS9i are mapped in
//! the two BIOS windows, main RAM is 16 MiB, the extended header's ARM9i and ARM7i segments are
//! copied to their own addresses, the header's RAM copy lands at `$02FFFE00` — the DSi's
//! location, 8 MiB above the DS's — and a modcrypted title's areas are decrypted in the image
//! first with the key the header itself carries (S11b).
//!
//! The memory the machine answers is [`crate::bus`]'s: main RAM, the shared WRAM window, the ARM7's
//! own 64 KiB, both CPUs' I/O pages with the timers, DMA, interrupt controllers and IPC, and the
//! no$gba debug ports. A frame is 263 scanlines of 4,260 ARM9 cycles and 2,130 ARM7 cycles,
//! 59.8261 Hz; the 2D engines draw the visible ones and `frame()` is their two 256x192 pictures
//! stacked.
//!
//! The state container is the fixed part's blocks in the spec's order: the mode byte and the
//! core-version byte, the frame count, main RAM, the two WRAMs, the two TCMs, the video block
//! (VRAM, both palettes and OAM, the engines' registers), one 1,024-byte block per CPU, and the
//! 1,088-byte device block. Later slices insert their blocks in spec order and bump
//! [`STATE_VERSION`].

use tendy_arm::Cpu;
use tendy_arm::cp15::{DTCM_BYTES, ITCM_BYTES};
use tendy_core::state::CoreStateError;
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, DebugCpu, DebugReg, DebugView, Frame, Machine,
    StateRefusal, SystemKind, fnv1a64,
};

use crate::bus::{self, Bus, SHARED_BYTES, Side, WRAM7_BYTES};
use crate::ds;
use crate::dsi::{self, Dsi};
use crate::gpu::Gpu;
use crate::header::{HEADER_LEN, Header};
use crate::irq;
use crate::key1;
use crate::math::Math;
use crate::spu::{self, Spu};

pub use crate::bus::{MAIN_RAM_BASE, MAIN_RAM_BYTES, MAIN_RAM_WINDOW};

/// The loaded header: 512 bytes at the top of the first RAM mirror (GBATEK, *DS Memory Map*).
pub const LOADED_HEADER: u32 = 0x027F_FE00;

/// One screen: 256x192, two of them stacked.
pub const SCREEN_WIDTH: u32 = 256;
pub const SCREEN_HEIGHT: u32 = 384;

/// The DS's frame: 263 scanlines (GBATEK, *DS Video*), 4,260 ARM9 cycles and 2,130 ARM7 cycles on
/// each.
pub const LINES_PER_FRAME: u32 = 263;
pub const ARM9_CYCLES_PER_LINE: u32 = 4_260;
pub const ARM7_CYCLES_PER_LINE: u32 = 2_130;
/// Frames per second: 67.027964 MHz over a frame's cycle count.
pub const FRAME_RATE: f64 = 67_027_964.0 / (ARM9_CYCLES_PER_LINE * LINES_PER_FRAME) as f64;

/// ARM9 cycles a halted core is left to sleep in one pass: 32 ARM7 cycles of work for the other
/// CPU and at most this many cycles of wake-up lag (0.96 us), while the frame loop still steps
/// about 8,700 times a frame rather than once per cycle.
const HALT_SLICE: u32 = 64;

/// The first byte of a state blob is the mode it was saved in: `ds` (S11 adds `dsi`).
const STATE_MODE_DS: u8 = 0;
/// The same byte in DSi mode. A blob's mode and its length both have to match the machine it is
/// loaded into, so a DS state cannot half-land in a DSi and the other way round.
const STATE_MODE_DSI: u8 = 1;
/// The second byte is this layout's version. The blocks are the spec's order; later slices append.
/// Version 11 added the 3D rasterizer's draw cursor (dirty flag and drawn-line count, 2 bytes).
/// Version 12 added the cartridge block (149 bytes before its save body): the ROM/AUX registers,
/// the KEY1/KEY2 command-response phase and the KEY2 stream.
pub const STATE_VERSION: u8 = 12;
/// One CPU's registers, zero-padded to the spec's block size.
const CPU_BLOCK_LEN: usize = 1_024;
/// The two TCM arrays, instruction then data.
const TCM_LEN: usize = ITCM_BYTES + DTCM_BYTES;
/// The ARM7's work RAM and the shared 32 KiB, in that order (spec's §10 block list).
const WRAM_LEN: usize = WRAM7_BYTES + SHARED_BYTES;
/// VRAM, the two palettes and OAM, and the engines' registers (spec's §10 rows, plus §6.1's
/// registers, which the table does not list).
const VIDEO_LEN: usize = Gpu::state_len();
/// The whole blob without the cartridge's save body: mode, version, frames, RAM, the two WRAMs,
/// TCMs, video, both CPU blocks, the devices, the sound unit's block, the divide unit's block,
/// then the cartridge's fixed block.
pub const STATE_LEN: usize = 2
    + 8
    + MAIN_RAM_BYTES
    + WRAM_LEN
    + TCM_LEN
    + VIDEO_LEN
    + 2 * CPU_BLOCK_LEN
    + bus::DEVICE_BLOCK_LEN
    + Spu::state_len()
    + Math::state_len()
    + crate::cart::Cart::fixed_len();

/// A direct-booted Nintendo DS, or a DSi when `bus.dsi()` is `Some`.
pub struct Nds {
    header: Header,
    /// The extended header's segments and flags; all zero on a DS.
    extension: dsi::Extension,
    bus: Bus,
    cpu9: Cpu,
    cpu7: Cpu,
    /// The owner's DS-mode files this machine was booted with, kept so `reset` reboots with
    /// them; empty for a machine built without any.
    ds_files: ds::Files,
    /// Which scanline of the frame the machine is on.
    line: u32,
    /// ARM9 cycles charged to the scanline in `line`.
    line_cycles: u32,
    /// The odd ARM9 cycle the ARM7's half-rate clock still owes: `arm9 / 2` truncates per
    /// instruction, and about half of this machine's instructions are an odd number of cycles.
    arm7_odd: u32,
    /// ARM7 cycles it may run before its clock is next owed: the odd half-cycle carried above
    /// plus what is left of this instruction's whole cycles after an instruction that crossed the
    /// boundary overran them. An instruction cannot be cut in half, so the couple of cycles it
    /// ran past the clock are debited from the next steps instead of being granted again each
    /// step (GBATEK, *DS Timers*: the ARM7 runs at 33.513982 MHz, exactly half the ARM9).
    arm7_credit: i32,
    frames: u64,
    sample_rate: u32,
    /// CRC-32 of the cartridge image, hashed once at boot: [`Machine::cart_identity`] is asked
    /// several times a frame (per-game settings are keyed by it), and a 128 MiB image hashed per
    /// call cost a second of every frame.
    crc32: u32,
    /// The owner's KEY1 table, when supplied. Kept outside the save state (it is configuration)
    /// so a reset or state load still decrypts KEY1 commands.
    key1: Option<key1::Key1>,
}

/// The last scanline before V-Blank: 192 visible lines, then V-Blank (GBATEK, *DS Video*).
const VISIBLE_LINES: u32 = 192;

impl Nds {
    /// Boot the cartridge directly with no owner-supplied files: the generated firmware and the
    /// HLE BIOS are used. An encrypted cartridge is refused; use [`Nds::new_with_key1`] with the
    /// owner's table.
    pub fn new(image: Vec<u8>) -> Result<Nds, String> {
        Nds::new_with_key1(image, None)
    }

    /// Boot the cartridge directly, decrypting an encrypted secure area with the owner's KEY1
    /// table (GBATEK *DS Encryption by Gamecode/Idcode (KEY1)*, `gamecart_decryption`).
    ///
    /// An image whose secure area looks encrypted without a table is refused with
    /// [`key1::ENCRYPTED_NEEDS_KEY`]. A decrypted image is handed to the cartridge bus already
    /// decrypted, so reset re-reads the decrypted bytes. Plain images never read the table and
    /// stay byte-identical.
    pub fn new_with_key1(image: Vec<u8>, key1: Option<&key1::Key1>) -> Result<Nds, String> {
        Nds::boot_with(image, ds::Files::new(), key1)
    }

    /// Boot the cartridge directly with any subset of the owner's DS-mode files (`05-ds.md`
    /// §4.2): each supplied file replaces its generated or HLE fallback, and the files were
    /// validated by [`ds::Files`] before they got here. An encrypted cartridge is refused as by
    /// [`Nds::new_with_key1`] without a table.
    pub fn new_ds(image: Vec<u8>, files: ds::Files) -> Result<Nds, String> {
        Nds::boot_with(image, files, None)
    }

    /// The shared direct boot: parse the header, decrypt an encrypted secure area with `key1`
    /// when one is supplied (refusing when none is), assemble the machine and keep the owner's
    /// DS-mode files for `reset`.
    fn boot_with(
        mut image: Vec<u8>,
        files: ds::Files,
        key1: Option<&key1::Key1>,
    ) -> Result<Nds, String> {
        let header = Header::parse(&image).map_err(|why| why.to_string())?;
        if key1::secure_area_encrypted(&image) {
            let Some(key) = key1 else {
                return Err(key1::ENCRYPTED_NEEDS_KEY.to_owned());
            };
            let idcode = u32::from_le_bytes(header.game_code());
            key.decrypt_secure_area(idcode, &mut image)
                .map_err(|why| why.to_string())?;
        }
        let mut machine = Nds::assemble(
            header,
            dsi::Extension::default(),
            Bus::new_ds(files.clone()),
            image,
            LOADED_HEADER,
            key1.cloned(),
        )?;
        machine.ds_files = files;
        Ok(machine)
    }

    /// Boot a DSi: the same copy with 16 MiB of RAM, the owner's two BIOS images mapped, the
    /// extended header's ARM9i and ARM7i segments copied as well, and the header at `$02FFFE00`.
    ///
    /// A modcrypted title has its areas decrypted first, with the key the header itself
    /// carries (GBATEK *Modcrypt*); the areas are rewritten in the image before any segment is
    /// copied. A header with the modcrypt bit set and both area sizes 0 has nothing to decrypt
    /// (GBATEK: 0 = None) and boots unchanged; a listed area that does not fit the file is refused.
    pub fn new_dsi(mut image: Vec<u8>, files: dsi::Files) -> Result<Nds, String> {
        let header = Header::parse_dsi(&image).map_err(|why| why.to_string())?;
        if key1::secure_area_encrypted(&image) {
            return Err(key1::ENCRYPTED_DSI_MODE.to_owned());
        }
        let extension = dsi::Extension::parse(&image, &header).map_err(|why| why.to_string())?;
        if extension.modcrypted()
            && let Some(plan) = dsi::modcrypt::Plan::parse(&image)
            && !plan.decrypt(&mut image)
        {
            return Err(crate::header::HeaderError::Modcrypted.to_string());
        }
        let mut bus = Bus::new_dsi(files);
        bus.dsi_mut()
            .expect("a DSi bus has the DSi hardware")
            .prepare_for_title();
        Nds::assemble(header, extension, bus, image, dsi::LOADED_HEADER, None)
    }

    /// Copy the segments and the header into `bus`, then point both CPUs at their entries.
    fn assemble(
        header: Header,
        extension: dsi::Extension,
        mut bus: Bus,
        image: Vec<u8>,
        loaded_header: u32,
        key1: Option<key1::Key1>,
    ) -> Result<Nds, String> {
        let (user_settings, settings_at, part5_crc) = {
            let fmw = bus.spi().firmware_bytes();
            (
                crate::spi::user_settings_address(fmw),
                crate::spi::user_settings_offset(fmw),
                u16::from_le_bytes([fmw[0x26], fmw[0x27]]).to_le_bytes(),
            )
        };
        let settings = {
            let fmw = bus.spi().firmware_bytes();
            fmw[settings_at..settings_at + 0x70].to_vec()
        };
        let high_vectors = bus.has_bios9();
        {
            let ram = bus.main_ram_mut();
            let ram_len = ram.len();
            for segment in [
                header.arm9(),
                header.arm7(),
                extension.arm9i,
                extension.arm7i,
            ] {
                if segment.size == 0 {
                    // A DS cartridge has no ARM9i/ARM7i segments; a DSi one may have either.
                    continue;
                }
                let at =
                    ram_offset_in(ram_len, segment.ram_address, segment.size).ok_or_else(|| {
                        "the cartridge header names a segment outside main RAM".to_owned()
                    })?;
                let rom = segment.rom_offset as usize;
                let size = segment.size as usize;
                ram[at..at + size].copy_from_slice(&image[rom..rom + size]);
            }
            let at = ram_offset_in(ram_len, loaded_header, HEADER_LEN as u32)
                .expect("512 header bytes at the top of RAM fit in main RAM");
            ram[at..at + HEADER_LEN].copy_from_slice(header.bytes());
            // Direct boot stands in for the firmware, which fills the shared area below the
            // loaded header (GBATEK, *NDS BIOS RAM Usage*): `$027FF800` in DS mode, `$02FFF800`
            // on a DSi. Titles read the cartridge's chip ID, the header CRCs, the BIOS CRC and
            // the boot indicator back from it; a zeroed area reads as the wrong cartridge and
            // the title takes its error path instead of booting.
            const SHARED_LEN: usize = 0x4F0;
            let at = ram_offset_in(ram_len, loaded_header - 0x600, SHARED_LEN as u32)
                .expect("the firmware's shared area lies in main RAM");
            let area = &mut ram[at..at + SHARED_LEN];
            let mut put = |offset: usize, bytes: &[u8]| {
                area[offset..offset + bytes.len()].copy_from_slice(bytes)
            };
            let chip_id = crate::cart::CHIP_ID.to_le_bytes();
            let header_crc = header.header_checksum().to_le_bytes();
            let secure_crc = [header.bytes()[0x6C], header.bytes()[0x6D]];
            let bios_crc = 0x5835u16.to_le_bytes();
            // GBATEK, *NDS BIOS RAM Usage*: secure disable is 1 for a cart carrying the NmMdOnly
            // secure-area disable in header[078h..07Fh], 0 for a normal cart.
            let secure_disable =
                (header.bytes()[0x78..0x80].iter().any(|&byte| byte != 0) as u16).to_le_bytes();
            for base in [0x000, 0x400] {
                put(base, &chip_id); // Chip ID 1
                put(base + 4, &chip_id); // Chip ID 2
                put(base + 8, &header_crc); // Cart header CRC
                put(base + 0xA, &secure_crc); // Cart secure area CRC
            }
            put(0x010, &0xFFFFu16.to_le_bytes()); // boot handler task number
            put(0x012, &secure_disable); // secure disable
            put(0x050, &bios_crc); // NDS7 BIOS CRC
            // GBATEK, *DS Firmware* and *NDS BIOS RAM Usage*: `$068` is header[20h] times 8,
            // the user settings flash address, whichever firmware supplied the flash.
            put(0x068, &(user_settings as u32).to_le_bytes());
            put(0x074, &part5_crc); // Wi-Fi firmware part5 CRC16, from the firmware in use
            put(0x080, &7u32.to_le_bytes()); // message NDS9 -> NDS7 at cart boot
            put(0x084, &6u32.to_le_bytes()); // NDS7 boot task, checked by the NDS9
            put(0x090, &0xB000_2A22u32.to_le_bytes()); // boot flags at cart boot
            put(0x410, &bios_crc); // its copy
            put(0x412, &secure_disable); // secure disable copy
            put(0x430, &0xFFFFu16.to_le_bytes()); // GBA cart header[BEh]: no GBA cart
            put(0x43C, &0x332u32.to_le_bytes()); // frame counter, GBATEK's cart-boot example
            put(0x440, &1u16.to_le_bytes()); // boot indicator: normal cartridge boot
            // The firmware copies the newest user settings block (its CRC and update counter
            // pick between the two copies), with the RTC and touch calibration, here for titles
            // that do not read it back over SPI.
            put(0x480, &settings);
        }
        let crc32 = tendy_core::crc32(&image);
        bus.install_cart(image);
        if let Some(key) = key1.clone() {
            bus.cart_mut().set_key1(key);
        }
        // Direct boot stands in for the BIOS's boot code, which leaves all 32 KiB of shared WRAM
        // with the ARM7 (`WRAMCNT = 3`). Retail ARM7 start-up code relocates itself to the
        // `$037F8000` mirror of it (GBATEK "Shared-RAM"); with split 0 that lands on its own stack.
        bus.set_wramcnt(3);
        // Direct boot also stands in for the BIOS and firmware, which leave `POSTFLG` bit 0 set
        // once boot completes (GBATEK, *4000300h - NDS7/NDS9 - POSTFLG*). Titles read it back and
        // run different start-up paths while it reads 0 (boot still in progress).
        bus.set_postflg_boot_completed();
        // The firmware also leaves `POWCNT1` with the LCDs and both engines enabled and Engine A
        // on the upper screen (GBATEK, *DS Video*: bit 0 both LCDs, bit 1 2D Engine A, bit 2 3D
        // rendering, bit 3 3D geometry, bit 9 2D Engine B, bit 15 Engine A on top = `820Fh`).
        // Titles read-modify-write the register preserving those bits; power-on's zero would
        // keep their LCDs and engine enables clear.
        bus.gpu_mut().set_pow_cnt1(0x820F);

        let mut cpu9 = Cpu::arm946e();
        if high_vectors {
            // GBATEK, *ARM CP15 Control Register* / *DS Memory Maps*: with an ARM9 BIOS image
            // mapped, the direct boot leaves CP15's exception-vector bit (bit 13) set at
            // `$FFFF0000`, as the real firmware does, so SWIs and IRQs vector into the image.
            if let Some(cp15) = cpu9.cp15.as_mut() {
                cp15.control |= 1 << 13;
            }
        }
        cpu9.r[15] = header.arm9().entry & !1;
        cpu9.set_thumb(header.arm9().entry & 1 != 0);
        let mut cpu7 = Cpu::new();
        cpu7.r[15] = header.arm7().entry & !1;
        cpu7.set_thumb(header.arm7().entry & 1 != 0);

        Ok(Nds {
            header,
            extension,
            bus,
            cpu9,
            cpu7,
            ds_files: ds::Files::new(),
            line: 0,
            line_cycles: 0,
            arm7_odd: 0,
            arm7_credit: 0,
            frames: 0,
            sample_rate: 48_000,
            crc32,
            key1,
        })
    }

    /// The extended header (DSi only; empty on a DS).
    pub fn extension(&self) -> &dsi::Extension {
        &self.extension
    }

    /// True when this machine is a DSi.
    pub fn is_dsi(&self) -> bool {
        self.bus.dsi().is_some()
    }

    /// The blob this machine's state fills: the DS layout, plus the DSi's extra 12 MiB of RAM and
    /// its register page when the machine is a DSi, plus the cartridge's save body.
    pub fn state_len(&self) -> usize {
        self.state_base_len() + self.bus.cart().save_body().map_or(0, <[u8]>::len)
    }

    /// The fixed part of the blob, before the cartridge's variable save body.
    fn state_base_len(&self) -> usize {
        STATE_LEN - MAIN_RAM_BYTES
            + self.bus.main_ram().len()
            + if self.bus.dsi().is_some() {
                Dsi::STATE_LEN
            } else {
                0
            }
    }

    /// The parsed cartridge header.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The ARM9's registers, for tests and the debugger.
    pub fn arm9(&self) -> &Cpu {
        &self.cpu9
    }

    /// The ARM7's registers. The debugger panel shows the ARM9; this is the bytes' other half.
    pub fn arm7(&self) -> &Cpu {
        &self.cpu7
    }

    /// Main RAM as it stands, 4 MiB with the header at `$027FFE00` reachable through the mirror.
    pub fn main_ram(&self) -> &[u8] {
        self.bus.main_ram()
    }

    /// The bus, for tests that drive the memory map directly.
    pub fn bus(&mut self) -> &mut Bus {
        &mut self.bus
    }

    /// One instruction on the ARM9 and the same time on the ARM7, charging both clocks and firing
    /// the events a scanline boundary carries. Returns the ARM9 cycles the step used.
    fn step_instruction(&mut self) -> u32 {
        self.bus.set_side(Side::Arm9);
        if self.bus.gxfifo_stalled() {
            return self.step_gxfifo_stall();
        }
        let mut arm9 = self.cpu9.step(&mut self.bus);
        // A halted core charges one cycle a step (GBATEK, *BIOS Halt Functions*: it stays
        // stopped until an enabled interrupt). Left at that, a sleeping ARM9 would need a step
        // per cycle of a whole frame and the ARM7's `arm9 / 2` budget below would round to
        // zero, freezing it. Run the halt in slices instead: each cycle is still a step, so
        // the core watches for its interrupt every cycle, and the ARM7 gets its half.
        //
        // Nothing the core can see changes inside a slice: the bus is not ticked and no other
        // CPU runs between these steps. A halted core that is staying halted (no request in
        // `IE & IF`) therefore takes the same one-cycle step for the rest of the slice; charge
        // the slice at once. A request already up falls through to the real steps, which
        // unhalt the core and take the interrupt.
        if arm9 < HALT_SLICE && self.cpu9.halted && !self.bus.irq_requested(Side::Arm9) {
            arm9 = HALT_SLICE;
        } else {
            while arm9 < HALT_SLICE && self.cpu9.halted {
                arm9 += self.cpu9.step(&mut self.bus);
            }
        }
        self.bus.tick(Side::Arm9, arm9);

        // The geometry engine works through its queue between instructions. When that changes its
        // status it asks for a GXFIFO DMA fill or an interrupt. The engine keeps a dirty bit set
        // by every write, swap and state load that can change its queue or `GXSTAT`, so a frame
        // that queues no geometry pays one flag test instead of the pending/IRQ reads.
        if self.bus.gpu_mut().geometry_needs_poll() {
            if self.bus.gpu_mut().geometry_pending() {
                let geometry = self.bus.gpu_mut().pump_3d();
                if geometry.irq {
                    self.bus.raise(Side::Arm9, irq::GEOMETRY);
                }
                if geometry.dma {
                    self.bus.trigger_dma(Side::Arm9, 7);
                }
            }
            // `GXSTAT`'s IRQ condition is a level, not an event. GBATEK, "DS 3D Status": "When
            // GXFIFO IRQ is enabled (setting 1 or 2), the IRQ flag (IF.Bit21) is set while and as
            // long as the IRQ condition is true (and attempts to acknowledge the IRQ by writing to
            // IF.Bit21 have no effect)." The SDK's submit routine acknowledges `IF` after the
            // queue drains and still needs the request on the next instruction while the condition
            // holds, which is why the poll stays dirty while the condition is up.
            if self.bus.gpu_mut().geometry_irq() {
                self.bus.raise(Side::Arm9, irq::GEOMETRY);
            }
            self.bus.gpu_mut().geometry_polled();
        }

        // The ARM7 runs the same wall clock at half the rate. The odd half is carried to the next
        // instruction rather than dropped, so over any mix the ARM7 gets exactly half the ARM9's
        // cycles (GBATEK, *DS Timers*: both timers count at the ARM7's 33.513982 MHz). Its
        // instructions are whole steps (usually 1-3 cycles; more for block transfers and interrupt
        // entry), so any cycles a step overruns the clock by are debited from the next steps
        // rather than run again. Both odd carries (`arm7_odd` and `Bus::half_odd`) persist across
        // scanlines, frames and the even 64-cycle HALT_SLICE; only reset and state load zero them.
        // The ARM7's credit is a signed debt, not an odd bit: a halt also clears it (below).
        self.bus.set_side(Side::Arm7);
        let total = arm9 + self.arm7_odd;
        self.arm7_odd = total & 1;
        let due = total / 2;
        self.arm7_credit += due as i32;
        while self.arm7_credit > 0 {
            // The same idle step as the ARM9 above: a halted ARM7 that is staying halted
            // charges one cycle a step, and nothing changes inside this loop, so the rest of
            // its cycles are that step repeated.
            if self.cpu7.halted && !self.bus.irq_requested(Side::Arm7) {
                self.arm7_credit = 0;
                break;
            }
            let spent = self.cpu7.step(&mut self.bus);
            self.arm7_credit -= spent as i32;
        }
        // The peripherals on the ARM7's side count the wall clock, not how far into its next
        // instruction the core got: exactly `due` cycles, odd halves included.
        if due > 0 {
            self.bus.tick(Side::Arm7, due);
        }

        self.line_cycles += arm9;
        while self.line_cycles >= ARM9_CYCLES_PER_LINE {
            self.line_cycles -= ARM9_CYCLES_PER_LINE;
            self.next_line();
        }
        arm9
    }

    /// A step taken while the geometry FIFO's full back-pressure holds the machine. GBATEK, *DS 3D
    /// Geometry Commands*: "If the FIFO is full, then a wait is generated until data is removed
    /// from the FIFO, ie. the STR opcode gets freezed, during the wait, the bus cannot be used
    /// even by DMA, interrupts, or by the NDS7 CPU." Neither CPU runs and the bus is not ticked;
    /// one queued command runs at its documented cost (33.51MHz units, doubled for the 67.03MHz
    /// ARM9) when the engine is not halted on `SWAP_BUFFERS`, and otherwise a short slice passes
    /// so scanlines and V-Blank can release the swap. Line events still advance; DMA starts they
    /// raise are held in the bus until the stall clears.
    fn step_gxfifo_stall(&mut self) -> u32 {
        let arm9 = match self.bus.gpu_mut().geometry_run_timed() {
            0 => HALT_SLICE,
            spent => spent,
        };
        // `GXSTAT`'s count and flags and its IRQ condition are levels: refresh after the command
        // that just ran so bits 16-24 and the interrupt request stay current while the stall
        // drains, and again after any held word or paused DMA moves.
        let geometry = self.bus.gpu_mut().geometry_refresh();
        if geometry.irq {
            self.bus.raise(Side::Arm9, irq::GEOMETRY);
        }
        if geometry.dma {
            self.bus.trigger_dma(Side::Arm9, 7);
        }
        if !self.bus.gxfifo_service() {
            self.bus.flush_deferred_dma();
        }
        let geometry = self.bus.gpu_mut().geometry_refresh();
        if geometry.irq {
            self.bus.raise(Side::Arm9, irq::GEOMETRY);
        }
        if geometry.dma {
            self.bus.trigger_dma(Side::Arm9, 7);
        }
        self.bus.gpu_mut().geometry_polled();
        self.line_cycles += arm9;
        while self.line_cycles >= ARM9_CYCLES_PER_LINE {
            self.line_cycles -= ARM9_CYCLES_PER_LINE;
            self.next_line();
        }
        arm9
    }

    /// Cross a scanline boundary: the engines draw the line that just ended, then H-Blank's DMA
    /// for a visible line, V-Blank's interrupt and DMA for the line after the last one, and at the
    /// end of the frame a composition of the two pictures.
    fn next_line(&mut self) {
        let ended = self.line;
        self.line += 1;
        if self.line == LINES_PER_FRAME {
            self.line = 0;
        }
        self.bus.gpu_mut().set_vcount(self.line as u16);
        if ended < VISIBLE_LINES {
            // Main-memory display: DMA feeds DISP_MMEM_FIFO in 4-word (8-pixel) bursts (GBATEK,
            // *DS Video Capture and Main Memory Display Mode*); 32 requests per line follows
            // melonDS's 32 display steps per line.
            for chunk in 0..(SCREEN_WIDTH as usize / 8) {
                self.bus.trigger_dma(Side::Arm9, 4);
                self.bus.gpu_mut().sample_disp_fifo(chunk * 8);
            }
            self.bus.gpu_mut().draw_line(ended as usize);
            for side in Side::BOTH {
                self.bus.trigger_dma(side, 2);
            }
        }
        if self.line == VISIBLE_LINES {
            // V-Blank: the geometry engine's finished frame takes over from the last one, and
            // the display FIFO's pointers restart.
            self.bus.gpu_mut().swap_3d();
            self.bus.gpu_mut().reset_disp_fifo();
        }
        // Each CPU's display interrupts are its own: a request reaches a CPU's IF only when that
        // CPU's DISPSTAT enables it — bit 3 V-Blank, bit 4 H-Blank, bit 5 V-Counter match
        // (GBATEK, *DS Video*). The line just left is entering H-Blank; the new line is compared
        // against the V-Counter's match value.
        for side in Side::BOTH {
            let status = self.bus.gpu().disp_stat(side);
            if status & (1 << 4) != 0 {
                self.bus.raise(side, irq::HBLANK);
            }
            if status & (1 << 3) != 0 && self.line == VISIBLE_LINES {
                self.bus.raise(side, irq::VBLANK);
            }
            let lyc = u32::from((status >> 8) | ((status & 0x80) << 1));
            if status & (1 << 5) != 0 && self.line == lyc {
                self.bus.raise(side, irq::VCOUNT);
            }
        }
        if self.line == VISIBLE_LINES {
            for side in Side::BOTH {
                self.bus.trigger_dma(side, 1);
            }
        }
        if ended + 1 == LINES_PER_FRAME {
            self.bus.gpu_mut().compose();
            self.frames += 1;
        }
    }
}

/// Refuses a state blob before reading its contents: short, wrong mode, wrong layout version,
/// then shorter than the fixed part (the cartridge's variable save body follows it and
/// [`Cart::load_state`] checks that). The version comes before the length so an older state of a
/// different length reports its layout version rather than a size mismatch.
fn check_state_header(blob: &[u8], expected: usize, mode: u8) -> Result<(), StateRefusal> {
    if blob.len() < 2 {
        return Err(CoreStateError::LengthMismatch {
            expected,
            found: blob.len(),
        }
        .into());
    }
    if blob[0] != mode {
        return Err(StateRefusal::Core(if mode == STATE_MODE_DSI {
            "this save state is from DS mode; TendyEmu is running DSi mode".to_owned()
        } else {
            "this save state is from DSi mode; TendyEmu is running DS mode".to_owned()
        }));
    }
    if blob[1] != STATE_VERSION {
        return Err(CoreStateError::BadVersion {
            found: u16::from(blob[1]),
            expected: u16::from(STATE_VERSION),
            system: SystemKind::Nds,
        }
        .into());
    }
    if blob.len() < expected {
        return Err(CoreStateError::LengthMismatch {
            expected,
            found: blob.len(),
        }
        .into());
    }
    Ok(())
}

impl Machine for Nds {
    fn kind(&self) -> SystemKind {
        SystemKind::Nds
    }

    fn console_name(&self) -> &'static str {
        if self.header.signature() {
            "Nintendo DS"
        } else {
            "Nintendo DS (unverified header)"
        }
    }

    fn cart_identity(&self) -> CartIdentity {
        CartIdentity {
            title: self.header.title(),
            crc32: self.crc32,
        }
    }

    fn run_frame(&mut self) -> u32 {
        // Instruction by instruction, the ARM9 then the ARM7 for the same time, so an IPC handshake
        // inside a scanline lands where the hardware would put it.
        let target = self.frames + 1;
        let mut arm9 = 0;
        while self.frames < target {
            arm9 += self.step_instruction();
        }
        arm9
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn frame_rate(&self) -> f64 {
        FRAME_RATE
    }

    fn reset(&mut self) {
        let image = self.bus.cart().image().to_vec();
        let key1 = self.key1.clone();
        *self = Nds::boot_with(image, self.ds_files.clone(), key1.as_ref())
            .expect("the machine was booted from this image");
    }

    fn frame(&mut self) -> Frame<'_> {
        Frame::new(SCREEN_WIDTH, SCREEN_HEIGHT, self.bus.gpu().pixels())
    }

    fn frame_checksum(&self) -> u64 {
        fnv1a64(self.bus.gpu().pixels())
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.sample_rate = hz;
        self.bus.set_sample_rate(hz);
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        self.bus.drain_audio(out)
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &spu::CHANNEL_NAMES
    }

    fn set_channel_mask(&mut self, mask: u32) {
        self.bus.set_channel_mask(mask);
    }

    fn set_buttons(&mut self, buttons: Buttons) {
        self.bus.set_buttons(buttons);
    }

    fn set_lid(&mut self, closed: bool) {
        self.bus.set_lid(closed);
    }

    fn set_microphone(&mut self, level: u8) {
        self.bus.spi_mut().set_microphone(level);
    }

    fn set_touch(&mut self, point: Option<(u16, u16)>) {
        match point {
            Some((x, y)) => self.bus.spi_mut().set_touch(x, y),
            None => self.bus.spi_mut().clear_touch(),
        }
    }

    fn cart_storage(&self) -> String {
        match self.bus.cart().storage_label() {
            Some(label) => format!("DS card + {label}"),
            None => "DS card".to_string(),
        }
    }

    fn capabilities(&self) -> Capabilities {
        // The microphone arrives with S8: `set_microphone` now feeds the SPI codec's channel 6
        // (`05-ds.md` §8).
        Capabilities::NONE
            .with(Capability::Debugger)
            .with(Capability::DualScreen)
            .with(Capability::Touchscreen)
            .with(Capability::Microphone)
    }

    fn battery_body(&self) -> Option<Vec<u8>> {
        self.bus.cart().save_body().map(<[u8]>::to_vec)
    }

    fn load_battery_body(&mut self, bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        // "A `.sav` is accepted only if its length is one of the chip sizes" (`05-ds.md` §5).
        if self.bus.cart_mut().load_save(bytes) {
            Ok(true)
        } else {
            Err("a DS save must be exactly one of the save-chip sizes".to_string())
        }
    }

    fn save_state(&mut self) -> Vec<u8> {
        let mut blob = Vec::with_capacity(self.state_len());
        blob.push(if self.bus.dsi().is_some() {
            STATE_MODE_DSI
        } else {
            STATE_MODE_DS
        });
        blob.push(STATE_VERSION);
        blob.extend_from_slice(&self.frames.to_le_bytes());
        blob.extend_from_slice(self.bus.main_ram());
        let (wram7, shared) = self.bus.wram();
        blob.extend_from_slice(wram7);
        blob.extend_from_slice(shared);
        let cp15 = self
            .cpu9
            .cp15
            .as_ref()
            .expect("the ARM9 has CP15 and both TCMs");
        blob.extend_from_slice(&cp15.itcm);
        blob.extend_from_slice(&cp15.dtcm);
        self.bus.gpu().state(&mut blob);
        let mut block = [0u8; CPU_BLOCK_LEN];
        encode_cpu(&self.cpu9, &mut block);
        blob.extend_from_slice(&block);
        block.fill(0);
        encode_cpu(&self.cpu7, &mut block);
        blob.extend_from_slice(&block);
        self.bus.save_devices(&mut blob);
        self.bus.sound_state(&mut blob);
        self.bus.math_state(&mut blob);
        if let Some(dsi) = self.bus.dsi() {
            dsi.save(&mut blob);
        }
        self.bus.cart().state(&mut blob);
        if let Some(body) = self.bus.cart().save_body() {
            blob.extend_from_slice(body);
        }
        debug_assert_eq!(blob.len(), self.state_len());
        blob
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        let expected = self.state_base_len();
        let mode = if self.bus.dsi().is_some() {
            STATE_MODE_DSI
        } else {
            STATE_MODE_DS
        };
        check_state_header(blob, expected, mode)?;

        let mut at = 2;
        let frames = u64::from_le_bytes(blob[at..at + 8].try_into().unwrap());
        at += 8;
        let ram_len = self.bus.main_ram().len();
        let ram = &blob[at..at + ram_len];
        at += ram_len;
        let wram7 = &blob[at..at + WRAM7_BYTES];
        at += WRAM7_BYTES;
        let shared = &blob[at..at + SHARED_BYTES];
        at += SHARED_BYTES;
        let itcm = &blob[at..at + ITCM_BYTES];
        at += ITCM_BYTES;
        let dtcm = &blob[at..at + DTCM_BYTES];
        at += DTCM_BYTES;
        let video = &blob[at..at + VIDEO_LEN];
        at += VIDEO_LEN;
        let mut cpu9 = decode_cpu::arm9(&blob[at..at + CPU_BLOCK_LEN])?;
        at += CPU_BLOCK_LEN;
        let cpu7 = decode_cpu::arm7(&blob[at..at + CPU_BLOCK_LEN])?;
        at += CPU_BLOCK_LEN;

        let cp15 = cpu9.cp15.as_mut().expect("the ARM9 has CP15 and both TCMs");
        cp15.itcm.copy_from_slice(itcm);
        cp15.dtcm.copy_from_slice(dtcm);
        self.frames = frames;
        self.bus.main_ram_mut().copy_from_slice(ram);
        let (own, shared_bytes) = self.bus.wram_mut();
        own.copy_from_slice(wram7);
        shared_bytes.copy_from_slice(shared);
        if self.bus.gpu_mut().load_state(video).is_none() {
            return Err(StateRefusal::Core(
                "the save state's video block is short".to_owned(),
            ));
        }
        let Some(at) = self.bus.load_devices(blob, at) else {
            return Err(StateRefusal::Core(
                "the save state's IPC FIFO lengths are impossible".to_owned(),
            ));
        };
        if !self.bus.load_sound_state(&blob[at..at + Spu::state_len()]) {
            return Err(StateRefusal::Core(
                "the save state's sound block is short".to_owned(),
            ));
        }
        let at = at + Spu::state_len();
        if !self.bus.load_math_state(&blob[at..at + Math::state_len()]) {
            return Err(StateRefusal::Core(
                "the save state's divide unit block is short".to_owned(),
            ));
        }
        let cart_at = at + Math::state_len();
        if let Some(dsi) = self.bus.dsi_mut()
            && !dsi.load(&blob[cart_at..cart_at + Dsi::STATE_LEN])
        {
            return Err(StateRefusal::Core(
                "the save state's DSi block is short".to_owned(),
            ));
        }
        let cart_at = cart_at
            + if self.bus.dsi().is_some() {
                Dsi::STATE_LEN
            } else {
                0
            };
        if !self.bus.cart_mut().load_state(&blob[cart_at..]) {
            return Err(StateRefusal::Core(
                "the save state's cartridge block is impossible".to_owned(),
            ));
        }
        self.cpu9 = cpu9;
        self.cpu7 = cpu7;
        // The carried odd half-cycles and the ARM7's cycle debt are not part of the state layout;
        // start them clean so a loaded machine does not inherit the previous one's skew (at most
        // 2 ARM7 cycles and half an ARM9 cycle).
        self.arm7_odd = 0;
        self.arm7_credit = 0;
        self.bus.clear_half_odd();
        Ok(())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn debug_cpu(&mut self) -> Option<DebugCpu> {
        let cpu = &self.cpu9;
        let mode = match cpu.mode() {
            0x10 => "User",
            0x11 => "FIQ",
            0x12 => "IRQ",
            0x13 => "SVC",
            0x17 => "Abort",
            0x1B => "Undef",
            0x1F => "System",
            _ => "?",
        };
        // R0-R12, then the three names the panel prints in full.
        let mut regs: Vec<DebugReg> = (0..13)
            .map(|i| DebugReg::new(REG_NAMES[i], cpu.r[i], 32))
            .collect();
        regs.push(DebugReg::new("SP", cpu.r[13], 32));
        regs.push(DebugReg::new("LR", cpu.r[14], 32));
        regs.push(DebugReg::new("PC", cpu.r[15], 32));
        Some(DebugCpu {
            pc: cpu.r[15],
            regs,
            flags: format!(
                "{} {} fiq={} irq={}",
                mode,
                if cpu.thumb() { "Thumb" } else { "ARM" },
                (cpu.cpsr >> 6) & 1,
                (cpu.cpsr >> 7) & 1
            ),
        })
    }

    fn debug_peek(&mut self, addr: u32) -> Option<u8> {
        let saved = self.bus.side();
        self.bus.set_side(Side::Arm9);
        let byte = self.bus.peek8(addr);
        self.bus.set_side(saved);
        byte
    }

    fn debug_views(&mut self) -> Vec<DebugView<'_>> {
        let (wram7, shared) = self.bus.wram();
        let mut views = vec![
            DebugView {
                name: "Main RAM",
                bytes: self.bus.main_ram(),
            },
            DebugView {
                name: "ARM7 WRAM",
                bytes: wram7,
            },
            DebugView {
                name: "Shared WRAM",
                bytes: shared,
            },
        ];
        if let Some(cp15) = &self.cpu9.cp15 {
            views.push(DebugView {
                name: "ITCM",
                bytes: &cp15.itcm,
            });
            views.push(DebugView {
                name: "DTCM",
                bytes: &cp15.dtcm,
            });
        }
        views
    }

    fn debug_step(&mut self) -> bool {
        let frames = self.frames;
        self.step_instruction();
        self.frames > frames
    }

    fn debug_text(&mut self) -> Option<String> {
        self.bus.take_debug_text()
    }
}

/// The arithmetic names the debugger header prints for `R0-R12`.
const REG_NAMES: [&str; 13] = [
    "R0", "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10", "R11", "R12",
];

/// Where `addr` lands in `ram_len` bytes of main RAM, if the whole of it fits.
fn ram_offset_in(ram_len: usize, addr: u32, len: u32) -> Option<usize> {
    let end = addr.checked_add(len)?;
    if addr < MAIN_RAM_BASE || end > MAIN_RAM_BASE + MAIN_RAM_WINDOW {
        return None;
    }
    let offset = (addr - MAIN_RAM_BASE) as usize & (ram_len - 1);
    (offset + len as usize <= ram_len).then_some(offset)
}

/// A cursor over a state block. Blocks are fixed at [`CPU_BLOCK_LEN`], so a short read is a bug in
/// the encoder, not a user error.
struct Writer<'a> {
    bytes: &'a mut [u8],
    at: usize,
}

impl Writer<'_> {
    fn u8(&mut self, value: u8) {
        self.bytes[self.at] = value;
        self.at += 1;
    }

    fn u32(&mut self, value: u32) {
        self.bytes[self.at..self.at + 4].copy_from_slice(&value.to_le_bytes());
        self.at += 4;
    }

    fn u64(&mut self, value: u64) {
        self.bytes[self.at..self.at + 8].copy_from_slice(&value.to_le_bytes());
        self.at += 8;
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> u8 {
        let value = self.bytes[self.at];
        self.at += 1;
        value
    }

    fn u32(&mut self) -> u32 {
        let value = u32::from_le_bytes(self.bytes[self.at..self.at + 4].try_into().unwrap());
        self.at += 4;
        value
    }

    fn u64(&mut self) -> u64 {
        let value = u64::from_le_bytes(self.bytes[self.at..self.at + 8].try_into().unwrap());
        self.at += 8;
        value
    }
}

/// Write one CPU's registers and CP15 configuration, zeroing the rest of the block for the slices
/// that will use it.
fn encode_cpu(cpu: &Cpu, block: &mut [u8; CPU_BLOCK_LEN]) {
    let mut writer = Writer {
        bytes: block,
        at: 0,
    };
    for value in cpu.r {
        writer.u32(value);
    }
    writer.u32(cpu.cpsr);
    for value in cpu.spsr {
        writer.u32(value);
    }
    for pair in cpu.bank_sp_lr {
        writer.u32(pair[0]);
        writer.u32(pair[1]);
    }
    for value in cpu.fiq_r8_r12 {
        writer.u32(value);
    }
    for value in cpu.user_r8_r12 {
        writer.u32(value);
    }
    writer.u8(u8::from(cpu.halted));
    writer.u8(u8::from(cpu.swi.is_some()));
    writer.u32(cpu.swi.unwrap_or(0));
    writer.u64(cpu.instructions);
    writer.u64(cpu.swi_calls);
    if let Some(cp15) = &cpu.cp15 {
        writer.u32(cp15.control);
        for value in cp15.pu_cachability {
            writer.u32(value);
        }
        writer.u32(cp15.pu_write_buffer);
        for value in cp15.pu_access {
            writer.u32(value);
        }
        for region in cp15.pu_regions {
            writer.u32(region[0]);
            // Slot 1 is reserved-zero: C6,Cm,1 is a read/write mirror of C6,Cm,0.
            writer.u32(region[1]);
        }
        writer.u32(cp15.dcache_lockdown);
        writer.u32(cp15.icache_lockdown);
        writer.u32(cp15.trace_pid);
        writer.u32(cp15.dtcm_base);
        writer.u32(cp15.itcm_base);
        writer.u64(cp15.dtcm_size);
        writer.u64(cp15.itcm_size);
    }
}

/// Read one CPU's registers from its block. Everything is committed only after both CPUs decode:
/// the caller builds fresh CPUs and assigns them at the end.
fn read_cpu(cpu: &mut Cpu, block: &[u8]) -> Result<(), CoreStateError> {
    let mut reader = Reader {
        bytes: block,
        at: 0,
    };
    for value in &mut cpu.r {
        *value = reader.u32();
    }
    cpu.cpsr = reader.u32();
    for value in &mut cpu.spsr {
        *value = reader.u32();
    }
    for pair in &mut cpu.bank_sp_lr {
        pair[0] = reader.u32();
        pair[1] = reader.u32();
    }
    for value in &mut cpu.fiq_r8_r12 {
        *value = reader.u32();
    }
    for value in &mut cpu.user_r8_r12 {
        *value = reader.u32();
    }
    cpu.halted = match reader.u8() {
        0 => false,
        1 => true,
        _ => return Err(CoreStateError::BadValue),
    };
    let swi_present = reader.u8();
    let swi_value = reader.u32();
    cpu.swi = match swi_present {
        0 => None,
        1 => Some(swi_value),
        _ => return Err(CoreStateError::BadValue),
    };
    cpu.instructions = reader.u64();
    cpu.swi_calls = reader.u64();
    if let Some(cp15) = cpu.cp15.as_mut() {
        cp15.control = reader.u32();
        for value in &mut cp15.pu_cachability {
            *value = reader.u32();
        }
        cp15.pu_write_buffer = reader.u32();
        for value in &mut cp15.pu_access {
            *value = reader.u32();
        }
        for region in &mut cp15.pu_regions {
            region[0] = reader.u32();
            // Slot 1 is reserved-zero: C6,Cm,1 is a read/write mirror of C6,Cm,0.
            region[1] = reader.u32();
        }
        cp15.dcache_lockdown = reader.u32();
        cp15.icache_lockdown = reader.u32();
        cp15.trace_pid = reader.u32();
        cp15.dtcm_base = reader.u32();
        cp15.itcm_base = reader.u32();
        cp15.dtcm_size = reader.u64();
        cp15.itcm_size = reader.u64();
    }
    debug_assert!(reader.at <= CPU_BLOCK_LEN);
    Ok(())
}

/// The two CPU decoders, sized to each core's CP15 presence.
mod decode_cpu {
    use tendy_arm::Cpu;
    use tendy_core::state::CoreStateError;

    use super::read_cpu;

    pub fn arm9(block: &[u8]) -> Result<Cpu, CoreStateError> {
        let mut cpu = Cpu::arm946e();
        read_cpu(&mut cpu, block)?;
        Ok(cpu)
    }

    pub fn arm7(block: &[u8]) -> Result<Cpu, CoreStateError> {
        let mut cpu = Cpu::new();
        read_cpu(&mut cpu, block)?;
        Ok(cpu)
    }
}

#[cfg(test)]
mod tests {
    use super::{Nds, STATE_LEN, STATE_MODE_DS, STATE_MODE_DSI, STATE_VERSION, check_state_header};
    use crate::dsi;
    use crate::key1::{self, KEY1_LEN, Key1};
    use crate::key2::Key2;
    use tendy_core::Machine;
    use tendy_core::StateRefusal;

    const BLOCK_READY: u32 = 1 << 31;

    /// Obviously synthetic KEY1 table: byte `i` is `i ^ 5Ah`.
    fn synthetic_key() -> Key1 {
        let table: Vec<u8> = (0..KEY1_LEN).map(|i| (i as u8) ^ 0x5A).collect();
        Key1::from_bytes(&table).expect("synthetic table")
    }

    /// A DS cartridge whose 2 KiB secure area at 4000h is encrypted with the synthetic table:
    /// the ARM9 segment fills the whole secure area, its first 8 bytes are "encryObj", and the
    /// secure-area CRC at 00Eh covers [010h..7FFh] (GBATEK *DS Cartridge Secure Area*).
    fn encrypted_image(key: &Key1) -> (Vec<u8>, [u8; 0x800]) {
        let mut rom = vec![0u8; 0x9000];
        rom[..12].copy_from_slice(b"TENDY TEST  ");
        rom[0x0C..0x10].copy_from_slice(b"TEST");
        rom[0x10..0x12].copy_from_slice(b"01");
        rom[0x013] = 0x02;
        rom[0x020..0x024].copy_from_slice(&0x4000u32.to_le_bytes());
        rom[0x024..0x028].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x028..0x02C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
        rom[0x02C..0x030].copy_from_slice(&0x800u32.to_le_bytes());
        rom[0x030..0x034].copy_from_slice(&0x8000u32.to_le_bytes());
        rom[0x034..0x038].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x038..0x03C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
        rom[0x03C..0x040].copy_from_slice(&4u32.to_le_bytes());
        rom[0x084..0x086].copy_from_slice(&0x200u16.to_le_bytes());

        let mut plain = [0u8; 0x800];
        plain[..8].copy_from_slice(b"encryObj");
        for (i, byte) in plain[8..].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(13).wrapping_add(7);
        }
        let golden = b"ARM9 DECRYPTED!";
        plain[0x10..0x10 + golden.len()].copy_from_slice(golden);
        let crc = crate::header::crc16(&plain[0x10..0x800]);
        plain[0x0E..0x10].copy_from_slice(&crc.to_le_bytes());

        let idcode = u32::from_le_bytes(*b"TEST");
        let level2 = key.schedule(idcode, 2);
        let level3 = key.schedule(idcode, 3);
        for (index, chunk) in plain.as_chunks::<8>().0.iter().enumerate() {
            let value = u64::from_le_bytes(*chunk);
            let stored = if index == 0 {
                level2.encrypt(level3.encrypt(value))
            } else {
                level3.encrypt(value)
            };
            let at = 0x4000 + index * 8;
            rom[at..at + 8].copy_from_slice(&stored.to_le_bytes());
        }
        let instruction = 0xEAFF_FFFEu32.to_le_bytes();
        rom[0x8000..0x8004].copy_from_slice(&instruction);
        rom[0x15C..0x15E].copy_from_slice(&crate::header::LOGO_CHECKSUM.to_le_bytes());
        let crc = crate::header::crc16(&rom[..0x15E]);
        rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
        (rom, plain)
    }

    fn send_command(cart: &mut crate::cart::Cart, command: u64) {
        let raw = command.swap_bytes();
        cart.write_rom_cmd_out(0, false, raw as u32);
        cart.write_rom_cmd_out(0, true, (raw >> 32) as u32);
    }

    #[test]
    fn an_encrypted_cartridge_boots_with_the_owner_key_and_keeps_it_across_reset() {
        let key = synthetic_key();
        let (image, plain) = encrypted_image(&key);
        let idcode = u32::from_le_bytes(*b"TEST");
        let destroyed = [0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7];
        let mut expected = plain;
        expected[..8].copy_from_slice(&destroyed);
        assert_eq!(
            crate::header::crc16(&expected[0x10..0x800]),
            u16::from_le_bytes([expected[0x0E], expected[0x0F]]),
            "the decrypted secure-area CRC round-trips though GBATEK says it is not verified"
        );

        // Without the owner's table the encrypted image is refused with the documented text.
        let err = match Nds::new(image.clone()) {
            Err(why) => why,
            Ok(_) => panic!("an encrypted image must not boot without the table"),
        };
        assert!(err.contains(key1::ENCRYPTED_NEEDS_KEY), "{err}");

        // With it, boot decrypts the secure area, verifies the ID, and copies ARM9 those bytes.
        let mut machine =
            Nds::new_with_key1(image.clone(), Some(&key)).expect("synthetic encrypted image");
        assert!(machine.key1.is_some());
        assert_eq!(&machine.main_ram()[..0x800], &expected[..]);
        assert_eq!(&machine.main_ram()[0x10..0x1F], b"ARM9 DECRYPTED!");
        let in_cart = machine.bus().cart().image();
        assert_eq!(
            &in_cart[0x4000..0x4008],
            &[0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7],
            "the decrypted secure area carries the little-endian destroyed ID"
        );
        assert_eq!(&in_cart[0x4008..0x4800], &expected[8..]);

        // reset() reboots from the already-decrypted cart image but must keep the key installed:
        // the cart still answers encrypted KEY1 commands after the reset.
        machine.reset();
        assert!(machine.key1.is_some());
        assert_eq!(&machine.main_ram()[..0x800], &expected[..]);
        assert_eq!(
            &machine.bus().cart().image()[0x4000..0x4008],
            &[0xFF, 0xDE, 0xFF, 0xE7, 0xFF, 0xDE, 0xFF, 0xE7]
        );
        let cart = machine.bus().cart_mut();
        send_command(cart, 0x3C00_0000_0000_0000);
        cart.write_rom_ctrl(0, BLOCK_READY);
        let plain_command = 0xB700_0080_0000_0000u64;
        let cipher = key.schedule(idcode, 2).encrypt(plain_command);
        send_command(cart, cipher);
        cart.write_rom_ctrl(0, BLOCK_READY | (7 << 24));
        cart.tick(0, 20);
        let (word, _) = cart.read_data_in(0);
        assert_eq!(
            word, 0xEAFF_FFFE,
            "the first ARM7 word at 8000h is served from the cart after reset"
        );

        // DSi mode refuses an encrypted DS cartridge before touching the key.
        let files = dsi::Files::new(vec![0u8; 0x1_0000], vec![0u8; 0x1_0000]).expect("lengths");
        let err = match Nds::new_dsi(image, files) {
            Err(why) => why,
            Ok(_) => panic!("DSi mode must refuse an encrypted DS cartridge"),
        };
        assert!(err.contains(key1::ENCRYPTED_DSI_MODE), "{err}");
    }

    /// Send `command` to the cart, start a block and read every word of it; `field` is the ROMCTRL
    /// size field (0 = no block, 7 = 4 bytes, n = 100h << n).
    fn cart_block(machine: &mut Nds, command: u64, field: u32) -> Vec<u8> {
        let cart = machine.bus().cart_mut();
        send_command(cart, command);
        cart.write_rom_ctrl(0, BLOCK_READY | (field << 24));
        let bytes = match field {
            0 => 0,
            7 => 4,
            f => 0x100usize << f,
        };
        let mut out = Vec::with_capacity(bytes);
        for _ in 0..bytes / 4 {
            cart.tick(0, 20);
            let (word, _) = cart.read_data_in(0);
            out.extend_from_slice(&word.to_le_bytes());
        }
        out
    }

    /// Advance `model` through one 910h-byte dummy phase (the HIGH-Z byte still clocks the stream).
    fn skip_dummy(model: &mut Key2) {
        model.advance();
        for _ in 1..crate::key2::DUMMY_BYTES {
            let _ = model.next_byte(0);
        }
    }

    /// Encrypt a KEY2-phase command MSB byte first, advancing `model` as the cartridge will.
    fn encrypt_key2(model: &mut Key2, command: u64) -> u64 {
        let mut cipher = [0u8; 8];
        for (out, byte) in cipher.iter_mut().zip(command.to_be_bytes()) {
            *out = model.next_byte(byte);
        }
        u64::from_be_bytes(cipher)
    }

    /// #267: a state saved while an encrypted cartridge runs in the KEY2 phase carries the phase
    /// and the KEY2 stream, so a fresh machine continues the encrypted session exactly as the
    /// uninterrupted run does. Synthetic table and image only.
    #[test]
    fn a_save_state_restores_the_key2_phase_and_stream_on_a_fresh_machine() {
        let key = synthetic_key();
        let (image, _) = encrypted_image(&key);
        let idcode = u32::from_le_bytes(*b"TEST");
        let mut machine = Nds::new_with_key1(image.clone(), Some(&key)).expect("synthetic image");
        let mut model = Key2::after_reset();

        // 3Ch -> KEY1 phase; 4llll switches KEY2 seeds after the reset-stream dummy; Allll -> KEY2.
        let _ = cart_block(&mut machine, 0x3C00_0000_0000_0000, 0);
        let _ = cart_block(
            &mut machine,
            key.encrypt_command(idcode, 0x4111_1123_4560_0001),
            4,
        );
        skip_dummy(&mut model);
        model = Key2::seeded(2, 0x12_3456);
        let _ = cart_block(
            &mut machine,
            key.encrypt_command(idcode, 0xA000_0000_0000_0001),
            4,
        );
        skip_dummy(&mut model);
        for _ in 0..0x1000 - crate::key2::DUMMY_BYTES {
            let _ = model.next_byte(0);
        }
        // One KEY2 data read moves the stream past the point where the phase was entered.
        let cipher = encrypt_key2(&mut model, 0xB700_8000_0000_0000);
        let data = cart_block(&mut machine, cipher, 1);
        for (pos, byte) in data.iter().enumerate() {
            assert_eq!(
                *byte,
                model.next_byte(image[0x8000 + pos]),
                "live B7 byte {pos}"
            );
        }

        let saved = machine.save_state();

        // The uninterrupted run: B8 (KEY2-encrypted chip ID) then a B7 block.
        let b8 = encrypt_key2(&mut model, 0xB800_0000_0000_0000);
        let live_chip = cart_block(&mut machine, b8, 7);
        let mut expected_chip = Vec::new();
        for byte in crate::cart::CHIP_ID.to_le_bytes() {
            expected_chip.push(model.next_byte(byte));
        }
        assert_eq!(live_chip, expected_chip, "the live machine decrypts B8");

        // A fresh machine loaded from the state has to produce the same reply bytes.
        let mut fresh = Nds::new_with_key1(image.clone(), Some(&key)).expect("synthetic image");
        fresh
            .load_state(&saved)
            .expect("the state loads into a fresh machine");
        let fresh_chip = cart_block(&mut fresh, b8, 7);
        assert_eq!(
            fresh_chip, live_chip,
            "the next encrypted command after load matches the uninterrupted run"
        );

        let b7 = encrypt_key2(&mut model, 0xB700_8000_0000_0000);
        let live_data = cart_block(&mut machine, b7, 1);
        let fresh_data = cart_block(&mut fresh, b7, 1);
        assert_eq!(
            fresh_data, live_data,
            "later encrypted reads keep matching the uninterrupted run"
        );
    }

    /// A save chip's body follows the fixed part of the DS state and comes back unchanged.
    #[test]
    fn a_save_state_round_trips_the_save_chip_body() {
        let key = synthetic_key();
        let (image, _) = encrypted_image(&key);
        let mut machine = Nds::new_with_key1(image.clone(), Some(&key)).expect("synthetic image");
        let body: Vec<u8> = (0..0x200u32).map(|index| (index as u8) ^ 0x3C).collect();
        assert_eq!(machine.load_battery_body(&body, 0), Ok(true));

        let saved = machine.save_state();
        assert_eq!(
            saved.len(),
            STATE_LEN + 0x200,
            "the fixed part plus the 512-byte chip body"
        );

        let mut fresh = Nds::new_with_key1(image, Some(&key)).expect("synthetic image");
        fresh
            .load_state(&saved)
            .expect("the state loads into a fresh machine");
        assert_eq!(
            fresh.battery_body().as_deref(),
            Some(body.as_slice()),
            "the loaded machine holds the saved chip body"
        );
        assert_eq!(
            fresh.bus().cart().chip(),
            Some(crate::save::Chip::Eeprom512)
        );
    }

    #[test]
    fn a_state_header_reports_its_version_before_its_length() {
        let expected = 100;
        let mut old = vec![0u8; 66];
        old[1] = STATE_VERSION - 1;
        let why = check_state_header(&old, expected, STATE_MODE_DS)
            .unwrap_err()
            .to_string();
        assert!(why.contains("older version"), "{why}");

        let mut current = vec![0u8; 70];
        current[1] = STATE_VERSION;
        let why = check_state_header(&current, expected, STATE_MODE_DS)
            .unwrap_err()
            .to_string();
        assert!(why.contains("size doesn't match"), "{why}");

        let why = check_state_header(&[STATE_MODE_DS], expected, STATE_MODE_DS)
            .unwrap_err()
            .to_string();
        assert!(why.contains("size doesn't match"), "{why}");

        let mut wrong_mode = vec![0u8; expected];
        wrong_mode[0] = STATE_MODE_DSI;
        wrong_mode[1] = STATE_VERSION;
        let err = check_state_header(&wrong_mode, expected, STATE_MODE_DS).unwrap_err();
        assert!(matches!(err, StateRefusal::Core(_)));
    }
}
