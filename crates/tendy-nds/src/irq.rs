//! The two interrupt controllers: one per CPU, 32 request bits each.
//!
//! GBATEK, *DS Interrupts*: each CPU owns `IME` at `$04000208`, `IE` at `$04000210` and `IF` at
//! `$04000214` — the same addresses in its own I/O page, so the ARM9's `IE` and the ARM7's are two
//! different registers at one address. A request that survives `IE & IF` with `IME` set becomes
//! that CPU's IRQ line; the CPU's own `I` flag can mask it, and the handler reads `IF` to find out
//! what fired. Writing `IF` is acknowledge-only: a `1` clears that bit and a `0` leaves it alone
//! ("Writing IF acts as 0=No change, 1=Acknowledge").
//!
//! Bits 0-6 are the display and the four timers, 8-11 the DMA channels, 12 the keypad, 16-18 the
//! three IPC requests, 19-20 the cartridge, 21 the geometry FIFO and 22-24 the ARM7's hinge, SPI
//! bus and Wi-Fi. The bits raised today, and where:
//!
//! - `VBLANK`, `HBLANK`, `VCOUNT`: the scanline loop (`boot.rs`);
//! - `TIMER0`-`TIMER3`: timer overflow, the flags from `timers.rs` raised in `bus.rs`;
//! - `DMA0`-`DMA3`: a channel's transfer ended (`bus.rs`);
//! - `KEYPAD`: `KEYCNT` matched (`bus.rs`);
//! - `IPC_SYNC`, `IPC_SEND_EMPTY`, `IPC_RECV_NOT_EMPTY`: the IPC registers (`bus.rs`);
//! - `CARD_TRANSFER`: the cartridge's transfer-complete signal, requested by `cart.rs` and raised
//!   in `bus.rs`;
//! - `GEOMETRY`: the ARM9's geometry command FIFO (`boot.rs`);
//! - `LID`: the hinge unfolding, set by `Bus::set_lid` (`bus.rs`);
//! - `SPI`: the ARM7's `SPIDATA` write with the SPI IRQ enabled, the bit from `spi.rs` raised in
//!   `bus.rs`;
//! - `SERIAL`: the RTC's shared active-low `/INT` on the SIO unit's SI input while `RCNT` has
//!   general-purpose mode and its SI interrupt enabled, detected by `rtc.rs` and raised in
//!   `bus.rs`.
//!
//! Every `raise` call is in `boot.rs` or `bus.rs`; `timers.rs`, `cart.rs`, `spi.rs` and `rtc.rs`
//! only report their requests.
//!
//! `GBA_SLOT` (13), `CARD_IREQ` (20) and `WIFI` (24) are named so later slices add to one
//! table; nothing raises them yet.

/// Bit 0: the display's vertical blank.
pub const VBLANK: u32 = 1 << 0;
/// Bit 1: the display's horizontal blank.
pub const HBLANK: u32 = 1 << 1;
/// Bit 2: `VCOUNT` matched `DISPSTAT`'s setting.
pub const VCOUNT: u32 = 1 << 2;
/// Bits 3-6: timers 0-3 overflowed.
pub const TIMER0: u32 = 1 << 3;
/// Bit 7: the ARM7's SIO/RCNT serial interrupt. The RTC's shared active-low `/INT` line feeds the
/// SIO unit's SI input (GBATEK, *DS Real Time Clock* / *Interrupt*); `rtc.rs` tracks `RCNT`
/// general-purpose mode, its bit 8 enable and the SI line, and `bus.rs` raises this on a
/// high-to-low SI edge.
pub const SERIAL: u32 = 1 << 7;
/// Bits 8-11: DMA channels 0-3 finished a transfer.
pub const DMA0: u32 = 1 << 8;
/// Bit 12: the keypad matched `KEYCNT`.
pub const KEYPAD: u32 = 1 << 12;
/// Bit 13: the GBA slot's own request line.
pub const GBA_SLOT: u32 = 1 << 13;
/// Bit 16: the other CPU wrote `IPCSYNC` bit 13.
pub const IPC_SYNC: u32 = 1 << 16;
/// Bit 17: this CPU's send FIFO became empty.
pub const IPC_SEND_EMPTY: u32 = 1 << 17;
/// Bit 18: this CPU's receive FIFO became non-empty.
pub const IPC_RECV_NOT_EMPTY: u32 = 1 << 18;
/// Bit 19: cartridge data transfer complete.
pub const CARD_TRANSFER: u32 = 1 << 19;
/// Bit 20: the cartridge's `IREQ_MC`.
pub const CARD_IREQ: u32 = 1 << 20;
/// Bit 21: the ARM9's geometry command FIFO.
pub const GEOMETRY: u32 = 1 << 21;
/// Bit 22: the ARM7's hinge.
pub const LID: u32 = 1 << 22;
/// Bit 23: the ARM7's SPI bus.
pub const SPI: u32 = 1 << 23;
/// Bit 24: the ARM7's Wi-Fi.
pub const WIFI: u32 = 1 << 24;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_request_bit_is_its_own_bit() {
        let all = [
            VBLANK,
            HBLANK,
            VCOUNT,
            TIMER0,
            SERIAL,
            DMA0,
            KEYPAD,
            GBA_SLOT,
            IPC_SYNC,
            IPC_SEND_EMPTY,
            IPC_RECV_NOT_EMPTY,
            CARD_TRANSFER,
            CARD_IREQ,
            GEOMETRY,
            LID,
            SPI,
            WIFI,
        ];
        for (index, bit) in all.iter().enumerate() {
            assert_eq!(bit.count_ones(), 1, "request {index} is one bit");
            for other in &all[index + 1..] {
                assert_ne!(bit, other);
            }
        }
    }
}
