mod bluetooth;
mod crypto;
mod l2cap;
mod wiimote;

use crate::hollywood::starlet::hle::{DeviceContext, IosDevice};
use crate::mmio::Mmio;
use crate::system::SystemId;
pub(crate) use bluetooth::{WIIMOTE_ADDR, WIIMOTE_NAME};
use std::collections::VecDeque;
pub use wiimote::{
    BTN_A, BTN_B, BTN_DOWN, BTN_HOME, BTN_LEFT, BTN_MINUS, BTN_ONE, BTN_PLUS, BTN_RIGHT, BTN_TWO,
    BTN_UP, IR_CAMERA_HEIGHT, IR_CAMERA_WIDTH, NUNCHUK_BTN_C, NUNCHUK_BTN_Z, NUNCHUK_STICK_CENTER,
    NUNCHUK_STICK_MAX, NUNCHUK_STICK_MIN, REPORT_HZ, SENSOR_BAR_BELOW_OFFSET, SensorBarPosition,
};

const USB_CTRL: u32 = 0;
const USB_BULK: u32 = 1;
const USB_INTR: u32 = 2;
const EP_INT_IN: u8 = 0x81;
const EP_BULK_OUT: u8 = 0x02;
const EP_BULK_IN: u8 = 0x82;

const MAX_PENDING_QUEUE: usize = 256;

pub struct Bluetooth {
    pub(self) wiimote_address: [u8; 6],
    pub(self) pending_hci: VecDeque<Vec<u8>>,
    pub(self) pending_acl: VecDeque<Vec<u8>>,
    pub(self) wiimote: wiimote::WiimoteState,
    pub(self) scanning: bool,
    pub(self) connection_requested: bool,
    pub(self) connected: bool,
    pub(self) host_hid_control_cid: Option<u16>,
    pub(self) host_hid_interrupt_cid: Option<u16>,
    pub(self) next_l2cap_ident: u8,
}

impl Bluetooth {
    pub fn new(wiimote_address: [u8; 6], sensor_bar: SensorBarPosition) -> Self {
        Self {
            wiimote_address,
            pending_hci: VecDeque::new(),
            pending_acl: VecDeque::new(),
            wiimote: wiimote::WiimoteState::new(sensor_bar),
            scanning: false,
            connection_requested: false,
            connected: false,
            host_hid_control_cid: None,
            host_hid_interrupt_cid: None,
            next_l2cap_ident: 2,
        }
    }
}

impl IosDevice for Bluetooth {
    fn ioctlv(
        &mut self,
        ctx: &mut DeviceContext<'_>,
        cmd: u32,
        _in_count: u32,
        _io_count: u32,
        vec_ptr: u32,
    ) -> i32 {
        self.transfer(ctx.mmio, cmd, vec_ptr).unwrap_or(0)
    }

    fn set_wiimote_buttons(&mut self, buttons: u16) -> bool {
        Bluetooth::set_wiimote_buttons(self, buttons)
    }

    fn set_wiimote_shake(&mut self, active: bool) {
        Bluetooth::set_wiimote_shake(self, active)
    }

    fn set_wiimote_options(&mut self, attached: bool, sideways: bool) {
        let attachment_changed = self.wiimote.set_options(attached, sideways);
        if attachment_changed && self.host_hid_interrupt_cid.is_some() {
            self.queue_hid_input_report(self.wiimote.make_status_report());
        }
    }

    fn set_wiimote_accel(&mut self, accel: Option<[f32; 3]>) {
        self.wiimote.set_accel(accel);
    }

    fn wiimote_rumble(&self) -> bool {
        self.wiimote.rumble()
    }

    fn set_nunchuk(&mut self, buttons: u8, stick_x: u8, stick_y: u8) -> bool {
        Bluetooth::set_nunchuk(self, buttons, stick_x, stick_y)
    }

    fn set_ir_pointer(&mut self, pointer: Option<(u16, u16)>) -> bool {
        Bluetooth::set_ir_pointer(self, pointer)
    }

