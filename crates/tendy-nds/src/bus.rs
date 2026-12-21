//! The memory map both CPUs see, the shared WRAM window and the I/O page this slice answers.
//!
//! GBATEK, *DS Memory Maps*: one [`Bus`] holds the whole machine and [`Bus::set_side`] picks which
//! CPU's map the next step runs in. Both CPUs see main RAM (4 MiB at `$02000000`, mirrored through
//! a 16 MiB window), the shared WRAM window at `$03000000` (whose two 16 KiB halves `WRAMCNT`
//! hands to the CPUs), the ARM7's own 64 KiB at `$03800000`, their own 4 KiB I/O page at
//! `$04000000`, palettes at `$05000000`, VRAM at `$06000000`, OAM at `$07000000`, and a BIOS window
//! ($FFFF0000 on the ARM9, $00000000 on the ARM7): the owner's image when one was supplied, the HLE
//! stubs otherwise.
//!
//! **An address a map does not name reads zero and ignores writes.** That is what GBATEK says
//! undefined I/O ports do, and it is the only answer that cannot fault: a game probing a register
//! this slice has not built yet sees "nothing there" instead of a panic. Valid regions inside a
//! 16 MiB block are mirrored through the rest of the block (TCM and BIOS excepted), which is why
//! every region below masks its index.
//!
//! **The I/O page is per CPU.** Both CPUs' registers live at the same addresses and are different
//! registers, so each side has its own 4 KiB page. Shared state — the IPC FIFOs, the shared WRAM,
//! the ARM9's debug text — is not in a page; it lives once, here.
//!
//! **Reads the hardware computes** (a timer's counter, the IPC FIFO's status bits, the other CPU's
//! `IPCSYNC` nibble) are answered from live state and never from the page. Everything else in the
//! page is storage, so a register this slice does not interpret at least reads back what was
//! written.

use tendy_arm::Bus as ArmBus;
use tendy_core::Buttons;

use crate::cart::{self, Cart};
use crate::debug_text::{self, DebugText};
use crate::dma::{self, Dma};
use crate::ds;
use crate::dsi::{self, Dsi};
use crate::gpu::{DISP_MMEM_FIFO, Gpu};
use crate::ipc::{self, Ipc};
use crate::irq;
use crate::math::Math;
use crate::rtc::{self, Rtc};
use crate::spi::{self, Spi};
use crate::spu::{SoundMem, Spu};
use crate::timers::Timers;

/// Where main RAM starts in both maps.
pub const MAIN_RAM_BASE: u32 = 0x0200_0000;
/// How much main RAM there is.
pub const MAIN_RAM_BYTES: usize = 4 * 1024 * 1024;
/// How far the main-RAM window runs: 16 MiB, so the 4 MiB of RAM answers four times.
pub const MAIN_RAM_WINDOW: u32 = 0x0100_0000;
/// Where the ARM7's own work RAM starts.
pub const WRAM7_BASE: u32 = 0x0380_0000;
/// How much work RAM the ARM7 has.
pub const WRAM7_BYTES: usize = 64 * 1024;
/// Where the shared WRAM window starts in both maps.
pub const SHARED_BASE: u32 = 0x0300_0000;
/// How much WRAM the two CPUs share.
pub const SHARED_BYTES: usize = 32 * 1024;
/// The palette RAM's size; the ARM9 sees it at `$05000000`.
pub const PALETTE_BYTES: usize = 2 * 1024;
/// The LCDC VRAM's size; the ARM9 sees it at `$06000000`.
pub const VRAM_BYTES: usize = 656 * 1024;
/// The object attribute memory's size; the ARM9 sees it at `$07000000`.
pub const OAM_BYTES: usize = 2 * 1024;
/// Where the I/O page's window starts in both maps.
pub const IO_BASE: u32 = 0x0400_0000;
/// How big one CPU's I/O page is. The ARM9's page has two halves: the shared first 4 KiB and,
/// at `$04001000`, 2D Engine B's registers.
pub const IO_PAGE_BYTES: usize = 0x2000;
/// The mask from an I/O address to its offset in the page.
pub const IO_MASK: u32 = IO_PAGE_BYTES as u32 - 1;
/// `IPCFIFORECV`: the ARM7's and the ARM9's receive port, outside the I/O page.
pub const FIFO_RECV: u32 = 0x0410_0000;
/// The ARM7's wireless window: ports, and 8 KiB of Wifi RAM at `+0x4000`. The 32 KiB WS0
/// (`$04800000`) and WS1 (`$04808000`) regions answer the same, and `$04810000` up is nothing
/// (GBATEK, *DS Memory Maps* and *DS I/O Maps*).
pub const WIFI_BASE: u32 = 0x0480_0000;
/// How much Wifi RAM there is.
pub const WIFI_RAM_BYTES: usize = 8 * 1024;
/// ARM7 cycles between tick-driven RTC polls while `RCNT` is armed: about 1/64 s at 33.513982 MHz,
/// far finer than the one-second minute edge the poll exists to notice. Command writes and status
/// or RCNT reads still poll immediately.
pub const RTC_POLL_CYCLES: u32 = 523_656;

/// Which 16 MiB block of the DS memory map an address lands in (GBATEK, *DS Memory Maps*:
/// `$02000000` main RAM, `$03000000` shared WRAM / WRAM7, `$04000000` I/O ports, `$05000000`
/// palettes, `$06000000` VRAM, `$07000000` OAM; everything else is the BIOS window or DSi-only).
/// One decode shared by the read, write, fetch and peek paths, so the fast paths and the map
/// cannot drift apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Region {
    MainRam,
    Wram,
    Io,
    Palette,
    Vram,
    Oam,
    Other,
}

/// The top byte selects the region: every mapped block below `$0800_0000` is one 16 MiB block
/// (GBATEK, *DS Memory Maps*).
#[inline]
fn region(addr: u32) -> Region {
    match addr >> 24 {
        0x02 => Region::MainRam,
        0x03 => Region::Wram,
        0x04 => Region::Io,
        0x05 => Region::Palette,
        0x06 => Region::Vram,
        0x07 => Region::Oam,
        _ => Region::Other,
    }
}

/// Where a `$03xxxxxx` access lands: the shared 32 KiB, the ARM7's own 64 KiB work RAM, or
/// nothing when the ARM9's `WRAMCNT` split gives it no shared RAM.
enum Wram {
    Shared(usize),
    Wram7(usize),
    None,
}

/// Where `addr` lands in the Wifi RAM, or `None` for the ports and the unused rest of the window.
fn wifi_ram_index(addr: u32) -> Option<usize> {
    let offset = (addr - WIFI_BASE) & 0x7FFF;
    (0x4000..0x6000)
        .contains(&offset)
        .then(|| (offset - 0x4000) as usize)
}

/// `IPCSYNC`'s offset in the I/O page.
pub const IPCSYNC: usize = 0x180;
/// `IPCFIFOCNT`'s offset.
pub const IPCFIFOCNT: usize = 0x184;
/// `IPCFIFOSEND`'s offset.
pub const IPCFIFOSEND: usize = 0x188;
/// `WRAMCNT`'s offset on the ARM9's page.
pub const WRAMCNT: usize = 0x247;
/// `POSTFLG`'s offset on either CPU's page: bit 0 is the boot-completed flag
/// (GBATEK, *4000300h - NDS7/NDS9 - POSTFLG*).
pub const POSTFLG: usize = 0x300;
/// `HALTCNT`'s offset on the ARM7's page.
pub const HALTCNT: usize = 0x301;
/// `IE`'s offset: 32 bits, one per request.
pub const IE: usize = 0x210;
/// `IF`'s offset: 32 bits, write a 1 to acknowledge.
pub const IF: usize = 0x214;
/// `IME`'s offset: bit 0 is the master enable.
pub const IME: usize = 0x208;
/// `KEYINPUT`'s offset: the ten buttons, bits 0-9, 0 = held down (GBATEK, *DS Keypad*).
pub const KEYINPUT: usize = 0x130;
/// `KEYCNT`'s offset: the keypad interrupt mask and enable, on each CPU's own page.
pub const KEYCNT: usize = 0x132;
/// `EXTKEYIN`'s offset: X/Y, the pen and the hinge, wired to the ARM7 alone.
pub const EXTKEYIN: usize = 0x136;

/// Which CPU's map a step runs in. The two CPUs' registers sit at the same addresses and are
/// different registers, so this is the switch between two views of one machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Arm9,
    Arm7,
}

impl Side {
    /// Both CPUs, the ARM9 first — the order frame events happen in.
    pub const BOTH: [Side; 2] = [Side::Arm9, Side::Arm7];

    /// The index for the two-element arrays that hold one of something per CPU.
    pub fn index(self) -> usize {
        match self {
            Side::Arm9 => 0,
            Side::Arm7 => 1,
        }
    }

    /// The CPU on the other side of the IPC registers.
    pub fn other(self) -> Side {
        match self {
            Side::Arm9 => Side::Arm7,
            Side::Arm7 => Side::Arm9,
        }
    }
}

/// A little-endian read of `width` bytes from `index` in `buffer`, wrapping at the buffer's end so a
/// mirrored region answers past its own size.
fn bytes(buffer: &[u8], index: usize, width: u32) -> u32 {
    let width = width as usize;
    let mut value = 0;
    if index + width <= buffer.len() {
        for (offset, byte) in buffer[index..index + width].iter().enumerate() {
            value |= u32::from(*byte) << (8 * offset);
        }
        return value;
    }
    for offset in 0..width {
        value |= u32::from(buffer[(index + offset) % buffer.len()]) << (8 * offset);
    }
    value
}

/// A little-endian write of `width` bytes at `index` in `buffer`, wrapping like [`bytes`].
fn put_bytes(buffer: &mut [u8], index: usize, width: u32, value: u32) {
    let width = width as usize;
    let len = buffer.len();
    if index + width <= len {
        buffer[index..index + width].copy_from_slice(&value.to_le_bytes()[..width]);
        return;
    }
    for offset in 0..width {
        buffer[(index + offset) % len] = (value >> (8 * offset)) as u8;
    }
}

/// A VRAM read of `width` bytes through the bank mapping: two mappings can overlap one address,
/// in which case their bytes are ORed together.
fn vram_read(gpu: &Gpu, addr: u32, width: u32, arm7: bool) -> u32 {
    let mut value = 0;
    for offset in 0..width {
        value |= u32::from(gpu.vram.read8(addr.wrapping_add(offset), arm7)) << (8 * offset);
    }
    value
}

