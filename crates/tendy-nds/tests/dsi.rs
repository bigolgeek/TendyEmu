//! DSi mode (`05-ds.md` S11): the two BIOS windows, 16 MiB of main RAM, the DSi register page at
//! `$04004000`, and a hand-built DSi-header image that boots and reports PASS through the debug
//! ports.
//!
//! Every byte here is synthetic: a header the test writes field by field, and programs assembled
//! word by word. No DSi BIOS, NAND image, key or commercial title is read or committed; the BIOS
//! images are a repeated byte, and the machine only has to hand them back.

mod common;

use common::{SPIN, e_ldr, e_str, image, ldr_pc, mov};
use tendy_arm::Bus as _;
use tendy_core::Machine;
use tendy_nds::boot::{STATE_LEN, STATE_VERSION};
use tendy_nds::bus::Side;
use tendy_nds::dsi::{self, BIOS_LEN, Dsi, FLAG_MODCRYPTED, Files, HEADER_LEN, LOADED_HEADER};
use tendy_nds::{Nds, header};

/// Where the ARM9i segment lands.
const ARM9I_ENTRY: u32 = 0x0240_0000;
/// Where the ARM7i segment lands.
const ARM7I_ENTRY: u32 = 0x02E8_0000;
/// A second scratch word, inside the DSi's extra RAM beyond the DS's first 4 MiB.
const SCRATCH_I: u32 = 0x0240_1000;