    fn tick_input_report(&mut self) {
        Bluetooth::tick_input_report(self)
    }

    fn save_state(&mut self, w: &mut crate::savestate::StateWriter) {
        Bluetooth::save_state(self, w)
    }

    fn load_state(
        &mut self,
        r: &mut crate::savestate::StateReader<'_>,
    ) -> Result<(), crate::savestate::StateError> {
        Bluetooth::load_state(self, r)
    }
}

impl Bluetooth {
    pub(crate) fn transfer<const SYSTEM: SystemId>(
        &mut self,
        mmio: &mut Mmio<SYSTEM>,
        cmd: u32,
        vec_ptr: u32,
    ) -> Option<i32> {
        match cmd {
            USB_CTRL => Some(self.handle_control(mmio, vec_ptr)),
            USB_INTR => self.handle_interrupt(mmio, vec_ptr),
            USB_BULK => self.handle_bulk(mmio, vec_ptr),
            _ => Some(0),
        }
    }

    fn handle_control<const SYSTEM: SystemId>(
        &mut self,
        mmio: &mut Mmio<SYSTEM>,
        vec_ptr: u32,
    ) -> i32 {
        let bm_request = mmio.phys_read_u8(super::vec_data(mmio, vec_ptr, 0));
        let b_request = mmio.phys_read_u8(super::vec_data(mmio, vec_ptr, 1));
        if bm_request != 0x20 || b_request != 0 {
            return 0;
        }

        let w_length = {
            let p = super::vec_data(mmio, vec_ptr, 4);
            // TendyEmu spike edit: a guest pointer at the end of the address space has no
            // high byte at p + 1; the malformed request returns 0 like the other bad ones.
            let Some(p_high) = p.checked_add(1) else {
                return 0;
            };
            u16::from_le_bytes([mmio.phys_read_u8(p), mmio.phys_read_u8(p_high)])
        };
        if w_length < 3 {
            return 0;
        }

        let data_ptr = super::vec_data(mmio, vec_ptr, 6);
        let packet = mmio.phys_slice(data_ptr, w_length as usize).to_vec();
        if packet.len() < 2 {
            return 0;
        }

        self.handle_hci_command(&packet);
        0
    }

    fn handle_bulk<const SYSTEM: SystemId>(
        &mut self,
        mmio: &mut Mmio<SYSTEM>,
        vec_ptr: u32,
    ) -> Option<i32> {
        let endpoint = mmio.phys_read_u8(super::vec_data(mmio, vec_ptr, 0));
        let len_p = super::vec_data(mmio, vec_ptr, 1);
        let w_length = mmio.phys_read_u16(len_p);
        let buf_ptr = super::vec_data(mmio, vec_ptr, 2);

        match endpoint {
            EP_BULK_OUT => {
                let packet = mmio.phys_slice(buf_ptr, w_length as usize).to_vec();
                tracing::debug!(
                    bytes = format!("{packet:02X?}"),
                    "received Bluetooth ACL frame from guest"
                );
                self.handle_acl_out(&packet);
                // Without this the host's HCI tx-buffer fills up
                // after 8? ACL packets and it disconnects the wiimote.
                self.queue_number_of_completed_packets(1);
                Some(w_length as i32)
            }
            EP_BULK_IN => {
                let packet = self.pending_acl.pop_front()?;

                let delivered = packet.len().min(w_length as usize);
                // TendyEmu spike edit: bounded copy for the empty-on-straddle slice.
                mmio.phys_write_bytes(buf_ptr, &packet[..delivered]);

                tracing::debug!(
                    len = delivered,
                    bytes = format!("{:02X?}", &packet[..delivered]),
                    "delivering Bluetooth ACL frame to guest"
                );

                Some(delivered as i32)
            }
            _ => Some(0),
        }
    }