/// The whole machine as the two CPUs address it: memory, the two I/O pages and the shared state
/// between them.
pub struct Bus {
    /// The map the next read, write or fetch runs in.
    side: Side,
    ram: Box<[u8]>,
    wram7: Box<[u8]>,
    shared: Box<[u8]>,
    /// The ARM7's 8 KiB Wifi RAM at `$04804000`.
    wifi: Box<[u8]>,
    /// The video hardware: VRAM banking, both engines, capture and the composed picture.
    gpu: Gpu,
    /// Each CPU's I/O page.
    io: [Box<[u8]>; 2],
    timers: [Timers; 2],
    /// The ARM9's hardware divide and square-root unit.
    math: Math,
    dma: [Dma; 2],
    ipc: Ipc,
    text: DebugText,
    cart: Cart,
    spi: Spi,
    /// Owner-supplied DS-mode BIOS ROMs (`05-ds.md` §4.2): the ARM7's 16 KiB and the ARM9's 4 KiB
    /// (or 32 KiB zero-padded). `None` keeps the HLE stub in that CPU's BIOS window; DSi mode
    /// keeps its own images in `dsi`.
    bios7: Option<Box<[u8]>>,
    bios9: Option<Box<[u8]>>,
    rtc: Rtc,
    /// The sound unit: sixteen channels, the mixers and the two capture units.
    spu: Spu,
    /// The pad the front end last sent: `KEYINPUT` on both CPUs and the ARM7's `EXTKEYIN` are
    /// computed from it and the touch state (GBATEK, *DS Keypad*).
    buttons: Buttons,
    /// The DS lid's hinge switch, as the front end last sent it: `false` open, `true` closed.
    /// Read as `EXTKEYIN` bit 7 on the ARM7 (GBATEK, *DS Keypad*) and never saved, like the pad.
    lid_closed: bool,
    /// Set by a write to the ARM7's `HALTCNT`; cleared when the core takes it.
    halt_request: bool,
    /// The ARM9's clock cycles since the machine started, for the debug clock port.
    cycles: u64,
    /// The odd ARM9 half-cycle the sound unit and the timers still owe: `cycles / 2` truncates per
    /// instruction, and about half of this machine's instructions are an odd number of cycles.
    /// Both count at the ARM7's 33.513982 MHz, so they share the one carried bit.
    half_odd: u32,
    /// ARM7 cycles accumulated toward the next tick-driven RTC poll (`RTC_POLL_CYCLES`).
    rtc_poll_cycles: u32,
    /// True while a DMA transfer is walking, so a transfer that programs another cannot recurse.
    dma_active: bool,
    /// A geometry-FIFO DMA channel paused because the FIFO filled mid-burst. Transient while the
    /// machine is frozen, like the GPU's held command words.
    dma_blocked: Option<(Side, usize)>,
    /// DMA timing triggers that arrived while the bus was frozen on a full geometry FIFO.
    deferred_dma: [[bool; 8]; 2],
    /// `Some` in DSi mode: the two BIOS images, the DSi register page and the AES unit. `None` is
    /// a DS, which pays one predictable test for the field and nothing else.
    dsi: Option<Box<Dsi>>,
}

impl Default for Bus {
    fn default() -> Self {
        Bus::new()
    }
}

impl Bus {
    /// A machine with zeroed RAM, no shared WRAM allocated to either CPU (mapping 0) and every
    /// register at its power-on value.
    pub fn new() -> Bus {
        Bus::with_ram(MAIN_RAM_BYTES)
    }

    /// A DS with the owner's DS-mode images: a supplied firmware backs the SPI flash and a
    /// supplied BIOS is mapped in its CPU's window; any absent piece keeps its fallback.
    pub fn new_ds(files: ds::Files) -> Bus {
        let mut bus = Bus::new();
        if let Some(firmware) = files.firmware {
            bus.spi = Spi::with_firmware(firmware);
        }
        bus.bios7 = files.bios7.map(Vec::into_boxed_slice);
        bus.bios9 = files.bios9.map(Vec::into_boxed_slice);
        bus
    }

    /// True when an owner-supplied ARM9 BIOS is mapped (so the ARM9 keeps high vectors on).
    pub(crate) fn has_bios9(&self) -> bool {
        self.bios9.is_some()
    }

    /// A DSi: 16 MiB of main RAM instead of 4, and the DSi's own register page in place of the
    /// nothing that answers `$04004000` on a DS.
    pub fn new_dsi(files: dsi::Files) -> Bus {
        let mut bus = Bus::with_ram(dsi::MAIN_RAM_LEN);
        bus.dsi = Some(Box::new(Dsi::new(files)));
        bus
    }

    fn with_ram(ram_bytes: usize) -> Bus {
        Bus {
            side: Side::Arm9,
            ram: vec![0; ram_bytes].into_boxed_slice(),
            wram7: vec![0; WRAM7_BYTES].into_boxed_slice(),
            shared: vec![0; SHARED_BYTES].into_boxed_slice(),
            wifi: vec![0; WIFI_RAM_BYTES].into_boxed_slice(),
            gpu: Gpu::new(),
            io: [
                vec![0; IO_PAGE_BYTES].into_boxed_slice(),
                vec![0; IO_PAGE_BYTES].into_boxed_slice(),
            ],
            timers: [Timers::new(); 2],
            math: Math::new(),
            dma: [Dma::new(); 2],
            ipc: Ipc::new(),
            text: DebugText::new(),
            cart: Cart::empty(),
            spi: Spi::new(),
            bios7: None,
            bios9: None,
            rtc: Rtc::new(),
            spu: Spu::new(),
            buttons: Buttons::NONE,
            lid_closed: false,
            halt_request: false,
            cycles: 0,
            half_odd: 0,
            rtc_poll_cycles: 0,
            dma_active: false,
            dma_blocked: None,
            deferred_dma: [[false; 8]; 2],
            dsi: None,
        }
    }

    /// The DSi hardware, in DSi mode only.
    pub fn dsi(&self) -> Option<&Dsi> {
        self.dsi.as_deref()
    }

    /// The DSi hardware, for the boot and for tests.
    pub fn dsi_mut(&mut self) -> Option<&mut Dsi> {
        self.dsi.as_deref_mut()
    }

    /// Choose the map the next access runs in.
    pub fn set_side(&mut self, side: Side) {
        self.side = side;
    }

    /// Put a cartridge image in the slot. The save chip comes from the table; a game the table
    /// does not name gets one sniffed from its commands.
    pub fn install_cart(&mut self, image: Vec<u8>) {
        self.cart = Cart::new(image);
    }

    /// The cartridge, for the battery file and the identity line.
    pub fn cart(&self) -> &Cart {
        &self.cart
    }

    /// The cartridge, for loading a saved body and for touch calibration in the SPI device.
    pub fn cart_mut(&mut self) -> &mut Cart {
        &mut self.cart
    }

    /// The ARM7's serial port: firmware, touchscreen ADC, microphone.
    pub fn spi_mut(&mut self) -> &mut Spi {
        &mut self.spi
    }

    pub fn spi(&self) -> &Spi {
        &self.spi
    }

    /// Set the pad the way the front end does. The ten buttons feed both CPUs' `KEYINPUT` and
    /// the ARM7's `EXTKEYIN`; X and Y appear in `EXTKEYIN` alone. Each CPU's enabled `KEYCNT`
    /// is compared against the new state.
    pub fn set_buttons(&mut self, buttons: Buttons) {
        self.buttons = buttons;
        for side in Side::BOTH {
            self.keypad_irq(side);
        }
    }

    /// `KEYINPUT`: the ten buttons in bits 0-9, 0 = held down, and the six bits above them read 1
    /// (GBATEK, *DS Keypad*: A, B, Select, Start, Right, Left, Up, Down, R, L).
    fn keyinput(&self) -> u16 {
        let mut value = 0x03FFu16;
        for (bit, button) in [
            (0, Buttons::A),
            (1, Buttons::B),
            (2, Buttons::SELECT),
            (3, Buttons::START),
            (4, Buttons::RIGHT),
            (5, Buttons::LEFT),
            (6, Buttons::UP),
            (7, Buttons::DOWN),
            (8, Buttons::R),
            (9, Buttons::L),
        ] {
            if self.buttons.0 & button.0 != 0 {
                value &= !(1 << bit);
            }
        }
        value
    }

    /// Closes (`true`) or opens the lid. GBATEK, *DS Keypad*: `EXTKEYIN` bit 7 is the hinge,
    /// 0 = open and 1 = closed, and "The hinge generates an interrupt request (there seems to be
    /// no way to disable this, unlike as for all other IRQ sources), however, the interrupt
    /// execution can be disabled in IE register". GBATEK, *DS Interrupts* names ARM7 request bit
    /// 22 "Screens unfolding": the request is raised on opening, so closing sets only the bit.
    /// Repeating the state already held raises nothing.
    pub fn set_lid(&mut self, closed: bool) {
        if closed == self.lid_closed {
            return;
        }
        self.lid_closed = closed;
        if !closed {
            self.raise(Side::Arm7, irq::LID);
        }
    }

    /// `EXTKEYIN`: X in bit 0 and Y in bit 1, the debug button always 1 in bit 3, the pen in bit 6
    /// (0 while the screen is touched) and the hinge in bit 7 (0 while open, 1 while closed) —
    /// GBATEK, *DS Keypad*.
    fn extkeyin(&self) -> u16 {
        let mut value = 0x007Fu16;
        if self.lid_closed {
            value |= 1 << 7;
        }
        if self.buttons.0 & Buttons::X.0 != 0 {
            value &= !1;
        }
        if self.buttons.0 & Buttons::Y.0 != 0 {
            value &= !2;
        }
        // The touch ADC's idle pair is `(0x000, 0xFFF)`; any other pair is a pen on the screen.
        if self.spi.touch() != (0x000, 0xFFF) {
            value &= !(1 << 6);
        }
        value
    }

    /// Raise `side`'s keypad request when its `KEYCNT` condition is met: bits 0-9 select the keys,
    /// bit 14 enables the request and bit 15 picks all-of over any-of (GBATEK, *DS Keypad*). The
    /// compare is against the pressed state, since `KEYINPUT` is active low; an empty mask selects
    /// nothing.
    fn keypad_irq(&mut self, side: Side) {
        let control = self.page_u16(side, KEYCNT) & 0xC3FF;
        let selected = control & 0x03FF;
        if control & 0x4000 == 0 || selected == 0 {
            return;
        }
        let pressed = !self.keyinput() & 0x03FF;
        let matched = if control & 0x8000 != 0 {
            selected & pressed == selected
        } else {
            selected & pressed != 0
        };
        if matched {
            self.raise(side, irq::KEYPAD);
        }
    }

    /// Raise the ARM7's `SERIAL` request (bit 7) for an RTC `/INT` high-to-low edge on the SIO
    /// SI line, when `RCNT` has general-purpose mode and its SI interrupt enabled (GBATEK,
    /// *DS Real Time Clock* / *4000134h - RCNT*: RCNT=8144h, high-to-low SI transitions).
    fn service_rtc_irq(&mut self) {
        if self.rtc.take_serial_irq() {
            self.raise(Side::Arm7, irq::SERIAL);
        }
    }

    /// The clock chip, whose time comes from the host.
    pub fn rtc_mut(&mut self) -> &mut Rtc {
        &mut self.rtc
    }

    pub fn rtc(&self) -> &Rtc {
        &self.rtc
    }

    /// The sound unit, for the audio the app drains and for its saved block.
    pub fn spu(&self) -> &Spu {
        &self.spu
    }

    /// Run `act` with the sound unit and the three memories a channel or a capture unit can reach.
    /// The borrows are split by field so the unit and the RAM are both mutable at once.
    fn with_sound<R>(&mut self, act: impl FnOnce(&mut Spu, &mut SoundMem) -> R) -> R {
        let wramcnt = self.wramcnt();
        let mut mem = SoundMem {
            ram: &mut self.ram,
            wram7: &mut self.wram7,
            shared: &mut self.shared,
            wramcnt,
        };
        act(&mut self.spu, &mut mem)
    }

    /// Move the sound unit by `clocks` of the 33.513982 MHz clock, mixing a sample every 1,024.
    pub fn sound_tick(&mut self, clocks: u32) {
        self.with_sound(|spu, mem| spu.tick(mem, clocks));
    }

    /// Interleaved stereo frames, up to `out.len()/2`.
    pub fn drain_audio(&mut self, out: &mut [f32]) -> usize {
        self.spu.read_samples(out)
    }

    /// The rate the app plays at (48 kHz by default).
    pub fn set_sample_rate(&mut self, hz: u32) {
        self.spu.set_sample_rate(hz);
    }

    /// Which channels stay audible; bit 0 is `ch1`.
    pub fn set_channel_mask(&mut self, mask: u32) {
        self.spu.set_channel_mask(mask);
    }

