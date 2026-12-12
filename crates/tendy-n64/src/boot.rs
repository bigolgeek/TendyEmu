//! N64 PIF / IPL3 boot path (`02-nintendo-64.md` §3; n64brew, "IPL3" and "PIF-NUS").

use crate::bus::{Bus, N64Bus};
use crate::cart::Cartridge;
use crate::cic::Cic;
use crate::cpu::Cpu;
use crate::dd::ipl::IplRom;
use crate::cpu::cop0::{DEFAULT_CONFIG, DEFAULT_STATUS, VR4300_PRID};
use crate::pi::DomainTiming;

/// Physical address of SP DMEM where PIF copies the first 4 KiB of the cartridge.
pub const SP_DMEM_PADDR: u32 = 0x0400_0000;

/// Virtual entry point where PIF transfers control to IPL3 (`0xA400_0040` in KSEG1).
pub const IPL3_ENTRY_VADDR: u64 = 0xFFFF_FFFF_A400_0040;

/// Size of the header + IPL3 block copied from cartridge `$0000..$1000` into SP DMEM.
pub const IPL3_BLOCK_BYTES: usize = 0x1000;

/// Cartridge offset where IPL2 begins reading IPL3 into SP DMEM; `$0000..$0040` is the header.
pub const IPL2_READ_START: usize = 0x40;

/// Bytes IPL2 reads from cartridge `$0040..$1000` into SP DMEM, one 32-bit word at a time.
pub const IPL2_READ_BYTES: usize = IPL3_BLOCK_BYTES - IPL2_READ_START;

/// Maximum payload size copied by IPL3 from cartridge `$1000..` into RDRAM (1 MiB).
pub const IPL3_COPY_BYTES: usize = 0x10_0000;

/// Physical address of PIF-RAM boot info word (`0x1FC0_07E4`).
const PIF_BOOT_INFO_PADDR: u32 = 0x1FC0_07E4;

/// TV type constant left in `$s4` and `osTvType` (`0x8000_0300`): PAL.
pub const TV_TYPE_PAL: u32 = 0;
/// TV type constant left in `$s4` and `osTvType` (`0x8000_0300`): NTSC.
pub const TV_TYPE_NTSC: u32 = 1;

/// CPU cycles IPL2 spends reading IPL3 from cartridge `$0040..$1000` into SP DMEM.
///
/// IPL2 programs PI Domain 1 from the cartridge header `$00..$03` and then reads IPL3 one 32-bit
/// word at a time, because PI DMA can only target RDRAM, not DMEM (n64brew, "Initial Program
/// Load" § IPL2). Each word is a direct 32-bit PI read whose cost is the Domain 1 `LAT`, `PWD` and
/// `RLS` values the header supplies (n64brew, "Peripheral Interface"), which is also how
/// `Pi` charges a direct CPU access.
pub fn ipl2_read_cpu_cycles(cart: &Cartridge) -> u64 {
    let dom1 = DomainTiming {
        lat: cart.header.pi_lat,
        pwd: cart.header.pi_pwd,
        pgs: cart.header.pi_pgs,
        rls: cart.header.pi_rls,
    };
    dom1.single_access_cpu_cycles() * (IPL2_READ_BYTES as u64 / 4)
}

