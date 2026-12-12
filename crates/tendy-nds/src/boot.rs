//! Direct boot (`05-ds.md` §4.1) and the machine that runs after it.
//!
//! The boot has no BIOS and no firmware to run: [`Nds::new`] parses the cartridge header, copies
//! both segments to the RAM address the header names, writes the header itself to `$027FFE00`,
//! sets the ARM9 and ARM7 entry points and hands back a machine whose ARM9 runs first.
//!
//! The memory the skeleton answers is main RAM: 4 MiB at `$02000000`, mirrored four times through
//! `$02FFFFFF`. Everything else, and both CPUs' I/O, waits for the memory map (S3). A frame is 263
//! scanlines of 4,260 ARM9 cycles and 2,130 ARM7 cycles, 59.8261 Hz; there is no video yet, so
//! `frame()` is a black 256x384 picture.
//!
//! The state container is the fixed part's first blocks in the spec's order: the mode byte and the
//! core-version byte, the frame count, main RAM, the two TCMs, and one 1,024-byte block per CPU.
//! Later slices insert their blocks in spec order and bump [`STATE_VERSION`].

use tendy_arm::cp15::{DTCM_BYTES, ITCM_BYTES};
use tendy_arm::{Bus as ArmBus, Cpu};
use tendy_core::state::CoreStateError;
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, DebugCpu, DebugReg, DebugView, Frame, Machine,
    StateRefusal, SystemKind, fnv1a64,
};

use crate::header::{HEADER_LEN, Header};

/// Main RAM's base.
pub const MAIN_RAM_BASE: u32 = 0x0200_0000;
/// Main RAM's size: 4 MiB, mirrored every 4 MiB up to `$02FFFFFF`.
pub const MAIN_RAM_BYTES: usize = 4 * 1024 * 1024;
/// The window main RAM is mirrored across, so `$027FFE00` and `$023FFE00` are the same bytes.
pub const MAIN_RAM_WINDOW: u32 = 0x0100_0000;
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

/// The first byte of a state blob is the mode it was saved in: `ds` (S11 adds `dsi`).
const STATE_MODE_DS: u8 = 0;
/// The second byte is this layout's version. The blocks are the spec's order; later slices append.
pub const STATE_VERSION: u8 = 1;
/// One CPU's registers, zero-padded to the spec's block size.
const CPU_BLOCK_LEN: usize = 1_024;
/// The two TCM arrays, instruction then data.
const TCM_LEN: usize = ITCM_BYTES + DTCM_BYTES;
/// The whole blob: mode, version, frames, RAM, TCMs, both CPU blocks.
pub const STATE_LEN: usize = 2 + 8 + MAIN_RAM_BYTES + TCM_LEN + 2 * CPU_BLOCK_LEN;

/// The memory behind both CPUs. Only main RAM answers in the skeleton; an unclaimed address reads
/// zero and ignores writes until the memory map names it.
pub struct Bus {
    ram: Box<[u8]>,
}

impl Bus {
    /// The index of a main-RAM address, wrapping through the four mirrors.
    fn index(addr: u32) -> Option<usize> {
        if (MAIN_RAM_BASE..MAIN_RAM_BASE + MAIN_RAM_WINDOW).contains(&addr) {
            Some(((addr - MAIN_RAM_BASE) as usize) & (MAIN_RAM_BYTES - 1))
        } else {
            None
        }
    }
}

impl ArmBus for Bus {
    fn read8(&mut self, addr: u32) -> u8 {
        Self::index(addr).map_or(0, |index| self.ram[index])
    }

    fn read16(&mut self, addr: u32) -> u16 {
        u16::from_le_bytes([self.read8(addr), self.read8(addr.wrapping_add(1))])
    }

    fn read32(&mut self, addr: u32) -> u32 {
        u32::from_le_bytes([
            self.read8(addr),
            self.read8(addr.wrapping_add(1)),
            self.read8(addr.wrapping_add(2)),
            self.read8(addr.wrapping_add(3)),
        ])
    }

    fn write8(&mut self, addr: u32, value: u8) {
        if let Some(index) = Self::index(addr) {
            self.ram[index] = value;
        }
    }

    fn write16(&mut self, addr: u32, value: u16) {
        let bytes = value.to_le_bytes();
        self.write8(addr, bytes[0]);
        self.write8(addr.wrapping_add(1), bytes[1]);
    }