    fn handle_interrupt<const SYSTEM: SystemId>(
        &mut self,
        mmio: &mut Mmio<SYSTEM>,
        vec_ptr: u32,
    ) -> Option<i32> {
        if mmio.phys_read_u8(super::vec_data(mmio, vec_ptr, 0)) != EP_INT_IN {
            return Some(0);
        }

        let event = self.next_hci_event()?;

        let buf_ptr = super::vec_data(mmio, vec_ptr, 2);
        // TendyEmu spike edit: bounded copy for the empty-on-straddle slice.
        mmio.phys_write_bytes(buf_ptr, &event);

        tracing::debug!(
            event = format!("{:02X?}", &event),
            "delivering Bluetooth HCI event to guest"
        );

        Some(event.len() as i32)
    }

    fn set_wiimote_buttons(&mut self, buttons: u16) -> bool {
        let changed = self.wiimote.set_buttons(buttons);

        if changed {
            tracing::debug!(
                buttons = format!("{buttons:#06x}"),
                "Wiimote button state changed"
            );
        }

        changed
    }

    fn set_wiimote_shake(&mut self, active: bool) {
        self.wiimote.set_shake(active);
    }

    fn set_nunchuk(&mut self, buttons: u8, stick_x: u8, stick_y: u8) -> bool {
        let changed = self.wiimote.set_nunchuk(buttons, stick_x, stick_y);

        if changed {
            tracing::debug!(
                buttons = format!("{buttons:#04x}"),
                stick_x = format!("{stick_x:#04x}"),
                stick_y = format!("{stick_y:#04x}"),
                "Nunchuk state changed"
            );
        }

        changed
    }

    fn set_ir_pointer(&mut self, pointer: Option<(u16, u16)>) -> bool {
        let changed = self.wiimote.set_ir_pointer(pointer);

        if changed {
            tracing::debug!(pointer = ?pointer, "IR pointer state changed");
        }

        changed
    }

    fn tick_input_report(&mut self) {
        if self.host_hid_interrupt_cid.is_none() {
            return;
        }

        self.wiimote.tick_motion();

        if !self.wiimote.report_due() {
            return;
        }

        let report = self.wiimote.make_input_report();
        self.queue_hid_input_report(report);
    }

    fn save_state(&mut self, w: &mut crate::savestate::StateWriter) {
        w.u32(self.pending_hci.len() as u32);
        for frame in &self.pending_hci {
            w.bytes(frame);
        }

        w.u32(self.pending_acl.len() as u32);
        for frame in &self.pending_acl {
            w.bytes(frame);
        }

        self.wiimote.save_state(w);

        w.bool(self.scanning);
        w.bool(self.connection_requested);
        w.bool(self.connected);

        match self.host_hid_control_cid {
            Some(cid) => {
                w.bool(true);
                w.u16(cid);
            }
            None => w.bool(false),
        }

        match self.host_hid_interrupt_cid {
            Some(cid) => {
                w.bool(true);
                w.u16(cid);
            }
            None => w.bool(false),
        }

        w.u8(self.next_l2cap_ident);
    }

    fn load_state(
        &mut self,
        r: &mut crate::savestate::StateReader<'_>,
    ) -> Result<(), crate::savestate::StateError> {
        self.pending_hci.clear();
        let hci_count = r.u32()?;
        for _ in 0..hci_count {
            self.pending_hci.push_back(r.bytes()?.to_vec());
        }

        self.pending_acl.clear();
        let acl_count = r.u32()?;
        for _ in 0..acl_count {
            self.pending_acl.push_back(r.bytes()?.to_vec());
        }

        self.wiimote.load_state(r)?;

        self.scanning = r.bool()?;
        self.connection_requested = r.bool()?;
        self.connected = r.bool()?;

        self.host_hid_control_cid = if r.bool()? { Some(r.u16()?) } else { None };
        self.host_hid_interrupt_cid = if r.bool()? { Some(r.u16()?) } else { None };

        self.next_l2cap_ident = r.u8()?;

        Ok(())
    }
}