/// A DSi cartridge: a 4 KiB header and four segments, each placed by the test.
#[rustfmt::skip]
fn dsi_image(arm9: &[u32], arm9i: &[u32], arm7: &[u32], arm7i: &[u32], flags: u8) -> Vec<u8> {
    let mut rom = vec![0u8; 0x2000];
    rom[..12].copy_from_slice(b"TENDY TEST  ");
    rom[0x0C..0x10].copy_from_slice(b"TDTE");
    rom[0x10..0x12].copy_from_slice(b"01");
    rom[0x012] = 0x02;                 // DSi-capable
    rom[0x01C] = flags;
    // ARM9: file $1000, load and enter $02000000.
    rom[0x020..0x024].copy_from_slice(&0x1000u32.to_le_bytes());
    rom[0x024..0x028].copy_from_slice(&0x0200_0000u32.to_le_bytes());
    rom[0x028..0x02C].copy_from_slice(&0x0200_0000u32.to_le_bytes());
    rom[0x02C..0x030].copy_from_slice(&(arm9.len() as u32 * 4).to_le_bytes());
    // ARM7: file $1400, load and enter $02380000.
    rom[0x030..0x034].copy_from_slice(&0x1400u32.to_le_bytes());
    rom[0x034..0x038].copy_from_slice(&0x0238_0000u32.to_le_bytes());
    rom[0x038..0x03C].copy_from_slice(&0x0238_0000u32.to_le_bytes());
    rom[0x03C..0x040].copy_from_slice(&(arm7.len() as u32 * 4).to_le_bytes());
    rom[0x084..0x086].copy_from_slice(&(HEADER_LEN as u16).to_le_bytes());
    // ARM9i: file $1800, load $02400000. The second word is reserved in the DSi table.
    rom[dsi::ARM9I..dsi::ARM9I + 4].copy_from_slice(&0x1800u32.to_le_bytes());
    rom[dsi::ARM9I + 8..dsi::ARM9I + 12].copy_from_slice(&ARM9I_ENTRY.to_le_bytes());
    rom[dsi::ARM9I + 12..dsi::ARM9I + 16].copy_from_slice(&(arm9i.len() as u32 * 4).to_le_bytes());
    // ARM7i: file $1C00, load $02E80000.
    rom[dsi::ARM7I..dsi::ARM7I + 4].copy_from_slice(&0x1C00u32.to_le_bytes());
    rom[dsi::ARM7I + 8..dsi::ARM7I + 12].copy_from_slice(&ARM7I_ENTRY.to_le_bytes());
    rom[dsi::ARM7I + 12..dsi::ARM7I + 16].copy_from_slice(&(arm7i.len() as u32 * 4).to_le_bytes());
    for (at, words) in [(0x1000, arm9), (0x1400, arm7), (0x1800, arm9i), (0x1C00, arm7i)] {
        for (index, word) in words.iter().enumerate() {
            rom[at + index * 4..at + index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
    }
    rom[0x15C..0x15E].copy_from_slice(&header::LOGO_CHECKSUM.to_le_bytes());
    let crc = header::crc16(&rom[..0x15E]);
    rom[0x15E..0x160].copy_from_slice(&crc.to_le_bytes());
    rom
}

/// ARM9 (DS entry): jump to the ARM9i entry, where the DSi-only code starts.
#[rustfmt::skip]
const ARM9_TO_ARM9I: [u32; 3] = [
    ldr_pc(0, 0, 2),           // r0 = the ARM9i entry
    0xE12F_FF10,               // bx r0
    ARM9I_ENTRY,
];

/// ARM9i: report PASS, read `SCFG_A9ROM`, and write through the `$0C000000` RAM mirror.
///
/// Words 15..21 are the literal pool. Every pointer is a check on a piece of DSi hardware: the
/// debug port through the same window a DS uses, the DSi register page, the extra RAM above 4 MiB,
/// and the mirror at `$0C000000` that only a DSi answers.
#[rustfmt::skip]
const ARM9I_PASS: [u32; 22] = [
    ldr_pc(1, 0, 15),          // r1 = $04FFFA10, the string port
    ldr_pc(0, 1, 16),          // r0 = "PA"
    e_str(0, 1, 0),
    ldr_pc(0, 3, 17),          // r0 = "SS"
    e_str(0, 1, 0),
    ldr_pc(0, 5, 18),          // r0 = "\n"
    e_str(0, 1, 0),
    ldr_pc(2, 7, 19),          // r2 = $04004000, SCFG_A9ROM
    e_ldr(0, 2, 0),
    ldr_pc(3, 9, 20),          // r3 = $02401000
    e_str(0, 3, 0),            // the boot's SCFG_ROM lands here
    ldr_pc(2, 11, 21),         // r2 = $0C000000, the DSi RAM mirror
    mov(0, 0x5A),
    e_str(0, 2, 0),
    SPIN,
    0x04FF_FA10,
    0x0000_4150,                // "PA"
    0x0000_5353,                // "SS"
    0x0000_000A,                // "\n"
    0x0400_4000,
    SCRATCH_I,
    0x0C00_0000,
];

/// A DS-mode program with the same PASS report, for a DS image booted in DSi mode.
#[rustfmt::skip]
const ARM9_PASS: [u32; 12] = [
    ldr_pc(1, 0, 8),
    ldr_pc(0, 1, 9),
    e_str(0, 1, 0),
    ldr_pc(0, 3, 10),
    e_str(0, 1, 0),
    ldr_pc(0, 5, 11),
    e_str(0, 1, 0),
    SPIN,
    0x04FF_FA10,
    0x0000_4150,
    0x0000_5353,
    0x0000_000A,
];

/// Two 64 KiB BIOS images that are a repeated byte: enough to tell the windows apart.
fn files() -> Files {
    Files::new(vec![0x22; BIOS_LEN], vec![0x95; BIOS_LEN]).expect("two 64 KiB images")
}

fn word(machine: &mut Nds, addr: u32) -> u32 {
    let ram = machine.main_ram();
    let at = (addr - 0x0200_0000) as usize;
    u32::from_le_bytes(ram[at..at + 4].try_into().unwrap())
}

#[test]
fn a_dsi_header_boots_to_a_program_that_reports_pass() {
    let image = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    let mut machine = Nds::new_dsi(image, files()).expect("a synthetic DSi cartridge boots");

    assert!(machine.is_dsi());
    machine.run_frame();

    assert_eq!(machine.debug_text().as_deref(), Some("PASS\n"));
    assert_eq!(
        word(&mut machine, SCRATCH_I),
        0x0101,
        "SCFG_A9ROM has both BIOS upper halves hidden, the DSi-mode signature"
    );
    assert_eq!(
        machine.main_ram()[0],
        0x5A,
        "a store through the $0C000000 mirror lands in main RAM"
    );
    let ext = machine.extension();
    assert_eq!(ext.arm9i.ram_address, ARM9I_ENTRY);
    assert_eq!(ext.arm7i.ram_address, ARM7I_ENTRY);
    assert!(!ext.modcrypted());
}

#[test]
fn the_header_lands_at_the_dsi_address_and_ram_is_16_mib() {
    let image = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    let machine = Nds::new_dsi(image, files()).unwrap();
    assert_eq!(machine.main_ram().len(), dsi::MAIN_RAM_LEN);
    assert_eq!(
        machine.state_len(),
        STATE_LEN + 12 * 1024 * 1024 + Dsi::STATE_LEN
    );
    let at = (LOADED_HEADER - 0x0200_0000) as usize;
    assert_eq!(&machine.main_ram()[at..at + 12], b"TENDY TEST  ");
    // The DS's own copy location is not used in DSi mode: nothing writes 8 MiB below the DSi's.
    let ds_at = (0x027F_FE00 - 0x0200_0000) as usize;
    assert_eq!(machine.main_ram()[ds_at], 0);
}

#[test]
fn a_ds_image_runs_in_dsi_mode_with_the_dsi_hardware_present() {
    // Unit code $02 with a 512-byte header: an ordinary DS cartridge in a DSi.
    let mut image = image(&ARM9_PASS, &[SPIN]);
    image[0x012] = 0x02;
    let mut machine = Nds::new_dsi(image, files()).expect("a DS image boots on a DSi");
    assert!(machine.is_dsi());
    machine.run_frame();
    assert_eq!(machine.debug_text().as_deref(), Some("PASS\n"));
    // The extension is empty, so no segment was invented.
    assert_eq!(machine.extension().arm9i.size, 0);
}

#[test]
fn the_bios_windows_are_read_only_and_hide_their_upper_half_after_boot() {
    let cart = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    let mut machine = Nds::new_dsi(cart, files()).unwrap();
    machine.bus().set_side(Side::Arm9);
    assert_eq!(
        machine.bus().read8(0xFFFF_0000),
        0x95,
        "the ARM9's BIOS byte"
    );
    assert_eq!(
        machine.bus().read8(0xFFFF_8000),
        0,
        "the upper 32 KiB is hidden: SCFG_ROM bit 0"
    );
    machine.bus().write8(0xFFFF_0000, 0x00);
    assert_eq!(
        machine.bus().read8(0xFFFF_0000),
        0x95,
        "the BIOS window ignores stores"
    );
    machine.bus().set_side(Side::Arm7);
    assert_eq!(
        machine.bus().read8(0x0000_0000),
        0x22,
        "the ARM7's BIOS byte"
    );
    assert_eq!(
        machine.bus().read8(0x0000_8000),
        0,
        "hidden by SCFG_ROM bit 8"
    );
    // A DS has no BIOS ROM, but the HLE window still answers the exception vectors: the reset
    // vector at the high-vector base (ARM9) and at 0 (ARM7) is the defined HLE branch, not zero.
    let mut ds = Nds::new(image(&[SPIN], &[SPIN])).unwrap();
    ds.bus().set_side(Side::Arm9);
    assert_eq!(
        ds.bus().read32(0xFFFF_0000),
        0xEA00_000E,
        "the HLE reset vector on the ARM9"
    );
    ds.bus().set_side(Side::Arm7);
    assert_eq!(
        ds.bus().read32(0x0000_0000),
        0xEA00_000E,
        "the HLE reset vector on the ARM7"
    );
}

#[test]
fn the_aes_unit_is_reachable_from_both_cpus_through_the_dsi_page() {
    let image = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    let mut machine = Nds::new_dsi(image, files()).unwrap();
    // A word store to AES_IV from the ARM7, read back as bytes from the ARM9: one register block,
    // at $04004420, not the sound registers the DS's page folds $04004400 onto.
    machine.bus().set_side(Side::Arm7);
    machine.bus().write32(0x0400_4420, 0x1122_3344);
    machine.bus().set_side(Side::Arm9);
    assert_eq!(machine.bus().read32(0x0400_4420), 0x1122_3344);
    // And the AES_CNT read is the live register, not page storage.
    assert_eq!(machine.bus().read32(0x0400_4400), 0);
    machine.bus().write32(0x0400_4400, dsi::aes::START);
    assert_ne!(machine.bus().read32(0x0400_4400) & dsi::aes::START, 0);
}

#[test]
fn a_dsi_only_title_is_refused_in_ds_mode() {
    let mut image = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    image[0x012] = header::DSI_ONLY_UNIT_CODE;
    let why = Nds::new(image).err().expect("a DSi-only title is refused");
    assert!(why.contains("DSi-only"), "{why}");
}

#[test]
fn a_modcrypted_flag_with_no_areas_boots_and_a_truncated_area_is_refused() {
    // GBATEK: modcrypt area sizes of 0 mean "None"; retail headers with the bit set and both sizes
    // 0 exist, so they boot unchanged.
    let image = dsi_image(
        &ARM9_TO_ARM9I,
        &ARM9I_PASS,
        &[SPIN],
        &[SPIN],
        FLAG_MODCRYPTED,
    );
    Nds::new_dsi(image, files()).expect("no areas means nothing to decrypt");

    let mut image = dsi_image(
        &ARM9_TO_ARM9I,
        &ARM9I_PASS,
        &[SPIN],
        &[SPIN],
        FLAG_MODCRYPTED,
    );
    let start = image.len() as u32 - 8;
    image[0x220..0x224].copy_from_slice(&start.to_le_bytes());
    image[0x224..0x228].copy_from_slice(&0x100u32.to_le_bytes());
    let why = Nds::new_dsi(image, files())
        .err()
        .expect("an area past the end of the file is refused");
    assert!(why.contains("modcrypted"), "{why}");
}

#[test]
fn a_bios_image_of_the_wrong_size_is_refused() {
    let why = Files::new(vec![0; 1024], vec![0; BIOS_LEN])
        .unwrap_err()
        .to_string();
    assert!(why.contains("BIOS7i"), "{why}");
    assert!(why.contains("65536"), "{why}");
    let why = Files::new(vec![0; BIOS_LEN], vec![0; 100])
        .unwrap_err()
        .to_string();
    assert!(why.contains("BIOS9i"), "{why}");
}

#[test]
fn a_modcrypted_title_has_its_areas_decrypted_before_segments_are_copied() {
    // A retail-key title: KEY_X is "Nintendo" + game code + reversed game code, KEY_Y is header
    // $350, the normal key comes from the scrambler. The area covers the ARM9i segment, so the
    // program that prints PASS only arrives intact if the launcher decrypts it.
    let arm9i = ARM9I_PASS;
    let mut rom = dsi_image(&ARM9_TO_ARM9I, &arm9i, &[SPIN], &[SPIN], FLAG_MODCRYPTED);
    let mut key_x = [0u8; 16];
    key_x[0..8].copy_from_slice(b"Nintendo");
    key_x[8..12].copy_from_slice(&rom[0x0C..0x10]);
    for at in 0..4 {
        key_x[12 + at] = rom[0x0F - at];
    }
    let key_y = [0u8; 16];
    let key = dsi::aes::derive_normal_key(&key_x, &key_y);
    let iv: [u8; 16] = core::array::from_fn(|at| 0x10 + at as u8);
    rom[0x300..0x310].copy_from_slice(&iv);
    let start = 0x1800usize;
    let len = arm9i.len() * 4;
    rom[0x220..0x224].copy_from_slice(&(start as u32).to_le_bytes());
    rom[0x224..0x228].copy_from_slice(&(len as u32).to_le_bytes());
    dsi::aes::ctr_xcrypt(&key, &iv, &mut rom[start..start + len]);

    let mut machine = Nds::new_dsi(rom, files()).expect("the surface is decrypted at load");
    machine.run_frame();
    assert_eq!(machine.debug_text().as_deref(), Some("PASS\n"));
}

#[test]
fn the_nand_footer_gives_the_console_id_and_the_emmc_cid() {
    let console = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    let cid: [u8; 16] = core::array::from_fn(|at| 0xA0 + at as u8);
    let mut nand = vec![0u8; 0x600];
    nand[0..512].fill(0x7E); // sector 0: not an MBR, so no filesystem
    let footer = nand.len() - 0x40;
    nand[footer..footer + 16].copy_from_slice(b"DSi eMMC CID/CPU");
    nand[footer + 16..footer + 32].copy_from_slice(&cid);
    nand[footer + 32..footer + 40].copy_from_slice(&console);
    let files = files().with_nand(nand);
    let image = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    let mut machine = Nds::new_dsi(image, files).expect("a footered NAND boots");
    machine.bus().set_side(Side::Arm7);
    assert_eq!(machine.bus().read32(0x0400_4D00), 0x4433_2211);
    assert_eq!(machine.bus().read32(0x0400_4D04), 0x8877_6655);
    // The eMMC answers CMD2 with the CID from the same footer, through the SD/MMC window.
    machine.bus().write16(0x0400_4802, 1); // select the eMMC
    machine.bus().write32(0x0400_4804, 0);
    machine.bus().write16(0x0400_4800, 2);
    for (index, word) in cid.as_chunks::<4>().0.iter().enumerate() {
        let expected = u32::from_le_bytes(*word);
        assert_eq!(
            machine.bus().read32(0x0400_480C + index as u32 * 4),
            expected
        );
    }
}

#[test]
fn a_dsi_state_round_trips_and_a_ds_state_is_refused() {
    let image = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    let mut machine = Nds::new_dsi(image.clone(), files()).unwrap();
    machine.run_frame();
    let saved = machine.save_state();
    assert_eq!(saved.len(), machine.state_len());
    assert_eq!(saved[0], 1, "the mode byte says dsi");
    assert_eq!(saved[1], STATE_VERSION);

    // Load it into a second DSi: the register page, the extra RAM and the AES unit all come back.
    let mut other = Nds::new_dsi(image, files()).unwrap();
    other.load_state(&saved).unwrap();
    assert_eq!(
        other.save_state(),
        saved,
        "a loaded state saves identically"
    );
    assert_eq!(
        other.main_ram()[0],
        0x5A,
        "the mirror write survived the state"
    );

    // A DSi state does not match a DS machine's mode, and the reverse. The mode check now runs
    // before the length check, so each reports the mode mismatch rather than a size mismatch.
    let mut ds = Nds::new(dsi_image(&ARM9_PASS, &[], &[SPIN], &[], 0).clone())
        .unwrap_or_else(|why| panic!("the DS-mode boot of a DSi-capable image failed: {why}"));
    let why = ds.load_state(&saved).unwrap_err().to_string();
    assert!(why.contains("DSi mode"), "{why}");
    let why = other.load_state(&ds.save_state()).unwrap_err().to_string();
    assert!(why.contains("DS mode"), "{why}");
}

/// The owner's own DSi files, read-only from the paths three environment variables name:
/// `TENDY_DSI_BIOS7I`, `TENDY_DSI_BIOS9I`, `TENDY_DSI_NAND`. Ignored by default so the gate does
/// not depend on files nobody committed; with the variables unset, a manual `--ignored` run
/// reports the skip and passes. Nothing about the files is printed or copied into the repo.
#[test]
#[ignore = "needs owner-supplied DSi BIOS7i, BIOS9i and NAND files in TENDY_DSI_BIOS7I, TENDY_DSI_BIOS9I and TENDY_DSI_NAND"]
fn owner_supplied_dsi_files_boot_a_dsi_cartridge() {
    let [Ok(bios7i), Ok(bios9i), Ok(nand)] = [
        "TENDY_DSI_BIOS7I",
        "TENDY_DSI_BIOS9I",
        "TENDY_DSI_NAND",
    ]
    .map(std::env::var)
    else {
        eprintln!(
            "skipped: set TENDY_DSI_BIOS7I, TENDY_DSI_BIOS9I and TENDY_DSI_NAND to owner-supplied files"
        );
        return;
    };
    let read = |name: &str, path: &str| {
        std::fs::read(path).unwrap_or_else(|why| panic!("cannot read {name}: {why}"))
    };
    let files = Files::new(
        read("TENDY_DSI_BIOS7I", &bios7i),
        read("TENDY_DSI_BIOS9I", &bios9i),
    )
    .expect("two 64 KiB DSi BIOS images")
    .with_nand(read("TENDY_DSI_NAND", &nand));
    let image = dsi_image(&ARM9_TO_ARM9I, &ARM9I_PASS, &[SPIN], &[SPIN], 0);
    let mut machine =
        Nds::new_dsi(image, files).expect("a DSi cartridge boots on the owner's files");
    machine.run_frame();
    assert_eq!(
        machine.debug_text().as_deref(),
        Some("PASS\n"),
        "the synthetic DSi cartridge reaches its PASS mark"
    );
    let dsi = machine.bus().dsi().expect("a DSi machine");
    assert!(
        dsi.console_id().is_some_and(|id| id != [0u8; 8]),
        "the NAND footer yields a non-zero console ID"
    );
    let nand = dsi.nand().expect("the NAND image is attached");
    assert!(nand.cid().is_some(), "the footer carries an eMMC CID");
    assert!(
        nand.has_filesystem(),
        "the NAND's FAT16 partition parses"
    );
}