/// Prepares `cpu` and `bus` at the 64DD's PIF-exit boundary (`PC = 0xFFFF_FFFF_A400_0040`): the
/// same entry the cartridge path takes, but the block in DMEM is the IPL ROM's own IPL3 and the PI
/// domain 1 timing comes from the ROM's header (`$00..$04`) instead of a cartridge's.
///
/// PIF reports the boot device as the drive (`s3 = 1`) and sets the 64DD bit in the boot status
/// word (bit 3, ares' `pif/hle.cpp`: `osinfo.bit(3) = hello.bit(3); //64dd`). The disk boot carries
/// no CIC seed: the IPL ROM does not checksum anything.
pub fn boot_to_dd_ipl3(cpu: &mut Cpu, bus: &mut N64Bus, ipl: &IplRom) {
    let timing = ipl.pi_timing();
    bus.write_u32(0x0460_0014, u32::from(timing.lat));
    bus.write_u32(0x0460_0018, u32::from(timing.pwd));
    bus.write_u32(0x0460_001C, u32::from(timing.pgs));
    bus.write_u32(0x0460_0020, u32::from(timing.rls));

    // PIF copies the IPL ROM's first block into SP DMEM, as it does a cartridge's header and IPL3.
    for (i, &byte) in ipl.bytes()[..IPL3_BLOCK_BYTES].iter().enumerate() {
        bus.write_u8(SP_DMEM_PADDR + (i as u32), byte);
    }

    // The stage this HLE boundary skips: IPL2 reads that block one 32-bit word at a time.
    let ipl2_cycles = timing.single_access_cpu_cycles() * (IPL2_READ_BYTES as u64 / 4);
    cpu.cycles = cpu.cycles.wrapping_add(ipl2_cycles);
    for _ in 0..ipl2_cycles {
        cpu.cop0.tick_cycle();
    }

    // PIF status word: no seed (`$8` is the 64DD-present bit), at PIF-RAM `$24`.
    bus.write_u32(PIF_BOOT_INFO_PADDR, 1 << 3);

    cpu.gpr = [0u64; 32];
    cpu.hi = 0;
    cpu.lo = 0;
    cpu.ll_bit = false;
    cpu.gpr[11] = IPL3_ENTRY_VADDR; // t3
    cpu.gpr[19] = 1; // s3: the boot device is the 64DD, not a cartridge
    cpu.gpr[20] = u64::from(TV_TYPE_NTSC); // s4
    cpu.gpr[21] = 0; // s5 (cold reset)
    cpu.gpr[22] = 0; // s6 (the disk boot carries no CIC seed)
    cpu.gpr[23] = 0; // s7 (version)
    cpu.gpr[29] = 0xFFFF_FFFF_A400_1FF0; // sp
    cpu.gpr[31] = 0xFFFF_FFFF_A400_1550; // ra

    cpu.cop0.status = DEFAULT_STATUS;
    cpu.cop0.config = DEFAULT_CONFIG;
    cpu.cop0.prid = VR4300_PRID;
    cpu.set_pc(IPL3_ENTRY_VADDR);
}

/// Prepares `cpu` and `bus` at the PIF-exit boundary (`PC = 0xFFFF_FFFF_A400_0040`) so the
/// cartridge's own IPL3 code in SP DMEM executes on subsequent CPU steps.
pub fn boot_to_ipl3<B: Bus>(cpu: &mut Cpu, bus: &mut B, cart: &Cartridge, cic: Cic) {
    // PIF configures PI BSD DOM1 timing registers from cartridge header `$01..$03`.
    bus.write_u32(0x0460_0014, u32::from(cart.header.pi_lat));
    bus.write_u32(0x0460_0018, u32::from(cart.header.pi_pwd));
    bus.write_u32(0x0460_001C, u32::from(cart.header.pi_pgs));
    bus.write_u32(0x0460_0020, u32::from(cart.header.pi_rls));

    // PIF copies the first 4 KiB (header + IPL3) from cartridge to SP DMEM.
    let copy_len = cart.rom.len().min(IPL3_BLOCK_BYTES);
    for (i, &byte) in cart.rom[..copy_len].iter().enumerate() {
        bus.write_u8(SP_DMEM_PADDR + (i as u32), byte);
    }

    // Charge the documented stage this HLE path skips: IPL2 reads IPL3 out of the cartridge into
    // DMEM one 32-bit word at a time over the PI bus (n64brew, "Initial Program Load" § IPL2).
    // That is time between power-on and IPL3's first instruction.
    let ipl2_cycles = ipl2_read_cpu_cycles(cart);
    cpu.cycles = cpu.cycles.wrapping_add(ipl2_cycles);
    for _ in 0..ipl2_cycles {
        cpu.cop0.tick_cycle();
    }

    let tv_type = if cart.header.is_pal() {
        TV_TYPE_PAL
    } else {
        TV_TYPE_NTSC
    };
    let seed = u32::from(cic.seed());

    // PIF writes the boot status word (including CIC seed) to PIF-RAM $24 (`0x1FC0_07E4`).
    bus.write_u32(PIF_BOOT_INFO_PADDR, seed << 8);

    // Set PIF-exit CPU and COP0 state (n64brew, "PIF-NUS").
    cpu.gpr = [0u64; 32];
    cpu.hi = 0;
    cpu.lo = 0;
    cpu.ll_bit = false;
    cpu.gpr[11] = IPL3_ENTRY_VADDR; // t3
    cpu.gpr[20] = u64::from(tv_type); // s4
    cpu.gpr[21] = 0; // s5 (cold reset)
    cpu.gpr[22] = u64::from(seed); // s6 (CIC seed)
    cpu.gpr[23] = 0; // s7 (version)
    cpu.gpr[29] = 0xFFFF_FFFF_A400_1FF0; // sp
    cpu.gpr[31] = 0xFFFF_FFFF_A400_1550; // ra

    cpu.cop0.status = DEFAULT_STATUS;
    cpu.cop0.config = DEFAULT_CONFIG;
    cpu.cop0.prid = VR4300_PRID;
    cpu.set_pc(IPL3_ENTRY_VADDR);
}

