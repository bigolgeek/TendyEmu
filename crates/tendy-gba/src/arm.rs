//! The GBA's ARM-state decoder: `tendy-arm`'s, re-exported.
//!
//! Moved in M25 DS.S1 (issue #235) so the DS's ARM9 and ARM7 can share it. The test at the bottom is
//! the Advance's own and stays here.

#[allow(unused_imports)]
// the decoder is the core's now; the module stays as the GBA's public path
pub use tendy_arm::arm::*;

#[cfg(test)]
mod tests {
    use crate::bus::{Bus, IWRAM_BASE, ROM_BASE};
    use crate::cart::{Cartridge, Header};
    use crate::cpu::Cpu;

    /// A bus whose cartridge is a placeholder: every test here runs its code and its data from
    /// Work RAM 32K, which answers every access in one cycle (GBATEK's *Address Bus Width* row,
    /// "Work RAM 32K 32 8/16/32 8/16/32 1/1/1"), so the figure an instruction returns is its own
    /// bus-cycle count with no wait states folded in.
    fn bus() -> Bus {
        Bus::new(Cartridge {
            rom: vec![0u8; 0x100],
            header: Header {
                entry: 0xEA00_002E,
                entry_point: ROM_BASE + 0xC0,
                title: "TEST".to_owned(),
                game_code: "TEST".to_owned(),
                maker: "00".to_owned(),
                version: 0,
                rom_bytes: 0x100,
                complement: 0,
                complement_ok: true,
                logo_ok: true,
            },
            crc32: 0,
        })
    }

    /// GBATEK, *Block Data Transfer (LDM,STM)*: "Execution Time: For normal LDM, nS+1N+1I. For LDM
    /// PC, (n+1)S+2N+1I. For STM (n-1)S+2N. Where n is the number of words transferred." The
    /// summary table's row repeats it — "STM (n-1)S+2N" — and with `S` and `N` one cycle each that
    /// is `n+1` bus cycles, not `n+2`: one `S` per word after the first, and the `2N` that opens
    /// and closes the transfer. `LDMIA` of the same list is `nS+1N+1I` = `n+2`, one more, and is
    /// the wrong figure for `STM` — which is what this test pins in both directions.
    #[allow(clippy::needless_range_loop)] // the index IS the register number, as in `thumb.rs`
    #[test]
    fn stm_costs_the_documented_n_minus_one_s_plus_two_n() {
        // `stmia r0!, {r1-r4}`: bits 27-25 = 100 (block data transfer), P=0 (offset after),
        // U=1 (increment), S=0 (not the user bank), W=1 (write back), L=0 (store), Rn=0,
        // Rlist = $1E = r1-r4 — four words. Written out so a wrong constant cannot pass silently.
        const STMIA: u32 = 0xE8A0_001E;
        // `ldmia r0, {r1-r4}`: the same list and addressing, L=1 and W=0 — `n+2` = six cycles.
        const LDMIA: u32 = 0xE890_001E;
        assert_eq!(
            (STMIA >> 25) & 0b111,
            0b100,
            "the opcode is a block data transfer"
        );
        for (op, name, p, u, s, w, l) in [
            (STMIA, "STMIA", false, true, false, true, false),
            (LDMIA, "LDMIA", false, true, false, false, true),
        ] {
            for (bit, set, field) in [
                (24, p, "P"),
                (23, u, "U"),
                (22, s, "S"),
                (21, w, "W"),
                (20, l, "L"),
            ] {
                assert_eq!(op & (1 << bit) != 0, set, "{name} {field}");
            }
            assert_eq!((op >> 16) & 0xF, 0, "{name} base is r0");
            assert_eq!((op & 0xFFFF).count_ones(), 4, "{name} list is four words");
        }

        let mut bench = bus();
        bench.write32(IWRAM_BASE, STMIA);
        let mut cpu = Cpu::post_boot(IWRAM_BASE);
        cpu.r[0] = IWRAM_BASE + 0x100;
        for register in 1..5 {
            cpu.r[register] = 0x1111_1111 * register as u32;
        }
        assert_eq!(
            cpu.step(&mut bench),
            5,
            "STM of four words is (4-1)S+2N = 5 bus cycles, not 6"
        );
        // The store landed, and the write-back moved the base by the four words it wrote: the
        // instruction really is the `STMIA` the constant claims.
        assert_eq!(bench.read32(IWRAM_BASE + 0x100), 0x1111_1111);
        assert_eq!(bench.read32(IWRAM_BASE + 0x10C), 0x4444_4444);
        assert_eq!(cpu.r[0], IWRAM_BASE + 0x110, "write-back of four words");

        // The `LDM` beside it is the other figure and must not follow: `nS+1N+1I` = 6.
        let mut bench = bus();
        bench.write32(IWRAM_BASE, LDMIA);
        bench.write32(IWRAM_BASE + 0x100, 0xAAAA_AAAA);
        let mut cpu = Cpu::post_boot(IWRAM_BASE);
        cpu.r[0] = IWRAM_BASE + 0x100;
        assert_eq!(
            cpu.step(&mut bench),
            6,
            "LDM of four words is nS+1N+1I = 6, untouched by the STM row"
        );
        assert_eq!(cpu.r[1], 0xAAAA_AAAA);
    }
}