    fn write32(&mut self, addr: u32, value: u32) {
        let bytes = value.to_le_bytes();
        for (offset, byte) in bytes.into_iter().enumerate() {
            self.write8(addr.wrapping_add(offset as u32), byte);
        }
    }

    fn fetch16(&mut self, addr: u32) -> u16 {
        self.read16(addr)
    }

    fn fetch32(&mut self, addr: u32) -> u32 {
        self.read32(addr)
    }

    fn irq_pending(&self) -> bool {
        false
    }

    fn irq_requested(&self) -> bool {
        false
    }
}

/// A direct-booted Nintendo DS.
pub struct Nds {
    /// The cartridge, kept whole for the reset button and the cartridge interface (S4).
    image: Vec<u8>,
    header: Header,
    bus: Bus,
    cpu9: Cpu,
    cpu7: Cpu,
    pixels: Vec<u8>,
    frames: u64,
    sample_rate: u32,
}

impl Nds {
    /// Boot the cartridge directly: no BIOS, no firmware, both segments where the header says.
    pub fn new(image: Vec<u8>) -> Result<Nds, String> {
        let header = Header::parse(&image).map_err(|why| why.to_string())?;

        let mut ram = vec![0u8; MAIN_RAM_BYTES].into_boxed_slice();
        for segment in [header.arm9(), header.arm7()] {
            let at = ram_offset(segment.ram_address, segment.size)
                .ok_or_else(|| "the DS header names a segment outside main RAM".to_owned())?;
            let rom = segment.rom_offset as usize;
            let size = segment.size as usize;
            ram[at..at + size].copy_from_slice(&image[rom..rom + size]);
        }

        let at = ram_offset(LOADED_HEADER, HEADER_LEN as u32)
            .expect("512 bytes at the top of the first RAM mirror fit in main RAM");
        ram[at..at + HEADER_LEN].copy_from_slice(header.bytes());

        let mut cpu9 = Cpu::arm946e();
        cpu9.r[15] = header.arm9().entry & !1;
        cpu9.set_thumb(header.arm9().entry & 1 != 0);
        let mut cpu7 = Cpu::new();
        cpu7.r[15] = header.arm7().entry & !1;
        cpu7.set_thumb(header.arm7().entry & 1 != 0);

        let mut pixels = vec![0u8; (SCREEN_WIDTH * SCREEN_HEIGHT * 4) as usize];
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 0xFF;
        }