    /// Append the sound block to a state blob.
    pub fn sound_state(&self, out: &mut Vec<u8>) {
        self.spu.state(out);
    }

    /// Restore the sound block; `false` when the slice is short.
    pub fn load_sound_state(&mut self, bytes: &[u8]) -> bool {
        self.spu.load_state(bytes)
    }

    /// Append the ARM9 divide/square-root unit's block to a state blob.
    pub fn math_state(&self, out: &mut Vec<u8>) {
        self.math.state(out);
    }

    /// Restore the divide/square-root block; `false` when the slice is short.
    pub fn load_math_state(&mut self, bytes: &[u8]) -> bool {
        self.math.load_state(bytes)
    }

    /// The video hardware, for the line loop and the finished picture.
    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    pub fn gpu_mut(&mut self) -> &mut Gpu {
        &mut self.gpu
    }

    /// True while the geometry FIFO's full back-pressure holds the machine: a command word waits
    /// for room, or a DMA paused mid-burst. GBATEK, *DS 3D Geometry Commands*: "If the FIFO is
    /// full, then a wait is generated until data is removed from the FIFO, ie. the STR opcode gets
    /// freezed, during the wait, the bus cannot be used even by DMA, interrupts, or by the NDS7
    /// CPU."
    pub fn gxfifo_stalled(&self) -> bool {
        self.gpu.geometry_stalled() || self.dma_blocked.is_some()
    }

    /// Commit held geometry words and resume a paused geometry DMA as the FIFO makes room.
    /// Returns true while the stall still holds.
    pub fn gxfifo_service(&mut self) -> bool {
        self.gpu.geometry_service();
        if !self.gpu.geometry_stalled()
            && let Some((side, channel)) = self.dma_blocked.take()
        {
            self.run_dma(side, channel);
        }
        self.gxfifo_stalled()
    }

    /// Start any DMA timing triggers that arrived while the bus was frozen.
    pub fn flush_deferred_dma(&mut self) {
        if self.gxfifo_stalled() {
            return;
        }
        for side in Side::BOTH {
            for mode in 0..self.deferred_dma[side.index()].len() {
                if self.deferred_dma[side.index()][mode] {
                    self.deferred_dma[side.index()][mode] = false;
                    self.trigger_dma(side, mode as u32);
                    if self.gxfifo_stalled() {
                        return;
                    }
                }
            }
        }
    }

    /// The map the next access runs in.
    pub fn side(&self) -> Side {
        self.side
    }

    pub fn main_ram(&self) -> &[u8] {
        &self.ram
    }

    pub fn main_ram_mut(&mut self) -> &mut [u8] {
        &mut self.ram
    }

    /// The ARM7's own work RAM, then the shared 32 KiB, as one slice for the save container.
    pub fn wram(&self) -> (&[u8], &[u8]) {
        (&self.wram7, &self.shared)
    }

    pub fn wram_mut(&mut self) -> (&mut [u8], &mut [u8]) {
        (&mut self.wram7, &mut self.shared)
    }

    /// One CPU's 4 KiB page, for the save container.
    pub fn io_page(&self, side: Side) -> &[u8] {
        &self.io[side.index()]
    }

    fn page(&self, side: Side) -> &[u8] {
        &self.io[side.index()]
    }

    fn page_mut(&mut self, side: Side) -> &mut [u8] {
        &mut self.io[side.index()]
    }

    fn page_u16(&self, side: Side, offset: usize) -> u16 {
        u16::from_le_bytes([self.page(side)[offset], self.page(side)[offset + 1]])
    }

    fn page_u32(&self, side: Side, offset: usize) -> u32 {
        let page = self.page(side);
        u32::from_le_bytes([
            page[offset],
            page[offset + 1],
            page[offset + 2],
            page[offset + 3],
        ])
    }