#[inline(always)]
fn push_capped(queue: &mut VecDeque<Vec<u8>>, frame: Vec<u8>) {
    if queue.len() >= MAX_PENDING_QUEUE {
        tracing::warn!(
            cap = MAX_PENDING_QUEUE,
            "Bluetooth pending queue full; dropping oldest frame"
        );
        queue.pop_front();
    }

    queue.push_back(frame);
}

// TendyEmu spike edit: RAM-end straddle coverage for the USB Bluetooth device (#269).
#[cfg(test)]
mod tests {
    use super::super::device::fresh_test_wii;
    use super::*;
    use crate::test_support::{assert_ram_intact, fresh_gamecube, seed_ram};

    /// Sentinel written over low RAM so any aliased access is visible.
    const LOW_SENTINEL: u8 = 0xA5;

    #[test]
    fn bluetooth_reply_buffers_at_ram_end_are_dropped() {
        let mut sys = fresh_gamecube();
        let tail = seed_ram(&mut sys.mmio);
        let mut bt = Bluetooth::new(WIIMOTE_ADDR, SensorBarPosition::Below);

        // vec[0] = endpoint byte, vec[1] = length pointer, vec[2] = reply buffer.
        const VEC: u32 = 0x1000;
        sys.mmio.phys_write_u32(VEC, 0x1040);
        sys.mmio.phys_write_u32(VEC + 4, 1);
        sys.mmio.phys_write_u32(VEC + 8, 0x1044);
        sys.mmio.phys_write_u32(VEC + 12, 2);
        sys.mmio.phys_write_u32(VEC + 20, 8);

        // Bulk IN: 8-byte ACL reply whose buffer starts 6 bytes before RAM end.
        sys.mmio.phys_write_u8(0x1040, EP_BULK_IN);
        sys.mmio.phys_write_u16(0x1044, 8);
        sys.mmio.phys_write_u32(VEC + 16, 0x017F_FFFA);
        bt.pending_acl
            .push_back(vec![0xA1, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
        assert_eq!(bt.transfer(&mut sys.mmio, USB_BULK, VEC), Some(8));
        assert_ram_intact(&sys.mmio, &tail);

        // Interrupt IN: 4-byte HCI event whose buffer starts 2 bytes before RAM end.
        sys.mmio.phys_write_u8(0x1040, EP_INT_IN);
        sys.mmio.phys_write_u32(VEC + 16, 0x017F_FFFE);
        bt.pending_hci.push_back(vec![0x0E, 0x01, 0x02, 0x03]);
        assert_eq!(bt.transfer(&mut sys.mmio, USB_INTR, VEC), Some(4));
        assert_ram_intact(&sys.mmio, &tail);
    }

    #[test]
    fn guest_pointer_wrap_usb_control_wlength_ptr_is_rejected() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);
        // Vector 0 -> bmRequestType 0x20, vector 1 -> bRequest 0, vector 4 (wLength)
        // points at the last byte of the address space, so p + 1 would wrap.
        let vectors: [(u32, u32); 7] = [
            (0x300, 1),
            (0x301, 1),
            (0, 0),
            (0, 0),
            (0xFFFF_FFFF, 2),
            (0, 0),
            (0x320, 3),
        ];
        for (i, (data, len)) in vectors.into_iter().enumerate() {
            let off = 0x200 + i * 8;
            wii.mmio.ram[off..off + 4].copy_from_slice(&data.to_be_bytes());
            wii.mmio.ram[off + 4..off + 8].copy_from_slice(&len.to_be_bytes());
        }
        wii.mmio.ram[0x300] = 0x20;
        wii.mmio.ram[0x301] = 0x00;

        let mut bluetooth = Bluetooth::new(WIIMOTE_ADDR, SensorBarPosition::Above);
        let rc = {
            let (_starlet, mut ctx) = wii.create_device_context();
            bluetooth.ioctlv(&mut ctx, USB_CTRL, 4, 3, 0x200)
        };

        assert_eq!(rc, 0);
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }
}