        Ok(Nds {
            image,
            header,
            bus: Bus { ram },
            cpu9,
            cpu7,
            pixels,
            frames: 0,
            sample_rate: 48_000,
        })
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
        &self.bus.ram
    }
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
            crc32: tendy_core::crc32(&self.image),
        }
    }

    fn cart_storage(&self) -> String {
        "DS card".to_owned()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::NONE.with(Capability::Debugger)
    }

    fn run_frame(&mut self) -> u32 {
        // One scanline at a time, ARM9 then ARM7, so a handshake inside a line is possible once
        // IPC lands (S3). Neither CPU has an I/O map to stall on yet.
        let mut arm9 = 0;
        for _ in 0..LINES_PER_FRAME {
            let mut arm9_line = 0;
            while arm9_line < ARM9_CYCLES_PER_LINE {
                arm9_line += self.cpu9.step(&mut self.bus);
            }
            arm9 += arm9_line;
            let mut arm7_line = 0;
            while arm7_line < ARM7_CYCLES_PER_LINE {
                arm7_line += self.cpu7.step(&mut self.bus);
            }
        }
        self.frames += 1;
        arm9
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn frame_rate(&self) -> f64 {
        FRAME_RATE
    }

    fn reset(&mut self) {
        *self = Nds::new(std::mem::take(&mut self.image))
            .expect("the machine was booted from this image");
    }

    fn frame(&mut self) -> Frame<'_> {
        Frame::new(SCREEN_WIDTH, SCREEN_HEIGHT, &self.pixels)
    }

    fn frame_checksum(&self) -> u64 {
        fnv1a64(&self.pixels)
    }

    fn set_sample_rate(&mut self, hz: u32) {
        self.sample_rate = hz;
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn drain_audio(&mut self, _out: &mut [f32]) -> usize {
        0
    }

    fn channel_names(&self) -> &'static [&'static str] {
        &[]
    }

    fn set_channel_mask(&mut self, _mask: u32) {}

    fn set_buttons(&mut self, _buttons: Buttons) {}

    fn battery_body(&self) -> Option<Vec<u8>> {
        None
    }

    fn load_battery_body(&mut self, _bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(false)
    }

    fn save_state(&mut self) -> Vec<u8> {
        let mut blob = Vec::with_capacity(STATE_LEN);
        blob.push(STATE_MODE_DS);
        blob.push(STATE_VERSION);
        blob.extend_from_slice(&self.frames.to_le_bytes());
        blob.extend_from_slice(&self.bus.ram);
        let cp15 = self
            .cpu9
            .cp15
            .as_ref()
            .expect("the ARM9 has CP15 and both TCMs");
        blob.extend_from_slice(&cp15.itcm);
        blob.extend_from_slice(&cp15.dtcm);
        let mut block = [0u8; CPU_BLOCK_LEN];
        encode_cpu(&self.cpu9, &mut block);
        blob.extend_from_slice(&block);
        block.fill(0);
        encode_cpu(&self.cpu7, &mut block);
        blob.extend_from_slice(&block);
        debug_assert_eq!(blob.len(), STATE_LEN);
        blob
    }

    fn load_state(&mut self, blob: &[u8]) -> Result<(), StateRefusal> {
        if blob.len() != STATE_LEN {
            return Err(CoreStateError::LengthMismatch {
                expected: STATE_LEN,
                found: blob.len(),
            }
            .into());
        }
        if blob[0] != STATE_MODE_DS {
            return Err(StateRefusal::Core(
                "this save state is from DSi mode; TendyEmu is running DS mode".to_owned(),
            ));
        }
        if blob[1] != STATE_VERSION {
            return Err(CoreStateError::BadVersion {
                found: u16::from(blob[1]),
                expected: u16::from(STATE_VERSION),
                system: SystemKind::Nds,
            }
            .into());
        }

        let mut at = 2;
        let frames = u64::from_le_bytes(blob[at..at + 8].try_into().unwrap());
        at += 8;
        let ram = &blob[at..at + MAIN_RAM_BYTES];
        at += MAIN_RAM_BYTES;
        let itcm = &blob[at..at + ITCM_BYTES];
        at += ITCM_BYTES;
        let dtcm = &blob[at..at + DTCM_BYTES];
        at += DTCM_BYTES;
        let mut cpu9 = decode_cpu::arm9(&blob[at..at + CPU_BLOCK_LEN])?;
        at += CPU_BLOCK_LEN;
        let cpu7 = decode_cpu::arm7(&blob[at..at + CPU_BLOCK_LEN])?;

        let cp15 = cpu9.cp15.as_mut().expect("the ARM9 has CP15 and both TCMs");
        cp15.itcm.copy_from_slice(itcm);
        cp15.dtcm.copy_from_slice(dtcm);
        self.frames = frames;
        self.bus.ram.copy_from_slice(ram);
        self.cpu9 = cpu9;
        self.cpu7 = cpu7;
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
        Bus::index(addr).map(|index| self.bus.ram[index])
    }

    fn debug_views(&mut self) -> Vec<DebugView<'_>> {
        let mut views = vec![DebugView {
            name: "Main RAM",
            bytes: &self.bus.ram,
        }];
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
        // The skeleton has no cycle clock to close a frame with; S3's memory map adds it.
        false
    }

    fn debug_text(&mut self) -> Option<String> {
        None
    }
}

/// The arithmetic names the debugger header prints for `R0-R12`.
const REG_NAMES: [&str; 13] = [
    "R0", "R1", "R2", "R3", "R4", "R5", "R6", "R7", "R8", "R9", "R10", "R11", "R12",
];

/// The byte index in main RAM that `addr` names, for a segment of `len` bytes entirely inside one
/// mirror.
fn ram_offset(addr: u32, len: u32) -> Option<usize> {
    let end = addr.checked_add(len)?;
    if addr < MAIN_RAM_BASE || end > MAIN_RAM_BASE + MAIN_RAM_WINDOW {
        return None;
    }
    let offset = (addr - MAIN_RAM_BASE) as usize & (MAIN_RAM_BYTES - 1);
    (offset + len as usize <= MAIN_RAM_BYTES).then_some(offset)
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
        for value in [
            cp15.control,
            cp15.ttbr,
            cp15.dacr,
            cp15.fault_status,
            cp15.fault_address,
            cp15.pid,
            cp15.dtcm_base,
            cp15.itcm_base,
        ] {
            writer.u32(value);
        }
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
        cp15.ttbr = reader.u32();
        cp15.dacr = reader.u32();
        cp15.fault_status = reader.u32();
        cp15.fault_address = reader.u32();
        cp15.pid = reader.u32();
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