    fn set_page_u16(&mut self, side: Side, offset: usize, value: u16) {
        self.page_mut(side)[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn set_page_u32(&mut self, side: Side, offset: usize, value: u32) {
        self.page_mut(side)[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// The shared-WRAM mapping: bits 0-1 of `WRAMCNT`, `0 = 32K/0K`, `1 = 2nd 16K/1st 16K`,
    /// `2 = 1st 16K/2nd 16K`, `3 = 0K/32K` (ARM9 first, ARM7 second).
    pub fn wramcnt(&self) -> u8 {
        self.page(Side::Arm9)[WRAMCNT] & 3
    }

    /// Set the shared-WRAM split the way the BIOS's boot code leaves it, with no CPU write.
    pub fn set_wramcnt(&mut self, split: u8) {
        self.page_mut(Side::Arm9)[WRAMCNT] = split & 3;
    }

    /// Set `POSTFLG` bit 0 on both CPUs the way the BIOS/firmware leaves it when boot completes
    /// (GBATEK, *4000300h - NDS7/NDS9 - POSTFLG*), with no CPU write: the NDS7 register takes
    /// writes only from BIOS code.
    pub fn set_postflg_boot_completed(&mut self) {
        for side in Side::BOTH {
            self.page_mut(side)[POSTFLG] |= 1;
        }
    }

    /// Where the shared window's address lands in the 32 KiB, or `None` when this CPU has none of
    /// it — which the ARM7 turns into a mirror of its own work RAM and the ARM9 into nothing.
    fn shared_index(&self, addr: u32) -> Option<usize> {
        let offset = (addr - SHARED_BASE) as usize;
        let half = SHARED_BYTES / 2;
        let (base, mask) = match (self.side, self.wramcnt()) {
            (Side::Arm9, 0) => (0, SHARED_BYTES - 1),
            (Side::Arm9, 1) => (half, half - 1),
            (Side::Arm9, 2) => (0, half - 1),
            (Side::Arm9, _) => return None,
            (Side::Arm7, 0) => return None,
            (Side::Arm7, 1) => (0, half - 1),
            (Side::Arm7, 2) => (half, half - 1),
            (Side::Arm7, _) => (0, SHARED_BYTES - 1),
        };
        Some(base + (offset & mask))
    }

    /// Where a `$03xxxxxx` access lands for this CPU and `WRAMCNT` (GBATEK, *DS Memory Maps* /
    /// *DS Shared WRAM*): the ARM9's window covers all of `$03xxxxxx`, the ARM7's covers
    /// `$03000000..$03800000`, and the ARM7's own work RAM starts at `$03800000`.
    fn wram_target(&self, addr: u32) -> Wram {
        if self.side == Side::Arm9 || addr < WRAM7_BASE {
            if let Some(index) = self.shared_index(addr) {
                return Wram::Shared(index);
            }
            // "When the ARM7 has 0K, the ARM7's shared window mirrors its own work RAM."
            if self.side == Side::Arm7 {
                return Wram::Wram7((addr - SHARED_BASE) as usize & (WRAM7_BYTES - 1));
            }
            return Wram::None;
        }
        Wram::Wram7((addr - WRAM7_BASE) as usize & (WRAM7_BYTES - 1))
    }

    /// Where a main-RAM address lands in the 4 MiB (16 MiB on a DSi, where the RAM is the
    /// window): GBATEK, *DS Memory Maps*: main memory is mirrored through the 16 MiB block.
    #[inline]
    fn ram_index(&self, addr: u32) -> usize {
        (addr - MAIN_RAM_BASE) as usize & (self.ram.len() - 1)
    }

    /// True when `addr` is in the ARM7's wireless window, which is RAM rather than I/O: the I/O
    /// page mask would fold `$04804000` onto `$04000000` and a RAM test there would switch the
    /// LCD off (index 4). The debug-text ports are the one carve-out (GBATEK, *DS Memory Maps* /
    /// *DS I/O Maps*).
    fn wifi_window(&self, addr: u32) -> bool {
        self.side == Side::Arm7
            && addr >= WIFI_BASE
            && !(debug_text::BASE..debug_text::END).contains(&addr)
    }

    /// A read of `width` bytes that always lands somewhere: `None` means the map names nothing.
    fn region_read(&mut self, addr: u32, width: u32) -> Option<u32> {
        match region(addr) {
            Region::MainRam => {
                // 4 MiB of RAM answers four times through the window on a DS; on a DSi the
                // same expression is the identity, because the RAM is the window.
                let index = self.ram_index(addr);
                Some(bytes(&self.ram, index, width))
            }
            Region::Wram => Some(match self.wram_target(addr) {
                Wram::Shared(index) => bytes(&self.shared, index, width),
                Wram::Wram7(index) => bytes(&self.wram7, index, width),
                Wram::None => 0,
            }),
            Region::Io => {
                let offset = addr.wrapping_sub(FIFO_RECV);
                if offset < 4 {
                    return Some(self.fifo_recv(offset, width));
                }
                let rom = addr.wrapping_sub(cart::ROMDATAIN);
                if rom < 4 {
                    return Some(self.read_rom_data(addr, width));
                }
                if self.wifi_window(addr) {
                    // The wireless window is not I/O; it answers its 8 KiB of RAM (and zero for
                    // the ports and the rest of the window).
                    return Some(
                        wifi_ram_index(addr).map_or(0, |index| bytes(&self.wifi, index, width)),
                    );
                }
                Some(self.io_read(addr, width))
            }
            Region::Palette => Some(self.gpu.palette_read(addr - 0x0500_0000, width)),
            Region::Vram => {
                if self.side == Side::Arm9 {
                    return Some(vram_read(&self.gpu, addr, width, false));
                }
                // The ARM7's own window is the first 256 KiB; the rest of the region is not its.
                if addr < 0x0604_0000 {
                    return Some(vram_read(&self.gpu, addr, width, true));
                }
                Some(0)
            }
            Region::Oam => Some(self.gpu.oam_read(addr - 0x0700_0000, width)),
            Region::Other => {
                // The three addresses only a DSi answers. Each is one range test behind the
                // `Option`, reached only by an address no DS device claimed, so a DS pays a
                // predictable branch here and never on the RAM, I/O or VRAM paths above.
                if let Some(dsi) = &self.dsi {
                    if (dsi::MIRROR_BASE..dsi::MIRROR_BASE + dsi::MAIN_RAM_LEN as u32)
                        .contains(&addr)
                    {
                        let index = (addr - dsi::MIRROR_BASE) as usize;
                        return Some(bytes(&self.ram, index, width));
                    }
                    if self.side == Side::Arm9 && addr >= 0xFFFF_0000 {
                        let mut value = 0;
                        for offset in 0..width {
                            let byte = dsi.bios9(addr - 0xFFFF_0000 + offset);
                            value |= u32::from(byte) << (8 * offset);
                        }
                        return Some(value);
                    }
                    if self.side == Side::Arm7 && addr < dsi::BIOS_LEN as u32 {
                        let mut value = 0;
                        for offset in 0..width {
                            let byte = dsi.bios7(addr + offset);
                            value |= u32::from(byte) << (8 * offset);
                        }
                        return Some(value);
                    }
                }
                // A DS answers its BIOS windows with the owner's image when one was supplied,
                // else with the HLE entry stubs. GBATEK *DS Memory Maps*: `FFFF0000h` is the
                // ARM9's 32 KiB window (the 4 KiB dump is zero-extended) and `00000000h` the
                // ARM7's 16 KiB one.
                if self.dsi.is_none() {
                    if self.side == Side::Arm9
                        && addr >= 0xFFFF_0000
                        && let Some(image) = &self.bios9
                    {
                        let start = (addr - 0xFFFF_0000) as usize;
                        let mut value = 0;
                        for offset in 0..width as usize {
                            let byte = image.get(start + offset).copied().unwrap_or(0);
                            value |= u32::from(byte) << (8 * offset);
                        }
                        return Some(value);
                    }
                    if self.side == Side::Arm7
                        && addr < ds::BIOS7_LEN as u32
                        && let Some(image) = &self.bios7
                    {
                        let start = addr as usize;
                        let mut value = 0;
                        for offset in 0..width as usize {
                            let byte = image.get(start + offset).copied().unwrap_or(0);
                            value |= u32::from(byte) << (8 * offset);
                        }
                        return Some(value);
                    }
                    return crate::bios::window(self.side, addr, width);
                }
                None
            }
        }
    }

    /// A write of `width` bytes; false when the map names nothing at `addr`.
    fn region_write(&mut self, addr: u32, width: u32, value: u32) -> bool {
        match region(addr) {
            Region::MainRam => {
                let index = self.ram_index(addr);
                put_bytes(&mut self.ram, index, width, value);
                true
            }
            Region::Wram => {
                match self.wram_target(addr) {
                    Wram::Shared(index) => put_bytes(&mut self.shared, index, width, value),
                    Wram::Wram7(index) => put_bytes(&mut self.wram7, index, width, value),
                    Wram::None => {}
                }
                true
            }
            Region::Io => {
                if self.wifi_window(addr) {
                    if let Some(index) = wifi_ram_index(addr) {
                        put_bytes(&mut self.wifi, index, width, value);
                    }
                    return true;
                }
                self.io_write(addr, width, value);
                true
            }
            Region::Palette => {
                self.gpu.palette_write(addr - 0x0500_0000, width, value);
                true
            }
            Region::Vram => {
                match self.side {
                    // The ARM9's VRAM ignores byte stores; wider ones are split into the bytes
                    // the bank mapping carries.
                    Side::Arm9 => {
                        if width >= 2 {
                            for offset in 0..width {
                                self.gpu.vram.write8(
                                    addr.wrapping_add(offset),
                                    (value >> (8 * offset)) as u8,
                                    false,
                                );
                            }
                        }
                    }
                    // The ARM7 sees two 128 KiB banks of its own, and its byte stores do land.
                    Side::Arm7 => {
                        for offset in 0..width {
                            let at = addr.wrapping_add(offset);
                            if at < 0x0604_0000 {
                                self.gpu
                                    .vram
                                    .write8(at, (value >> (8 * offset)) as u8, true);
                            }
                        }
                    }
                }
                true
            }
            Region::Oam => {
                self.gpu.oam_write(addr - 0x0700_0000, width, value);
                true
            }
            Region::Other => {
                if self.dsi.is_some() {
                    if (dsi::MIRROR_BASE..dsi::MIRROR_BASE + dsi::MAIN_RAM_LEN as u32)
                        .contains(&addr)
                    {
                        let index = (addr - dsi::MIRROR_BASE) as usize;
                        put_bytes(&mut self.ram, index, width, value);
                        return true;
                    }
                    // Both BIOS windows are read-only on the hardware; the store is swallowed,
                    // not pushed on to a device further down the map.
                    if (self.side == Side::Arm9 && addr >= 0xFFFF_0000)
                        || (self.side == Side::Arm7 && addr < dsi::BIOS_LEN as u32)
                    {
                        return true;
                    }
                } else if (self.side == Side::Arm9 && addr >= 0xFFFF_0000)
                    || (self.side == Side::Arm7 && addr < ds::BIOS7_LEN as u32)
                {
                    // The DS BIOS windows are read-only too, whether the bytes are the owner's
                    // image (GBATEK, *DS Memory Maps*) or the HLE stubs.
                    return true;
                }
                false
            }
        }
    }

    /// A byte of the I/O page at `addr`, with the computed registers answered from live state.
    fn io_read8(&mut self, addr: u32) -> u8 {
        if let Some(byte) = self.text.read(addr, self.cycles) {
            return byte;
        }
        let offset = (addr & IO_MASK) as usize;
        if let Some(byte) = self.device_read8(offset) {
            return byte;
        }
        if let Some(byte) = self.gpu.read_io8(self.side, offset) {
            return byte;
        }
        if (IPCSYNC..IPCSYNC + 2).contains(&offset) {
            let value = self.sync_read(self.side);
            return (value >> (8 * (offset & 1))) as u8;
        }
        if (IPCFIFOCNT..IPCFIFOCNT + 2).contains(&offset) {
            let value = self.fifo_cnt(self.side);
            return (value >> (8 * (offset & 1))) as u8;
        }
        if Timers::owns(offset) {
            return self.timers[self.side.index()].read8(offset);
        }
        if self.side == Side::Arm9 && Math::owns(offset) {
            return self.math.read8(offset);
        }
        // The keypad: released keys read as 1, so a zeroed page would say every button is down
        // and a title's L+R+Start+Select soft-reset check acts on it.
        if (KEYCNT..KEYCNT + 2).contains(&offset) {
            let value = self.page_u16(self.side, KEYCNT) & 0xC3FF;
            return (value >> (8 * (offset & 1))) as u8;
        }
        if (KEYINPUT..KEYINPUT + 2).contains(&offset) {
            return (self.keyinput() >> (8 * (offset & 1))) as u8;
        }
        if self.side == Side::Arm7 && (EXTKEYIN..EXTKEYIN + 2).contains(&offset) {
            return (self.extkeyin() >> (8 * (offset & 1))) as u8;
        }
        self.page(self.side)[offset]
    }

    /// The I/O page's device registers that are computed rather than stored: `AUXSPICNT`/`DATA`
    /// and the ROM registers on both CPUs, then `SPICNT`/`SPIDATA` and the RTC clock line on the
    /// ARM7, which is the only CPU wired to them (GBATEK, *DS Cartridges*, *DS Serial Ports*).
    fn device_read8(&mut self, offset: usize) -> Option<u8> {
        let cpu = self.side.index();
        if (cart::AUXSPICNT..cart::AUXSPICNT + 2).contains(&offset) {
            let shift = 8 * (offset - cart::AUXSPICNT);
            return Some((self.cart.read_aux_spi_cnt(cpu) >> shift) as u8);
        }
        if offset == cart::AUXSPIDATA {
            return Some(self.cart.read_aux_spi_data(cpu));
        }
        if (cart::ROMCTRL..cart::ROMCTRL + 4).contains(&offset) {
            let shift = 8 * (offset - cart::ROMCTRL);
            return Some((self.cart.read_rom_ctrl(cpu) >> shift) as u8);
        }
        if self.side == Side::Arm7 {
            // The sound unit is the ARM7's: `$04000400` is also the ARM9's `GXFIFO` (GBATEK, *DS
            // Sound* vs *DS 3D Display*), so only this map answers it.
            if let Some(byte) = self.spu.read8(offset) {
                return Some(byte);
            }
            if (spi::SPICNT..spi::SPICNT + 2).contains(&offset) {
                let shift = 8 * (offset - spi::SPICNT);
                return Some((self.spi.read_cnt() >> shift) as u8);
            }
            if offset == spi::SPIDATA {
                return Some(self.spi.read_data());
            }
            if (rtc::RCNT..rtc::RCNT + 2).contains(&offset) {
                let shift = 8 * (offset - rtc::RCNT);
                return Some((self.rtc.read_cnt() >> shift) as u8);
            }
            if offset == rtc::RTC {
                return Some(self.rtc.read());
            }
        }
        None
    }

    fn io_read(&mut self, addr: u32, width: u32) -> u32 {
        // The DSi's own page is not the DS's page with different offsets: `$04004400` is the
        // AES window here, while the DS's page would fold it onto `$04000400` (the ARM7's sound
        // registers). It is answered before anything looks at an offset.
        if let Some(dsi) = &mut self.dsi
            && Dsi::owns(addr)
        {
            return dsi.read((addr - dsi::BASE) as usize, width as usize, self.side);
        }
        let mut value = 0;
        for index in 0..width {
            value |= u32::from(self.io_read8(addr.wrapping_add(index))) << (8 * index);
        }
        value
    }

    fn io_write(&mut self, addr: u32, width: u32, value: u32) {
        if let Some(dsi) = &mut self.dsi
            && Dsi::owns(addr)
        {
            dsi.write(
                (addr - dsi::BASE) as usize,
                width as usize,
                value,
                self.side,
            );
            return;
        }
        // The send FIFO is a word register; a narrower store is not one and is dropped.
        if (addr & IO_MASK) as usize == IPCFIFOSEND {
            if width == 4 {
                self.fifo_send(value);
            }
            return;
        }
        if self.device_write(addr, width, value) {
            return;
        }
        if self.text.write(addr, width, value) {
            return;
        }
        for index in 0..width {
            self.io_write8(addr.wrapping_add(index), (value >> (8 * index)) as u8);
        }
    }

    /// Stores to the cartridge and serial-port registers at their own widths. A narrower store to
    /// the cartridge's byte lanes is not dropped: `io_write8` merges it through
    /// [`Bus::cart_byte_write`].
    fn device_write(&mut self, addr: u32, width: u32, value: u32) -> bool {
        let offset = (addr & IO_MASK) as usize;
        let cpu = self.side.index();
        // The sound unit takes its stores a byte at a time, the way the hardware's 8-bit register
        // ports do, and they are the ARM7's alone (its `$04000400` is the ARM9's `GXFIFO`).
        if self.side == Side::Arm7 && Spu::owns(offset) {
            for index in 0..width {
                let byte = (value >> (8 * index)) as u8;
                self.with_sound(|spu, mem| spu.write8(mem, offset + index as usize, byte));
            }
            return true;
        }
        // `RCNT` is the ARM7's SIO control register at `$04000134`; the RTC's `/INT` is wired to
        // its SI pin (GBATEK, *4000134h - RCNT*). Byte lanes merge into the one 16-bit register.
        if self.side == Side::Arm7 && (rtc::RCNT..rtc::RCNT + 2).contains(&offset) {
            if width == 1 {
                self.rtc.write_cnt_byte(offset & 1 != 0, value as u8);
            } else {
                self.rtc.write_cnt(value as u16);
            }
            self.service_rtc_irq();
            return true;
        }
        match (offset, width) {
            (cart::AUXSPICNT, 2) => self.cart.write_aux_spi_cnt(cpu, value as u16),
            (cart::AUXSPIDATA, 1) => self.cart.write_aux_spi_data(cpu, value as u8),
            (cart::ROMCTRL, 4) => {
                let requests = self.cart.write_rom_ctrl(cpu, value);
                self.apply(self.side, requests);
            }
            (cart::ROMCMDOUT_L, 4) => self.cart.write_rom_cmd_out(cpu, false, value),
            (cart::ROMCMDOUT_H, 4) => self.cart.write_rom_cmd_out(cpu, true, value),
            (spi::SPICNT, 2) if self.side == Side::Arm7 => self.spi.write_cnt(value as u16),
            // `SPIDATA` is an eight-bit register, but the ARM7's flash driver clocks bytes with
            // 16-bit stores (halfword, the byte in the low lane): one transfer per store.
            (spi::SPIDATA, 1 | 2) if self.side == Side::Arm7 => {
                let irq = self.spi.write_data(value as u8);
                if irq != 0 {
                    self.raise(self.side, irq);
                }
            }
            (rtc::RTC, 1) if self.side == Side::Arm7 => {
                self.rtc.write(value as u8);
                self.service_rtc_irq();
            }
            // GBATEK, *DS Video Capture and Main Memory Display Mode*: main memory display feeds
            // "DISP_MMEM_FIFO (4 words = 8 pixels at once, 32bit data width)" on the ARM9. Only
            // 32-bit stores push pixels; 8/16-bit writes do not, and reads return generic storage.
            (DISP_MMEM_FIFO, 4) if self.side == Side::Arm9 => {
                self.gpu.write_disp_fifo(value);
            }
            _ => return false,
        }
        true
    }

    /// A narrow store that lands inside a cartridge register: `AUXSPICNT` and `ROMCTRL` take byte
    /// lanes, and card drivers feed `ROMCMDOUT` one byte at a time (big-endian, high byte first).
    /// Hardware merges the lane into the register; so does this.
    fn cart_byte_write(&mut self, offset: usize, value: u8) -> bool {
        let cpu = self.side.index();
        if (cart::AUXSPICNT..cart::AUXSPICNT + 2).contains(&offset) {
            let shift = 8 * (offset - cart::AUXSPICNT);
            let old = u32::from(self.cart.read_aux_spi_cnt(cpu));
            let merged = (old & !(0xFF << shift)) | (u32::from(value) << shift);
            self.cart.write_aux_spi_cnt(cpu, merged as u16);
            return true;
        }
        if offset == cart::AUXSPIDATA {
            self.cart.write_aux_spi_data(cpu, value);
            return true;
        }
        if (cart::ROMCTRL..cart::ROMCTRL + 4).contains(&offset) {
            let shift = 8 * (offset - cart::ROMCTRL);
            let old = self.cart.read_rom_ctrl(cpu);
            let merged = (old & !(0xFF << shift)) | (u32::from(value) << shift);
            let requests = self.cart.write_rom_ctrl(cpu, merged);
            self.apply(self.side, requests);
            return true;
        }
        if (cart::ROMCMDOUT_L..cart::ROMCMDOUT_L + 8).contains(&offset) {
            self.cart
                .write_rom_cmd_out_byte(cpu, offset - cart::ROMCMDOUT_L, value);
            return true;
        }
        false
    }

    fn io_write8(&mut self, addr: u32, value: u8) {
        let offset = (addr & IO_MASK) as usize;
        if Timers::owns(offset) {
            self.timers[self.side.index()].write8(offset, value);
            return;
        }
        if self.side == Side::Arm9 && Math::owns(offset) {
            self.math.write8(offset, value);
            return;
        }
        if self.cart_byte_write(offset, value) {
            return;
        }
        let side = self.side;
        // The video registers are theirs before the page is: the engine keeps them, and the byte
        // still lands in the page below for read-back.
        self.gpu.write_io8(side, offset, value);
        if (IPCSYNC..IPCSYNC + 2).contains(&offset) {
            self.page_mut(side)[offset] = value;
            self.sync_written();
        } else if (IPCFIFOCNT..IPCFIFOCNT + 2).contains(&offset) {
            let before = self.page_u16(side, IPCFIFOCNT);
            self.page_mut(side)[offset] = value;
            self.fifo_cnt_written(before);
        // "Writing IF acts as 0=No change, 1=Acknowledge": a set bit is cleared, a clear bit is
        // left alone.
        } else if (IF..IF + 4).contains(&offset) {
            self.page_mut(side)[offset] &= !value;
        } else if (KEYCNT..KEYCNT + 2).contains(&offset) {
            self.page_mut(side)[offset] = value;
            self.keypad_irq(side);
        } else if dma::owns(offset) {
            let channel = dma::channel(offset);
            let cnt_at = dma::BASE + channel * dma::STRIDE + dma::CNT;
            let before = self.page_u32(side, cnt_at);
            self.page_mut(side)[offset] = value;
            let after = self.page_u32(side, cnt_at);
            self.dma_start(channel, before, after);
        } else if offset == POSTFLG {
            // GBATEK, *4000300h - NDS7/NDS9 - POSTFLG*: the NDS7 register "can be written to
            // only from code executed in BIOS", bit 0 of both cannot be cleared once set, NDS7
            // bit 1 is always zero and NDS9 bit 1 is read-writeable (bits 2-7 always zero).
            let old = self.page(side)[offset];
            let value = if side == Side::Arm9 {
                (old & 1) | (value & 0x03)
            } else {
                old
            };
            self.page_mut(side)[offset] = value;
        } else if offset == HALTCNT {
            self.page_mut(side)[offset] = value;
            // "NDS7 HALTCNT ... 2=Halt" in bits 6-7. The ARM9 has no HALTCNT of its own.
            if side == Side::Arm7 && value & 0xC0 == 0x80 {
                self.halt_request = true;
            }
        } else {
            self.page_mut(side)[offset] = value;
        }
    }

    /// `IPCSYNC` as this CPU reads it: its own output and enable bits, and the other CPU's output
    /// nibble in bits 0-3.
    fn sync_read(&self, side: Side) -> u16 {
        let own = self.page_u16(side, IPCSYNC);
        let remote = self.page_u16(side.other(), IPCSYNC);
        ((remote >> 8) & ipc::SYNC_INPUT) | (own & (ipc::SYNC_OUTPUT | ipc::SYNC_IRQ_ENABLE))
    }

    /// After a store to `IPCSYNC`: bit 13 asks the other CPU for an interrupt and clears itself.
    fn sync_written(&mut self) {
        let side = self.side;
        let value = self.page_u16(side, IPCSYNC);
        if value & ipc::SYNC_IRQ_SEND == 0 {
            return;
        }
        self.set_page_u16(side, IPCSYNC, value & !ipc::SYNC_IRQ_SEND);
        let other = side.other();
        if self.page_u16(other, IPCSYNC) & ipc::SYNC_IRQ_ENABLE != 0 {
            self.raise(other, irq::IPC_SYNC);
        }
    }

    /// `IPCFIFOCNT` as this CPU reads it: the control bits it wrote, plus the FIFO status.
    fn fifo_cnt(&self, side: Side) -> u16 {
        let mut value = self.page_u16(side, IPCFIFOCNT) & ipc::CONTROL;
        let send = self.ipc.len(side.other());
        let recv = self.ipc.len(side);
        if send == 0 {
            value |= ipc::SEND_EMPTY;
        }
        if send == ipc::FIFO_WORDS {
            value |= ipc::SEND_FULL;
        }
        if recv == 0 {
            value |= ipc::RECV_EMPTY;
        }
        if recv == ipc::FIFO_WORDS {
            value |= ipc::RECV_FULL;
        }
        value
    }

    /// After a store to `IPCFIFOCNT`: bit 3 empties this CPU's send FIFO, bit 14 acknowledges the
    /// error. Both are write-only. The FIFO IRQs are edge triggered (GBATEK, *IPCFIFO Notes*):
    /// IF.18 rises with "IPCFIFOCNT.10 AND NOT IPCFIFOCNT.8" and IF.17 with "bit 2 AND bit 0",
    /// so a write that sets the enable while the FIFO is already in that state requests it too,
    /// and so does flushing the send FIFO with its IRQ enabled. `before` is the previous value.
    fn fifo_cnt_written(&mut self, before: u16) {
        let side = self.side;
        let value = self.page_u16(side, IPCFIFOCNT);
        let recv_was_empty = self.ipc.is_empty(side);
        let send_was_empty = self.ipc.is_empty(side.other());
        if value & ipc::SEND_CLEAR != 0 {
            self.ipc.clear(side.other());
        }
        let cleared = value & !(ipc::SEND_CLEAR | ipc::ERROR);
        self.set_page_u16(side, IPCFIFOCNT, cleared);
        let recv_was = before & ipc::RECV_IRQ != 0 && !recv_was_empty;
        let recv_now = cleared & ipc::RECV_IRQ != 0 && !self.ipc.is_empty(side);
        if recv_now && !recv_was {
            self.raise(side, irq::IPC_RECV_NOT_EMPTY);
        }
        let send_was = before & ipc::SEND_IRQ != 0 && send_was_empty;
        let send_now = cleared & ipc::SEND_IRQ != 0 && self.ipc.is_empty(side.other());
        if send_now && !send_was {
            self.raise(side, irq::IPC_SEND_EMPTY);
        }
    }

    /// A word written to `IPCFIFOSEND`: it goes into the other CPU's receive FIFO.
    fn fifo_send(&mut self, word: u32) {
        let side = self.side;
        if self.page_u16(side, IPCFIFOCNT) & ipc::ENABLE == 0 {
            return;
        }
        let to = side.other();
        let was_empty = self.ipc.is_empty(to);
        if !self.ipc.push(to, word) {
            let value = self.page_u16(side, IPCFIFOCNT) | ipc::ERROR;
            self.set_page_u16(side, IPCFIFOCNT, value);
        } else if was_empty && self.page_u16(to, IPCFIFOCNT) & ipc::RECV_IRQ != 0 {
            self.raise(to, irq::IPC_RECV_NOT_EMPTY);
        }
    }

    /// A read of `IPCFIFORECV`.
    fn fifo_recv(&mut self, addr: u32, width: u32) -> u32 {
        let side = self.side;
        let enabled = self.page_u16(side, IPCFIFOCNT) & ipc::ENABLE != 0;
        let send_was_empty = self.ipc.is_empty(side.other());
        let word = if enabled {
            match self.ipc.pop(side) {
                Some(word) => word,
                None => {
                    let value = self.page_u16(side, IPCFIFOCNT) | ipc::ERROR;
                    self.set_page_u16(side, IPCFIFOCNT, value);
                    self.ipc.last(side)
                }
            }
        } else {
            // "With the enable bit clear, reading returns the oldest word without removing it."
            let word = self.ipc.peek(side);
            if word.is_none() {
                let value = self.page_u16(side, IPCFIFOCNT) | ipc::ERROR;
                self.set_page_u16(side, IPCFIFOCNT, value);
            }
            word.unwrap_or_else(|| self.ipc.last(side))
        };
        if enabled && !send_was_empty {
            // The last word left the other CPU's send FIFO: if its IRQ is enabled, its `IF` bit 17
            // goes up (an empty read is not a new empty edge).
            let from = side.other();
            if self.ipc.is_empty(from) && self.page_u16(from, IPCFIFOCNT) & ipc::SEND_IRQ != 0 {
                self.raise(from, irq::IPC_SEND_EMPTY);
            }
        }
        let mask = if width >= 4 {
            u32::MAX
        } else {
            (1 << (8 * width)) - 1
        };
        (word >> (8 * (addr & 3))) & mask
    }

    /// The request bits asking for attention: `IE & IF`.
    pub fn irq_mask(&self, side: Side) -> u32 {
        self.page_u32(side, IE) & self.page_u32(side, IF)
    }

    /// True when an interrupt is asserted on `side`, whether or not the core will take it.
    pub fn irq_requested(&self, side: Side) -> bool {
        self.irq_mask(side) != 0
    }

    /// True when `side`'s interrupt line is up and would be taken.
    pub fn irq_pending(&self, side: Side) -> bool {
        self.page_u16(side, IME) & 1 != 0 && self.irq_requested(side)
    }

    /// Raise request bits on one CPU, as a peripheral does.
    pub fn raise(&mut self, side: Side, bits: u32) {
        let value = self.page_u32(side, IF) | bits;
        self.set_page_u32(side, IF, value);
    }

    /// The set request bits, for a test or the debug panel.
    pub fn irq_flags(&self, side: Side) -> u32 {
        self.page_u32(side, IF)
    }

    /// Advance one CPU's timers by `cpu_cycles` of its own clock, and the cartridge's word-ready
    /// timer with it: a word landing at `$04100010` is what starts the card's DMA channel.
    pub fn tick(&mut self, side: Side, cpu_cycles: u32) {
        if cpu_cycles == 0 {
            // Nothing to count: every part below is an accumulator, so a zero tick is a no-op.
            // A step whose ARM7 target rounded to nothing otherwise paid for this call.
            return;
        }
        // Both CPUs' timers count at the ARM7's 33.513982 MHz, so the ARM9's 67 MHz cycles are
        // halved (GBATEK, *DS Timers*); the odd half is carried to the next tick, never dropped.
        let ticks = match side {
            Side::Arm9 => {
                self.cycles += u64::from(cpu_cycles);
                // The sound unit counts at the same 33.513982 MHz, so it takes the same halved
                // clock: a one-cycle store would otherwise lose half its time and the unit would
                // run almost a third slow.
                let total = cpu_cycles + self.half_odd;
                self.half_odd = total & 1;
                let half = total / 2;
                // One add per instruction; the mix runs only when a sample is due (every 512
                // clocks), which keeps the whole sound unit off the per-instruction path.
                self.spu.add(half);
                if self.spu.due() {
                    self.with_sound(|spu, mem| spu.mix(mem));
                }
                half
            }
            Side::Arm7 => cpu_cycles,
        };
        let flags = self.timers[side.index()].tick(ticks);
        if flags != 0 {
            self.raise(side, flags);
        }
        // With `RCNT` armed, poll the RTC's alarm comparison and SI line so a host-clock minute
        // boundary reaches IF between RTC register reads. The poll reads the host clock, so it is
        // throttled to once per `RTC_POLL_CYCLES` (~1/64 s) of ARM7 time rather than every tick;
        // command writes, status reads and RCNT stores still poll immediately. Disarming resets
        // the accumulator so the next arming starts a fresh interval.
        if side == Side::Arm7 {
            if self.rtc.si_irq_enabled() {
                self.rtc_poll_cycles = self.rtc_poll_cycles.saturating_add(cpu_cycles);
                if self.rtc_poll_cycles >= RTC_POLL_CYCLES {
                    self.rtc_poll_cycles %= RTC_POLL_CYCLES;
                    self.rtc.poll();
                    self.service_rtc_irq();
                }
            } else {
                self.rtc_poll_cycles = 0;
            }
        }
        let requests = self.cart.tick(side.index(), cpu_cycles);
        self.apply(side, requests);
    }

    /// Carry out what a device asked for: raise its interrupt bits and start the DMA channels
    /// whose start timing names it.
    fn apply(&mut self, side: Side, requests: crate::cart::Requests) {
        if requests.irq != 0 {
            self.raise(side, requests.irq);
        }
        if requests.dma {
            self.trigger_dma(side, crate::cart::Cart::dma_mode(side.index()));
        }
    }

    /// `$04100010`, the cartridge's data port: one read takes the next word of the block, so a
    /// narrower read shifts out a slice of that same word.
    fn read_rom_data(&mut self, addr: u32, width: u32) -> u32 {
        let (word, requests) = self.cart.read_data_in(self.side.index());
        self.apply(self.side, requests);
        let shift = 8 * (addr - cart::ROMDATAIN);
        let mask = if width >= 4 {
            u32::MAX
        } else {
            (1u32 << (8 * width)) - 1
        };
        (word >> shift) & mask
    }

    /// How many ARM9 clock cycles have run, for the debug clock port.
    pub fn cycles(&self) -> u64 {
        self.cycles
    }

    /// Start every enabled channel of `side` whose start timing is `mode`. A trigger that arrives
    /// while the bus is frozen on a full geometry FIFO is held for [`Bus::flush_deferred_dma`].
    pub fn trigger_dma(&mut self, side: Side, mode: u32) {
        if self.gxfifo_stalled() {
            if let Some(slot) = self.deferred_dma[side.index()].get_mut(mode as usize) {
                *slot = true;
            }
            return;
        }
        for channel in 0..dma::CHANNELS {
            let cnt = self.page_u32(side, dma::BASE + channel * dma::STRIDE + dma::CNT);
            if dma::enabled(cnt) && dma::mode(cnt) == mode {
                self.run_dma(side, channel);
            }
        }
    }

    /// After a store to a `DMAnCNT`: a channel whose enable bit just rose reloads its walking state
    /// from the registers, an immediate one transfers at once, and a geometry-FIFO one moves while
    /// the FIFO shows its request. "The enabled bit is cleared after only one transfer", so a
    /// second store to an enabled channel of any other timing does nothing.
    fn dma_start(&mut self, channel: usize, before: u32, after: u32) {
        let side = self.side;
        let rising = !dma::enabled(before) && dma::enabled(after);
        if rising {
            let (src_mask, dst_mask, count_mask) = dma::masks(side, channel);
            let base = dma::BASE + channel * dma::STRIDE;
            self.dma[side.index()].ch[channel] = dma::Channel {
                src: self.page_u32(side, base) & src_mask,
                dst: self.page_u32(side, base + 4) & dst_mask,
                remaining: after & count_mask,
            };
        }
        if !dma::enabled(after) {
            return;
        }
        match dma::mode(after) {
            0 if rising => self.run_dma(side, channel),
            dma::GEOMETRY_MODE if self.gpu.gxfifo_half_full() => self.run_dma(side, channel),
            _ => {}
        }
    }

    /// Walk one channel's transfer as far as its timing lets it: to the end, or for the geometry
    /// FIFO one 112-unit burst while the FIFO still shows its request. A burst that leaves units
    /// behind keeps them in the channel with the enable bit set; the next request resumes there.
    fn run_dma(&mut self, side: Side, channel: usize) {
        if self.dma_active {
            return;
        }
        self.dma_active = true;
        let saved = self.side;
        self.side = side;

        let base = dma::BASE + channel * dma::STRIDE;
        let (_, dst_mask, count_mask) = dma::masks(side, channel);
        loop {
            let cnt = self.page_u32(side, base + dma::CNT);
            let unit = dma::unit(cnt);
            let mode = dma::mode(cnt);
            let mut state = self.dma[side.index()].ch[channel];
            if state.remaining == 0 {
                // A zero word count means the field's maximum.
                state.remaining = count_mask + 1;
            }

            let burst = if mode == dma::GEOMETRY_MODE {
                state.remaining.min(dma::GEOMETRY_BURST)
            } else {
                state.remaining
            };
            let mut moved = 0;
            for _ in 0..burst {
                let value = match unit {
                    4 => self.read32(state.src),
                    _ => u32::from(self.read16(state.src)),
                };
                // GBATEK, *DS 3D Geometry Commands*, "GXFIFO Access via DMA": the 112-word burst
                // pauses while the FIFO is full. Stop before the word that does not fit; the
                // channel keeps its place and resumes when the engine removes entries.
                if unit == 4 && side == Side::Arm9 && state.dst >> 24 == 0x04 {
                    let offset = (state.dst & IO_MASK) as usize;
                    if let Some(needed) = self.gpu.geometry_entries(offset, value)
                        && !self.gpu.geometry_has_room(needed)
                    {
                        break;
                    }
                }
                match unit {
                    4 => self.write32(state.dst, value),
                    _ => self.write16(state.dst, value as u16),
                }
                state.src = match dma::source_control(cnt) {
                    1 => state.src.wrapping_sub(unit),
                    2 => state.src,
                    _ => state.src.wrapping_add(unit),
                };
                state.dst = match dma::dest_control(cnt) {
                    1 => state.dst.wrapping_sub(unit),
                    2 => state.dst,
                    _ => state.dst.wrapping_add(unit),
                };
                moved += 1;
            }
            state.remaining -= moved;
            if moved < burst {
                self.dma[side.index()].ch[channel] = state;
                self.dma_blocked = Some((side, channel));
                self.side = saved;
                self.dma_active = false;
                return;
            }

            if state.remaining > 0 {
                // Only a geometry-FIFO channel stops part way. The rest waits for the next
                // request; while the FIFO still has room that request is already up.
                self.dma[side.index()].ch[channel] = state;
                if self.gpu.gxfifo_half_full() {
                    continue;
                }
                self.side = saved;
                self.dma_active = false;
                return;
            }

            if dma::repeat(cnt) && mode != 0 {
                // Reload for the next trigger, and the destination when its control says to.
                state.remaining = cnt & count_mask;
                if dma::dest_control(cnt) == 3 {
                    state.dst = self.page_u32(side, base + 4) & dst_mask;
                }
                self.dma[side.index()].ch[channel] = state;
                if mode == dma::GEOMETRY_MODE && state.remaining != 0 && self.gpu.gxfifo_half_full()
                {
                    continue;
                }
            } else {
                self.dma[side.index()].ch[channel] = state;
                // The enable bit clears itself when the transfer ends.
                self.set_page_u32(side, base + dma::CNT, cnt & !dma::ENABLE);
            }
            if dma::irq(cnt) {
                self.raise(side, irq::DMA0 << channel);
            }
            break;
        }

        self.side = saved;
        self.dma_active = false;
    }

    /// The text the debug ports and the message opcode produced since the last call.
    pub fn take_debug_text(&mut self) -> Option<String> {
        self.text.take()
    }

    /// The message opcode: `mov r12,r12` followed by a branch over a `'dd'` block of ASCII. The
    /// fetch notices the marker (one compare on the word it already read) and calls this with the
    /// address of the branch: no second read of the instruction.
    fn message(&mut self, message_at: u32) {
        if let Some(text) = debug_text::message(|at| self.read16(at), message_at) {
            self.text.push_str(&text);
        }
    }

    /// A read that changes nothing: plain memory only, never a register with a side effect.
    pub fn peek8(&self, addr: u32) -> Option<u8> {
        match region(addr) {
            Region::MainRam => Some(self.ram[self.ram_index(addr)]),
            Region::Wram => Some(match self.wram_target(addr) {
                Wram::Shared(index) => self.shared[index],
                Wram::Wram7(index) => self.wram7[index],
                Wram::None => 0,
            }),
            Region::Io => {
                if self.wifi_window(addr) {
                    return wifi_ram_index(addr).map(|index| self.wifi[index]);
                }
                None
            }
            Region::Palette => Some(self.gpu.palette_read(addr - 0x0500_0000, 1) as u8),
            Region::Vram => {
                if self.side == Side::Arm9 {
                    return Some(self.gpu.vram.read8(addr, false));
                }
                if addr < 0x0604_0000 {
                    return Some(self.gpu.vram.read8(addr, true));
                }
                None
            }
            Region::Oam => Some(self.gpu.oam_read(addr - 0x0700_0000, 1) as u8),
            Region::Other => None,
        }
    }

    /// The device state that lives outside the I/O page's plain storage, in a fixed block: the
    /// `WRAMCNT` mapping, the two pages' register ranges, the timers, the DMA channels' walking
    /// state and the IPC FIFOs. `DEVICE_BLOCK_LEN` bytes, zero-padded past what is used.
    pub fn save_devices(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.push(self.wramcnt());
        for side in Side::BOTH {
            let page = self.page(side);
            for range in SAVED_RANGES {
                out.extend_from_slice(&page[range.0..range.0 + range.1]);
            }
            for timer in &self.timers[side.index()].t {
                out.extend_from_slice(&timer.reload.to_le_bytes());
                out.extend_from_slice(&timer.counter.to_le_bytes());
                out.extend_from_slice(&timer.control.to_le_bytes());
                out.extend_from_slice(&timer.sub.to_le_bytes());
            }
            for channel in &self.dma[side.index()].ch {
                out.extend_from_slice(&channel.src.to_le_bytes());
                out.extend_from_slice(&channel.dst.to_le_bytes());
                out.extend_from_slice(&channel.remaining.to_le_bytes());
            }
        }
        self.ipc.save(out);
        out.extend_from_slice(&self.cycles.to_le_bytes());
        out.push(self.halt_request as u8);
        out.resize(start + DEVICE_BLOCK_LEN, 0);
    }

    /// Clears the carried odd half-cycle after a state load: it is not part of the state layout,
    /// so a loaded machine starts at zero instead of inheriting the previous one's skew.
    pub(crate) fn clear_half_odd(&mut self) {
        self.half_odd = 0;
    }

    /// Read back what [`Bus::save_devices`] wrote, returning the cursor past the block.
    pub fn load_devices(&mut self, blob: &[u8], at: usize) -> Option<usize> {
        let start = at;
        let mut at = at;
        let wramcnt = blob[at] & 3;
        at += 1;
        self.page_mut(Side::Arm9)[WRAMCNT] = wramcnt;
        for side in Side::BOTH {
            for range in SAVED_RANGES {
                let src = &blob[at..at + range.1];
                self.page_mut(side)[range.0..range.0 + range.1].copy_from_slice(src);
                at += range.1;
            }
            for index in 0..self.timers[side.index()].t.len() {
                let timer = &mut self.timers[side.index()].t[index];
                timer.reload = u16::from_le_bytes(blob[at..at + 2].try_into().unwrap());
                timer.counter = u16::from_le_bytes(blob[at + 2..at + 4].try_into().unwrap());
                timer.control = u16::from_le_bytes(blob[at + 4..at + 6].try_into().unwrap());
                timer.sub = u32::from_le_bytes(blob[at + 6..at + 10].try_into().unwrap());
                at += 10;
            }
            for channel in &mut self.dma[side.index()].ch {
                channel.src = u32::from_le_bytes(blob[at..at + 4].try_into().unwrap());
                channel.dst = u32::from_le_bytes(blob[at + 4..at + 8].try_into().unwrap());
                channel.remaining = u32::from_le_bytes(blob[at + 8..at + 12].try_into().unwrap());
                at += 12;
            }
        }
        at = self.ipc.load(blob, at)?;
        self.cycles = u64::from_le_bytes(blob[at..at + 8].try_into().unwrap());
        at += 8;
        self.halt_request = blob[at] & 1 != 0;
        // The page held the `VRAMCNT` bytes; the mapping is rebuilt from them, with `WRAMCNT`
        // (at `$04000247`, between G and H) skipped.
        let mut cnt = [0u8; 10];
        cnt.copy_from_slice(&self.page(Side::Arm9)[0x240..0x24A]);
        self.gpu.sync_vram_cnt(&cnt);
        // A paused geometry-DMA burst and deferred timing triggers are transient stall state,
        // not in the saved layout: a loaded machine starts with no paused channel or held
        // trigger, so the previous machine's stall cannot leak into it.
        self.dma_blocked = None;
        self.deferred_dma = [[false; 8]; 2];
        Some(start + DEVICE_BLOCK_LEN)
    }
}

/// The page ranges [`Bus::save_devices`] keeps: `IPCSYNC` to `IPCFIFOSEND`, `IME` to `IF`, the
/// memory-control bytes, a channel's registers and the DMA fill data, then `POSTFLG`/`HALTCNT`.
const SAVED_RANGES: [(usize, usize); 5] = [
    (0x180, 0x10),
    (0x208, 0x10),
    (0x240, 0x0A),
    (0xB0, 0x40),
    (0x300, 0x02),
];

/// How many bytes [`Bus::save_devices`] writes: the spec's "IPC, DMA, timers, IRQ" block.
pub const DEVICE_BLOCK_LEN: usize = 1_088;

impl ArmBus for Bus {
    fn read8(&mut self, addr: u32) -> u8 {
        self.region_read(addr, 1).unwrap_or(0) as u8
    }

    fn read16(&mut self, addr: u32) -> u16 {
        self.region_read(addr, 2).unwrap_or(0) as u16
    }

    fn read32(&mut self, addr: u32) -> u32 {
        self.region_read(addr, 4).unwrap_or(0)
    }

    fn write8(&mut self, addr: u32, value: u8) {
        self.region_write(addr, 1, u32::from(value));
    }

    fn write16(&mut self, addr: u32, value: u16) {
        // GBATEK, *Mis-aligned STR,STRH,STM,LDM,LDRD,STRD,PUSH,POP*: "The mis-aligned low bit(s)
        // are ignored, the memory access goes to a forcibly aligned (rounded-down) memory
        // address". The ARM core hands over the full address so machines with an 8-bit save
        // window (the GBA) can pick its byte lane; every DS region is 16/32-bit, so the mask
        // belongs here.
        self.region_write(addr & !1, 2, u32::from(value));
    }

    fn write32(&mut self, addr: u32, value: u32) {
        // Same forced alignment as `write16`.
        self.region_write(addr & !3, 4, value);
    }

    fn fetch16(&mut self, addr: u32) -> u16 {
        // Instruction fetch: main RAM is nine tenths of it, so it is answered here without the
        // region dispatch (`shortcut: anything outside main RAM falls back to `region_read``).
        let value = if matches!(region(addr), Region::MainRam) {
            let index = self.ram_index(addr);
            let low = self.ram[index];
            let high = self.ram[(index + 1) & (self.ram.len() - 1)];
            u16::from_le_bytes([low, high])
        } else {
            self.region_read(addr, 2).unwrap_or(0) as u16
        };
        // `mov r12,r12`: Thumb's message opcode, which the decoder would execute as a no-op.
        if value == 0x46E4 {
            self.message(addr + 4);
        }
        value
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        let value = if matches!(region(addr), Region::MainRam) {
            let index = self.ram_index(addr);
            let mask = self.ram.len() - 1;
            u32::from_le_bytes([
                self.ram[index],
                self.ram[(index + 1) & mask],
                self.ram[(index + 2) & mask],
                self.ram[(index + 3) & mask],
            ])
        } else {
            self.region_read(addr, 4).unwrap_or(0)
        };
        // `mov r12,r12`: ARM's message opcode, the same instruction as a word.
        if value == 0xE1A0_C00C {
            self.message(addr + 8);
        }
        value
    }

    fn irq_pending(&self) -> bool {
        self.irq_pending(self.side)
    }

    fn irq_requested(&self) -> bool {
        self.irq_requested(self.side)
    }

    fn take_halt_request(&mut self) -> bool {
        std::mem::take(&mut self.halt_request)
    }

    /// Software interrupts: done in Rust ([`crate::bios`]) on a side with no BIOS image. A DSi, or
    /// either DS CPU given its own BIOS image, takes the architectural SVC exception into it.
    fn swi(&mut self, cpu: &mut tendy_arm::Cpu, comment: u32) -> u32 {
        // A DSi, or either DS CPU given its own BIOS image, takes the architectural SVC exception
        // so the loaded BIOS's vector runs (GBATEK *DS Memory Maps*: ARM9 vectors at FFFF0000h,
        // ARM7 at 00000000h). A side without an image keeps the HLE call.
        let real_bios = match self.side {
            Side::Arm9 => self.bios9.is_some(),
            Side::Arm7 => self.bios7.is_some(),
        };
        if self.dsi.is_some() || real_bios {
            let return_address = cpu.r[15];
            cpu.enter_exception(
                tendy_arm::cpu::MODE_SVC,
                tendy_arm::cpu::VECTOR_SWI,
                return_address,
            );
            return 3;
        }
        crate::bios::call(self, cpu, comment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bus whose ARM9 page says `WRAMCNT` is `mapping`.
    fn bus_with_mapping(mapping: u8) -> Bus {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        bus.io_write(0x0400_0000 + WRAMCNT as u32, 1, u32::from(mapping));
        bus
    }

    #[test]
    fn main_ram_answers_in_every_mirror_of_its_window() {
        let mut bus = Bus::new();
        bus.write32(0x0200_1000, 0xDEAD_BEEF);
        assert_eq!(bus.read32(0x0200_1000), 0xDEAD_BEEF);
        for mirror in [0x0240_0000u32, 0x0280_0000, 0x02C0_0000] {
            assert_eq!(
                bus.read32(mirror + 0x1000),
                0xDEAD_BEEF,
                "main RAM is mirrored through its 16 MiB window"
            );
        }
        assert_eq!(
            bus.read32(0x0F00_0000),
            0,
            "past the map: unmapped, reads zero"
        );
    }

    #[test]
    fn the_wide_registers_keep_their_own_bytes() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        bus.write16(0x0400_0210, 0x1234);
        assert_eq!(bus.read16(0x0400_0210), 0x1234);
        bus.write8(0x0400_0211, 0x56);
        assert_eq!(
            bus.read32(0x0400_0210),
            0x0000_5634,
            "a byte store lands in place"
        );
    }

    #[test]
    fn the_arm7s_work_ram_mirrors_and_stops_at_the_shared_window() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm7);
        bus.write32(0x0380_0000, 0x1122_3344);
        assert_eq!(bus.read32(0x0380_0000), 0x1122_3344);
        assert_eq!(
            bus.read32(0x0381_0000),
            0x1122_3344,
            "mirrored every 64 KiB"
        );
        // With mapping 0 the ARM7 has no shared WRAM, so its $03000000 window is that same RAM.
        assert_eq!(bus.read32(0x0300_0000), 0x1122_3344);
    }

    #[test]
    fn the_arm7_wifi_ram_is_ram_and_not_the_io_page() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm7);
        bus.write16(0x0400_0210, 0x1234);
        bus.write16(0x0480_4000, 0xABCD);
        bus.write16(0x0480_4208, 0x5A5A);
        assert_eq!(bus.read16(0x0480_4000), 0xABCD, "Wifi RAM holds its bytes");
        assert_eq!(bus.read16(0x0480_C000), 0xABCD, "WS1 mirrors WS0");
        assert_eq!(bus.read16(0x0480_4208), 0x5A5A);
        assert_eq!(bus.read16(0x0400_0210), 0x1234, "IE is untouched");
        assert_eq!(
            bus.read16(0x0400_0208),
            0,
            "a write to $04804208 must not land on IME"
        );
        assert_eq!(bus.read16(0x0481_0000), 0, "past the window: reads zero");
    }

    #[test]
    fn the_arm7_reads_wide_words_from_its_vram_banks() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        // Bank D handed to the ARM7 (`VRAMCNT_D` = $04000243, mode 2), as the game does before
        // copying its sound driver into $06000000.
        bus.write8(0x0400_0243, 0x82);
        bus.set_side(Side::Arm7);
        bus.write32(0x0600_0000, 0xE92D_4010);
        assert_eq!(bus.read32(0x0600_0000), 0xE92D_4010);
        bus.write16(0x0600_2002, 0xBEEF);
        assert_eq!(bus.read16(0x0600_2002), 0xBEEF);
        assert_eq!(bus.read8(0x0600_2003), 0xBE);
    }

