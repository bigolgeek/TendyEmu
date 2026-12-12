//! The Sufami Turbo adaptor's two SRAM saves (01-addons §1.5, §1.7; issue #195).
//!
//! The core's own suite covers the chips; this one drives the front end: two files, one per
//! socket, and a `.st` dump adopted only when its header names the fitted cartridge.

use std::fs;
use std::path::PathBuf;

use tendy_snes::SnesMachine;
use tendy_snes::addr::Addr;
use tendy_snes::cart::{Cartridge, Sufami, SufamiSocket};
use tendyemu::app::App;
use tendyemu::paths::Paths;

/// A scratch config folder, removed when the test ends.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root =
            std::env::temp_dir().join(format!("tendyemu-sufami-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("the scratch folder is writable");
        Scratch { root }
    }

    fn paths(&self) -> Paths {
        Paths::new(self.root.clone())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A 256 KiB LoROM base cartridge: the adaptor's BIOS is an ordinary board image.
fn base_rom() -> Vec<u8> {
    let mut rom = vec![0u8; 0x4_0000];
    rom[..3].copy_from_slice(&[0x4C, 0x00, 0x80]); // jmp $8000
    let at = 0x7FC0;
    rom[at..at + 20].copy_from_slice(b"SUFAMI BASE TEST ROM");
    rom[at + 0x15] = 0x20; // LoROM
    rom[at + 0x16] = 0x00; // no coprocessor
    rom[at + 0x17] = 0x08; // 256 KiB
    rom[at + 0x18] = 0x00; // no board SRAM
    rom
}

/// A mini cartridge with the 40-byte header at offset 0 and `pages` of 2 KiB SRAM.
fn mini(title: &[u8], id: [u8; 3], index: u8, pages: u8) -> Vec<u8> {
    let mut image = vec![0xEAu8; 0x8_0000];
    image[..14].copy_from_slice(b"BANDAI SFC-ADX");
    image[0x10..0x1E].fill(b' ');
    image[0x10..0x10 + title.len()].copy_from_slice(title);
    image[0x30..0x33].copy_from_slice(&id);
    image[0x33] = index;
    image[0x35] = 1;
    image[0x36] = 4;
    image[0x37] = pages;
    image
}

/// A `.st` dump: a raw SRAM chip opening with the documented `SFC-ADX BACKUP` file header.
fn st_dump(title: &[u8], id: [u8; 4], pages: u8) -> Vec<u8> {
    let mut dump = vec![0u8; usize::from(pages) * 0x800];
    dump[..15].copy_from_slice(b"SFC-ADX BACKUP\0");
    dump[0x10..0x1E].fill(b' ');
    dump[0x10..0x10 + title.len()].copy_from_slice(title);
    dump[0x20..0x24].copy_from_slice(&id);
    dump[0x24] = pages;
    for (i, byte) in dump.iter_mut().enumerate().skip(0x30) {
        *byte = (i & 0xFF) as u8;
    }
    dump
}

/// A base cartridge with the adaptor fitted: game A and game B, four pages (8 KiB) each.
fn sufami_machine() -> Box<dyn tendy_core::Machine> {
    let mut cart = Cartridge::new(base_rom()).expect("the synthetic base cartridge loads");
    let mut sufami = Sufami::new();
    sufami
        .insert(SufamiSocket::A, mini(b"GAME A", [0x01, 0x00, 0x02], 3, 4))
        .expect("socket A takes a mini cartridge");
    sufami
        .insert(SufamiSocket::B, mini(b"GAME B", [0x04, 0x05, 0x06], 1, 4))
        .expect("socket B takes a mini cartridge");
    cart.sufami = Some(sufami);
    Box::new(SnesMachine::with_cartridge(cart))
}

fn chips(app: &mut App) -> [Vec<u8>; 2] {
    let snes = app
        .machine_mut()
        .expect("a machine is open")
        .as_any_mut()
        .downcast_mut::<SnesMachine>()
        .expect("the machine is a Super NES");
    let sufami = snes.core.bus.cart.sufami.as_ref().expect("the adaptor");
    [
        sufami.sram_body(SufamiSocket::A).to_vec(),
        sufami.sram_body(SufamiSocket::B).to_vec(),
    ]
}

fn write(app: &mut App, bank: u8, at: u16, value: u8) {
    let snes = app
        .machine_mut()
        .expect("a machine is open")
        .as_any_mut()
        .downcast_mut::<SnesMachine>()
        .expect("the machine is a Super NES");
    snes.core
        .bus
        .cart
        .sufami
        .as_mut()
        .expect("the adaptor")
        .write(Addr::new(bank, at), value);
}

#[test]
fn both_chips_write_one_file_per_socket() {
    let scratch = Scratch::new("write");
    let paths = scratch.paths();
    let rom = scratch.root.join("SD Gundam.sfc");
    fs::write(&rom, base_rom()).expect("the scratch ROM is writable");

    let mut app = App::new(paths.clone());
    app.open_machine(sufami_machine(), Some(&rom));
    write(&mut app, 0x60, 0x8000, 0x11);
    write(&mut app, 0x70, 0x8002, 0x22);
    app.write_battery();

    let saves = paths.saves_dir(tendy_core::SystemKind::Snes);
    let a = fs::read(saves.join("SD Gundam-a.srm")).expect("socket A's save exists");
    let b = fs::read(saves.join("SD Gundam-b.srm")).expect("socket B's save exists");
    assert_eq!(
        a.len(),
        8 * 1024,
        "socket A's chip is the cartridge's `$37`"
    );
    assert_eq!(b.len(), 8 * 1024);
    assert_eq!(a[0], 0x11, "the byte the game wrote to $60:8000");
    assert_eq!(b[2], 0x22, "the byte the game wrote to $70:8002");
    assert_ne!(a, b, "the two sockets never share a file");
}

#[test]
fn saves_load_back_and_a_st_dump_is_adopted_by_its_header() {
    let scratch = Scratch::new("load");
    let paths = scratch.paths();
    let saves = paths.saves_dir(tendy_core::SystemKind::Snes);
    fs::create_dir_all(&saves).expect("the saves folder is writable");
    let rom = scratch.root.join("SD Gundam.sfc");
    fs::write(&rom, base_rom()).expect("the scratch ROM is writable");

    // Our own file for socket A wins over anything else.
    let a_body = {
        let mut body = vec![0x33u8; 8 * 1024];
        body[..15].copy_from_slice(b"SFC-ADX BACKUP\0");
        body[0x20..0x24].copy_from_slice(&[0x01, 0x00, 0x02, 3]);
        body
    };
    fs::write(saves.join("SD Gundam-a.srm"), &a_body).expect("socket A's save is writable");

    // A `.st` dump for socket B, beside the image: adopted only because its id names B.
    let dump = st_dump(b"GAME B", [0x04, 0x05, 0x06, 1], 4);
    fs::write(scratch.root.join("SD Gundam.st"), &dump).expect("the dump is writable");

    let mut app = App::new(paths.clone());
    app.open_machine(sufami_machine(), Some(&rom));
    app.load_sufami_batteries();

    let loaded = chips(&mut app);
    assert_eq!(loaded[0], a_body, "our `-a.srm` loads byte for byte");
    assert_eq!(
        loaded[1], dump,
        "the `.st` was adopted into the socket its header names"
    );

    // A second run writes the adopted chip back out as our own `-b.srm`, never as a `.st`.
    app.write_battery();
    assert_eq!(
        fs::read(saves.join("SD Gundam-b.srm")).expect("socket B's save exists"),
        dump
    );
    assert!(
        scratch.root.join("SD Gundam.st").exists(),
        "adoption copies; the foreign dump is left alone"
    );
}

#[test]
fn a_st_dump_for_another_game_is_not_adopted() {
    let scratch = Scratch::new("refuse");
    let paths = scratch.paths();
    let saves = paths.saves_dir(tendy_core::SystemKind::Snes);
    fs::create_dir_all(&saves).expect("the saves folder is writable");
    let rom = scratch.root.join("SD Gundam.sfc");
    fs::write(&rom, base_rom()).expect("the scratch ROM is writable");
    // An id no fitted cartridge carries.
    let dump = st_dump(b"OTHER GAME", [0x09, 0x09, 0x09, 1], 4);
    fs::write(scratch.root.join("SD Gundam.st"), &dump).expect("the dump is writable");

    let mut app = App::new(paths.clone());
    app.open_machine(sufami_machine(), Some(&rom));
    app.load_sufami_batteries();

    assert_eq!(
        chips(&mut app),
        [vec![0; 8 * 1024], vec![0; 8 * 1024]],
        "a dump for another game leaves both chips blank"
    );
}