/// Performs HLE IPL3 boot: runs PIF setup, copies up to 1 MiB from cartridge `$1000..` to RDRAM at
/// `header.entry_point & 0x1FFF_FFFF`, writes libultra boot globals, sets the post-IPL3 CPU
/// registers, and jumps to the cartridge header's `entry_point`.
pub fn boot_hle_ipl3<B: Bus>(
    cpu: &mut Cpu,
    bus: &mut B,
    cart: &Cartridge,
    cic: Cic,
    rdram_bytes: u32,
) {
    boot_to_ipl3(cpu, bus, cart, cic);

    // Populate post-IPL3 RI registers so warm-reset checks see initialized RDRAM.
    bus.write_u32(0x0470_0000, 0x0E); // RI_MODE
    bus.write_u32(0x0470_0004, 0x40); // RI_CONFIG
    bus.write_u32(0x0470_000C, 0x14); // RI_SELECT
    bus.write_u32(0x0470_0010, 0x0006_3634); // RI_REFRESH
    bus.write_u32(0x0470_0014, 0x05); // RI_LATENCY

    let tv_type = if cart.header.is_pal() {
        TV_TYPE_PAL
    } else {
        TV_TYPE_NTSC
    };
    let seed = u32::from(cic.seed());

    // Copy up to 1 MiB from cartridge offset 0x1000 to physical entry point in RDRAM.
    if cart.rom.len() > IPL3_BLOCK_BYTES {
        let payload = &cart.rom[IPL3_BLOCK_BYTES..];
        let copy_len = payload.len().min(IPL3_COPY_BYTES);
        let dst_paddr = cart.header.entry_point & 0x1FFF_FFFF;
        for (i, &byte) in payload[..copy_len].iter().enumerate() {
            bus.write_u8(dst_paddr.wrapping_add(i as u32), byte);
        }
    }

    // Write libultra low-RDRAM boot globals (n64brew, "IPL3").
    bus.write_u32(0x0000_0300, tv_type); // osTvType
    bus.write_u32(0x0000_0304, 0); // osRomType (0 = cartridge)
    bus.write_u32(0x0000_0308, 0xB000_0000); // osRomBase
    bus.write_u32(0x0000_030C, 0); // osResetType (cold reset)
    bus.write_u32(0x0000_0310, seed); // osCicId
    bus.write_u32(0x0000_0314, u32::from(cart.header.version)); // osVersion
    bus.write_u32(0x0000_0318, rdram_bytes); // osMemSize

    // Leave standard IPL3-exit register values and jump to header.entry_point.
    cpu.gpr[11] = IPL3_ENTRY_VADDR; // t3
    cpu.gpr[20] = u64::from(tv_type); // s4
    cpu.gpr[22] = u64::from(seed); // s6
    cpu.gpr[29] = 0xFFFF_FFFF_A400_1FF0; // sp
    cpu.gpr[31] = 0xFFFF_FFFF_A400_1550; // ra
    cpu.set_pc(cart.header.entry_point as i32 as i64 as u64);
}