    #[test]
    fn the_shared_window_follows_wramcnt_on_both_cpus() {
        // Mapping 0: the ARM9 has all 32 KiB, the ARM7 has none.
        let mut bus = bus_with_mapping(0);
        bus.set_side(Side::Arm9);
        bus.write32(SHARED_BASE, 0xAABB_CCDD);
        assert_eq!(bus.read32(SHARED_BASE + 0x7FFC), 0, "a different cell");
        assert_eq!(
            bus.read32(SHARED_BASE + SHARED_BYTES as u32),
            0xAABB_CCDD,
            "mirrored"
        );
        bus.set_side(Side::Arm7);
        assert_ne!(
            bus.read32(SHARED_BASE),
            0xAABB_CCDD,
            "the ARM7 cannot see it"
        );

        // Mapping 1: the ARM9 gets the second 16 KiB, the ARM7 the first, and neither sees the
        // other's half.
        let mut bus = bus_with_mapping(1);
        bus.set_side(Side::Arm9);
        bus.write32(SHARED_BASE, 0x9);
        assert_eq!(
            bus.read32(SHARED_BASE + 0x4000),
            0x9,
            "the ARM9's 16 KiB mirrors"
        );
        bus.set_side(Side::Arm7);
        assert_eq!(
            bus.read32(SHARED_BASE),
            0,
            "the ARM7's half is a different 16 KiB"
        );
        bus.write32(SHARED_BASE, 0x8);
        assert_eq!(
            bus.read32(SHARED_BASE + 0x4000),
            0x8,
            "and its own half mirrors"
        );
        bus.set_side(Side::Arm9);
        assert_eq!(
            bus.read32(SHARED_BASE),
            0x9,
            "the ARM9 does not see the ARM7's half"
        );

        // Mapping 3: the ARM7 has all 32 KiB and the ARM9's window is undefined.
        let mut bus = bus_with_mapping(3);
        bus.set_side(Side::Arm9);
        bus.write32(SHARED_BASE, 0x5);
        assert_eq!(bus.read32(SHARED_BASE), 0, "the ARM9 has none of it");
        bus.set_side(Side::Arm7);
        bus.write32(SHARED_BASE + 0x4000, 0x6);
        assert_eq!(
            bus.read32(SHARED_BASE + 0x4000),
            0x6,
            "and the ARM7 has all of it"
        );
    }

