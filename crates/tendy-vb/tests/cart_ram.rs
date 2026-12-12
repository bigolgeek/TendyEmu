//! VB.S8: the Game Pak's 8 KiB battery RAM (`02-virtual-boy.md` §2, §5), the `.srm` body the
//! core hands the app, and its mirroring across the `0x06000000` window.
//!
//! The app-path round trip (write/read `<stem>.srm`) is `app/tendyemu/tests/vb_saves.rs`; this
//! file covers the chip itself. The image is synthetic; no Nintendo bytes.

use tendy_vb::Bus;
use tendy_vb::bus::CART_RAM_START;
use tendy_vb::cart::CART_RAM_BYTES;

/// A 256 KiB image, the size of a real pak.
const IMAGE: usize = 0x40000;

fn machine() -> Bus {
    Bus::new(vec![0; IMAGE])
}

#[test]
fn cart_ram_mirrors_its_window_and_keeps_its_body() {
    let mut bus = machine();

    // The chip powers on zeroed and a store lands as a halfword.
    assert_eq!(bus.get_u16(CART_RAM_START), 0);
    bus.set_u16(CART_RAM_START + 0x1234, 0xBEEF);
    assert_eq!(bus.get_u16(CART_RAM_START + 0x1234), 0xBEEF);

    // The V810 has no byte load, but the bus byte width must still reach the chip.
    bus.set_u8(CART_RAM_START, 0x12);
    bus.set_u8(CART_RAM_START + 1, 0x34);
    assert_eq!(bus.get_u16(CART_RAM_START), 0x3412);

    // The 16 MiB window mirrors the 8 KiB chip by the RAM's own size.
    assert_eq!(bus.get_u16(CART_RAM_START + 0x8000 + 0x1234), 0xBEEF);
    assert_eq!(bus.get_u16(CART_RAM_START + 0xFF_0000 + 0x1234), 0xBEEF);

    // The battery body is the whole chip: 8 KiB, the spec's `.srm` size.
    let body = bus.battery_body().expect("the Game Pak has a battery");
    assert_eq!(body.len(), CART_RAM_BYTES);
    assert_eq!(&body[0x1234..0x1236], &[0xEF, 0xBE]);
    assert_eq!(&body[..2], &[0x12, 0x34]);

    // A fresh machine loads that body and reads the same values back.
    let mut fresh = machine();
    assert_eq!(fresh.load_battery_body(&body), Ok(true));
    assert_eq!(fresh.get_u16(CART_RAM_START + 0x1234), 0xBEEF);
    assert_eq!(
        fresh
            .battery_body()
            .expect("a loaded chip still has a body"),
        body
    );

    // A short body zero-fills the tail; a body larger than the chip is refused and leaves the
    // RAM untouched, so no save data is silently lost.
    let mut short = machine();
    assert_eq!(short.load_battery_body(&[0x78, 0x56]), Ok(true));
    assert_eq!(short.get_u16(CART_RAM_START), 0x5678);
    assert_eq!(short.get_u16(CART_RAM_START + 2), 0);

    let before = short.battery_body().expect("the pak has a battery");
    assert!(
        short
            .load_battery_body(&vec![0xFF; CART_RAM_BYTES + 1])
            .is_err()
    );
    assert_eq!(
        short
            .battery_body()
            .expect("a refused load changes nothing"),
        before
    );
}