    #[test]
    fn a_write_to_if_acknowledges_only_the_bits_it_sets() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        bus.raise(Side::Arm9, irq::VBLANK | irq::TIMER0);
        assert_eq!(bus.irq_flags(Side::Arm9), irq::VBLANK | irq::TIMER0);
        assert!(
            !bus.irq_requested(Side::Arm9),
            "no IE bit selects either request"
        );
        bus.write32(0x0400_0000 + IF as u32, irq::VBLANK);
        assert_eq!(
            bus.irq_flags(Side::Arm9),
            irq::TIMER0,
            "only the written bit went"
        );
        bus.write32(0x0400_0000 + IF as u32, 0);
        assert_eq!(
            bus.irq_flags(Side::Arm9),
            irq::TIMER0,
            "a zero changes nothing"
        );
    }

    #[test]
    fn the_line_needs_ie_if_and_ime() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        bus.raise(Side::Arm9, irq::VBLANK);
        assert!(!bus.irq_pending(Side::Arm9), "IME is clear at power on");
        assert_eq!(
            bus.irq_flags(Side::Arm9),
            irq::VBLANK,
            "the request is stored in IF"
        );
        assert!(!bus.irq_requested(Side::Arm9), "no IE bit selects it yet");
        bus.write32(0x0400_0000 + IE as u32, irq::VBLANK);
        assert!(
            !bus.irq_pending(Side::Arm9),
            "IE without IME does not reach the core"
        );
        assert_eq!(bus.irq_mask(Side::Arm9), irq::VBLANK);
        bus.write16(0x0400_0000 + IME as u32, 1);
        assert!(bus.irq_pending(Side::Arm9));
        bus.raise(Side::Arm9, irq::TIMER0);
        assert!(
            bus.irq_pending(Side::Arm9),
            "an unmasked request does not hide the masked one"
        );
        assert_eq!(
            bus.irq_mask(Side::Arm9),
            irq::VBLANK,
            "IE gates the other bit off"
        );
    }

    #[test]
    fn a_device_block_round_trips() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        bus.io_write(0x0400_0000 + WRAMCNT as u32, 1, 2);
        bus.raise(Side::Arm9, irq::VBLANK);
        bus.raise(Side::Arm7, irq::TIMER0);
        bus.ipc.push(Side::Arm7, 0xFEED_FACE);
        bus.timers[0].t[0].reload = 0x1234;
        bus.timers[0].t[0].counter = 0x5678;
        bus.dma[1].ch[2].src = 0x0200_0000;

        let mut blob = Vec::new();
        bus.save_devices(&mut blob);
        assert_eq!(blob.len(), DEVICE_BLOCK_LEN);

        let mut back = Bus::new();
        assert_eq!(back.load_devices(&blob, 0), Some(DEVICE_BLOCK_LEN));
        assert_eq!(back.wramcnt(), 2);
        assert_eq!(back.irq_flags(Side::Arm9), irq::VBLANK);
        assert_eq!(back.irq_flags(Side::Arm7), irq::TIMER0);
        assert_eq!(back.ipc.pop(Side::Arm7), Some(0xFEED_FACE));
        assert_eq!(back.timers[0].t[0].reload, 0x1234);
        assert_eq!(back.timers[0].t[0].counter, 0x5678);
        assert_eq!(back.dma[1].ch[2].src, 0x0200_0000);
    }

    #[test]
    fn a_pages_bytes_read_back_except_where_the_hardware_computes_them() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        bus.write8(0x0400_0208, 1); // IME
        assert_eq!(bus.read8(0x0400_0208), 1);
        // The timer's counter register reads the counter, not the reload a store sets.
        bus.write16(0x0400_0100, 0x1111);
        assert_eq!(
            bus.read16(0x0400_0100),
            0,
            "stopped: the counter is still zero"
        );
    }

    #[test]
    fn the_top_byte_picks_the_same_block_as_the_old_range_chain() {
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);

        // Main RAM's 4 MiB mirror at both ends of its 16 MiB window.
        bus.write32(0x0200_0000, 0x1122_3344);
        assert_eq!(bus.read32(0x0240_0000), 0x1122_3344);
        bus.write32(0x023F_FFFC, 0x5566_7788);
        assert_eq!(bus.read32(0x02FF_FFFC), 0x5566_7788);

        // Shared RAM on the ARM9: the window covers all of `$03xxxxxx`, including past
        // `$03800000`, where the ARM7's private work RAM begins.
        bus.write32(0x0300_7FFC, 0xCAFE_F00D);
        assert_eq!(bus.read32(0x037F_FFFC), 0xCAFE_F00D);
        assert_eq!(bus.read32(0x0380_7FFC), 0xCAFE_F00D);

        // With WRAMCNT = 0 the ARM7's shared window mirrors its own 64 KiB of work RAM.
        bus.io_write(0x0400_0000 + WRAMCNT as u32, 1, 0);
        bus.set_side(Side::Arm7);
        bus.write32(0x0380_FFFC, 0x0102_0304);
        assert_eq!(bus.read32(0x0381_FFFC), 0x0102_0304);
        assert_eq!(bus.read32(0x037F_FFFC), 0x0102_0304);

        // I/O, palette and OAM each start at their own top byte.
        bus.set_side(Side::Arm9);
        bus.write32(0x0400_0000, 0x0001_0000);
        assert_eq!(bus.gpu().two_d[0].disp_cnt(), 0x0001_0000);
        bus.write16(0x0500_07FC, 0x1234);
        assert_eq!(bus.read16(0x0500_07FC), 0x1234);
        bus.write16(0x0700_07FC, 0x5678);
        assert_eq!(bus.read16(0x0700_07FC), 0x5678);
    }

    /// The shared classifier pins each GBATEK *DS Memory Maps* block at both edges, and the
    /// helper masks it hands out are the ones the read, write, fetch and peek paths all use.
    #[test]
    fn the_region_classifier_and_masks_pin_the_memory_map_boundaries() {
        assert_eq!(region(0x01FF_FFFF), Region::Other);
        assert_eq!(region(0x0200_0000), Region::MainRam);
        assert_eq!(region(0x02FF_FFFF), Region::MainRam);
        assert_eq!(region(0x0300_0000), Region::Wram);
        assert_eq!(region(0x03FF_FFFF), Region::Wram);
        assert_eq!(region(0x0400_0000), Region::Io);
        assert_eq!(region(0x04FF_FFFF), Region::Io);
        assert_eq!(region(0x0500_0000), Region::Palette);
        assert_eq!(region(0x05FF_FFFF), Region::Palette);
        assert_eq!(region(0x0600_0000), Region::Vram);
        assert_eq!(region(0x06FF_FFFF), Region::Vram);
        assert_eq!(region(0x0700_0000), Region::Oam);
        assert_eq!(region(0x07FF_FFFF), Region::Oam);
        assert_eq!(region(0x0800_0000), Region::Other);
        assert_eq!(region(0x0C00_0000), Region::Other);
        assert_eq!(region(0xFFFF_0000), Region::Other);

        // Main RAM: the index mask is the RAM length, so the 4 MiB answers four times in the
        // 16 MiB block (GBATEK, *DS Memory Maps*: main memory 4 MB, mirrored).
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        assert_eq!(bus.ram_index(0x0200_0000), 0);
        assert_eq!(bus.ram_index(0x0240_0000), 0);
        assert_eq!(bus.ram_index(0x02FF_FFFF), MAIN_RAM_BYTES - 1);
        assert_eq!(bus.ram_index(0x02FF_FFFC), MAIN_RAM_BYTES - 4);

        // Fetch and read agree on every side of the main-RAM window edge.
        bus.write32(0x02FF_FFFC, 0xAABB_CCDD);
        assert_eq!(bus.fetch32(0x02FF_FFFC), 0xAABB_CCDD);
        assert_eq!(bus.fetch32(0x0200_0004), bus.read32(0x0200_0004));
        assert_eq!(bus.fetch16(0x02FF_FFFE), 0xAABB);
        // Shared WRAM at `$03000000` is one byte past the main-RAM block; the fetch falls back
        // to the region read rather than wrapping into RAM.
        bus.write32(0x0300_0000, 0x1234_5678);
        assert_eq!(bus.fetch32(0x0300_0000), 0x1234_5678);
        assert_ne!(bus.fetch32(0x0300_0000), bus.read32(0x0200_0000));

        // The WRAM target masks: shared halves are 16 KiB halves of 32 KiB, and the ARM7's own
        // 64 KiB mirrors every 64 KiB (GBATEK, *DS Memory Maps* / *DS Shared WRAM*).
        let mut arm7 = bus_with_mapping(1);
        arm7.set_side(Side::Arm7);
        arm7.write32(0x0380_1234, 0x5566_7788);
        assert_eq!(arm7.fetch32(0x0381_1234), 0x5566_7788, "WRAM7 mirrors");
        assert_eq!(arm7.peek8(0x0380_1234), Some(0x88));
        arm7.write32(0x0300_1000, 0xCAFE_BABE);
        assert_eq!(
            arm7.fetch32(0x0300_5000),
            0xCAFE_BABE,
            "the ARM7's 16 KiB shared half mirrors"
        );
        assert_eq!(arm7.peek8(0x0300_1000), Some(0xBE));
        assert_eq!(
            arm7.peek8(0x0400_0000),
            None,
            "peek does not read the I/O page"
        );
    }

    #[test]
    fn misaligned_wide_stores_force_align() {
        // GBATEK, *Mis-aligned STR,STRH,STM,LDM,LDRD,STRD,PUSH,POP (forced align)*: "The
        // mis-aligned low bit(s) are ignored, the memory access goes to a forcibly aligned
        // (rounded-down) memory address".
        let mut bus = Bus::new();
        bus.set_side(Side::Arm9);
        for offset in 1..=3 {
            bus.write32(0x0200_0010, 0x1111_1111);
            bus.write32(0x0200_0014, 0x2222_2222);
            bus.write32(0x0200_0010 + offset, 0xAABB_CCDD);
            assert_eq!(
                bus.read32(0x0200_0010),
                0xAABB_CCDD,
                "write32 at +{offset} lands on the aligned word"
            );
            assert_eq!(
                bus.read32(0x0200_0014),
                0x2222_2222,
                "the next word is untouched"
            );
        }

        bus.write16(0x0200_0020, 0x1111);
        bus.write16(0x0200_0022, 0x2222);
        bus.write16(0x0200_0021, 0x3344);
        assert_eq!(
            bus.read16(0x0200_0020),
            0x3344,
            "write16 at +1 lands on the aligned halfword"
        );
        assert_eq!(
            bus.read16(0x0200_0022),
            0x2222,
            "the next halfword is untouched"
        );

        // Palette RAM is a 16-bit region as well; the same alignment applies there.
        bus.write32(0x0500_0000, 0x1111_1111);
        bus.write32(0x0500_0001, 0xAABB_CCDD);
        assert_eq!(bus.read32(0x0500_0000), 0xAABB_CCDD);
    }
}
