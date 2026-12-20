use crate::dvd::DvdInterface;
use crate::flipper::pi::ProcessorInterface;
use crate::mmio::Mmio;
use crate::scheduler::Scheduler;
use crate::sdcard::SdCard;
use crate::system::{SystemId, WII};

pub const IPC_EINVAL: i32 = -4;
pub const IPC_ENOENT: i32 = -6;

pub const IPC_HUNG: i32 = i32::MIN;

pub struct DeviceContext<'a> {
    pub mmio: &'a mut Mmio<{ WII }>,
    pub scheduler: &'a mut Scheduler<{ WII }>,
    pub di: &'a mut DvdInterface,
    pub sd_card: &'a mut SdCard,
    pub pi: &'a mut ProcessorInterface,
    pub device_path: String,
    pub reload_ios: Option<&'static crate::wii::ios::MemoryValues>,
}

/// Guest address of ioctlv vector `idx`.
#[inline(always)]
pub(crate) fn vec_data<const SYS: SystemId>(mmio: &Mmio<SYS>, vec_ptr: u32, idx: u32) -> u32 {
    // TendyEmu spike edit: a vector-table address that wraps past 32 bits is unmapped, so the
    // entry reads as the unmapped pointer 0xFFFF_FFFF instead of aliasing low memory.
    match idx
        .checked_mul(8)
        .and_then(|offset| vec_ptr.checked_add(offset))
    {
        Some(addr) => mmio.phys_read_u32(addr),
        None => u32::MAX,
    }
}

/// Length of ioctlv vector `idx`.
#[inline(always)]
pub(crate) fn vec_len<const SYS: SystemId>(mmio: &Mmio<SYS>, vec_ptr: u32, idx: u32) -> u32 {
    // TendyEmu spike edit: a wrapped vector address is unmapped, so its length reads zero and
    // the caller's size checks fail instead of aliasing low memory.
    match idx
        .checked_mul(8)
        .and_then(|offset| offset.checked_add(4))
        .and_then(|offset| vec_ptr.checked_add(offset))
    {
        Some(addr) => mmio.phys_read_u32(addr),
        None => 0,
    }
}

/// Whether the ioctlv vectors have exactly the lengths in `lens`.
pub(crate) fn vec_lens_match<const SYS: SystemId>(
    mmio: &Mmio<SYS>,
    vec_ptr: u32,
    lens: &[u32],
) -> bool {
    (0..)
        .zip(lens)
        .all(|(idx, &len)| self::vec_len(mmio, vec_ptr, idx) == len)
}

pub trait IosDevice: Send {
    fn open(&mut self, _ctx: &mut DeviceContext<'_>, _mode: u32) -> i32 {
        0
    }

    fn close(&mut self, _ctx: &mut DeviceContext<'_>) -> i32 {
        0
    }

    fn read(&mut self, ctx: &mut DeviceContext<'_>, out_ptr: u32, out_len: u32) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            out_ptr = format!("{out_ptr:#010X}"),
            out_len,
            "IOS_Read: unimplemented"
        );
        IPC_EINVAL
    }

    fn write(&mut self, ctx: &mut DeviceContext<'_>, in_ptr: u32, in_len: u32) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            in_ptr = format!("{in_ptr:#010X}"),
            in_len,
            "IOS_Write: unimplemented"
        );
        IPC_EINVAL
    }

    fn seek(&mut self, ctx: &mut DeviceContext<'_>, offset: i32, whence: i32) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            offset,
            whence,
            "IOS_Seek: unimplemented"
        );
        0
    }

    fn ioctl(
        &mut self,
        ctx: &mut DeviceContext<'_>,
        cmd: u32,
        in_ptr: u32,
        in_len: u32,
        out_ptr: u32,
        out_len: u32,
    ) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            cmd = format!("{cmd:#010X}"),
            in_buf = format!("{:02X?}", ctx.mmio.phys_slice(in_ptr, in_len as usize)),
            in_len,
            out_buf = format!("{:02X?}", ctx.mmio.phys_slice(out_ptr, out_len as usize)),
            out_len,
            "IOS_Ioctl: unimplemented"
        );
        IPC_EINVAL
    }

    fn ioctlv(
        &mut self,
        ctx: &mut DeviceContext<'_>,
        cmd: u32,
        in_count: u32,
        io_count: u32,
        vec_ptr: u32,
    ) -> i32 {
        tracing::warn!(
            device = &ctx.device_path,
            cmd = format!("{cmd:#010X}"),
            in_count,
            io_count,
            vec_ptr = format!("{vec_ptr:#010X}"),
            "IOS_Ioctlv: unimplemented"
        );
        IPC_EINVAL
    }

    fn set_wiimote_buttons(&mut self, _buttons: u16) -> bool {
        false
    }

    fn save_state(&mut self, _w: &mut crate::savestate::StateWriter) {}

    fn load_state(
        &mut self,
        _r: &mut crate::savestate::StateReader<'_>,
    ) -> Result<(), crate::savestate::StateError> {
        Ok(())
    }

    fn host_file_state(&mut self) -> Option<(u32, u64)> {
        None
    }

    fn set_wiimote_shake(&mut self, _active: bool) {}

    fn set_widescreen(&mut self, _widescreen: bool) {}

    fn set_wiimote_options(&mut self, _attached: bool, _sideways: bool) {}

    fn set_wiimote_accel(&mut self, _accel: Option<[f32; 3]>) {}

    fn wiimote_rumble(&self) -> bool {
        false
    }

    fn set_nunchuk(&mut self, _buttons: u8, _stick_x: u8, _stick_y: u8) -> bool {
        false
    }

    fn set_ir_pointer(&mut self, _pointer: Option<(u16, u16)>) -> bool {
        false
    }

    fn tick_input_report(&mut self) {}
}

/// Fresh Wii system for HLE device tests: `with_scheduler` skips `Starlet::initialize`,
/// so no host filesystem tree is created.
#[cfg(test)]
pub(super) fn fresh_test_wii() -> crate::Wii {
    crate::system::System::with_scheduler(0x8000_0000, crate::scheduler::Scheduler::new_wii())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sentinel written over low RAM so any aliased access is visible.
    const LOW_SENTINEL: u8 = 0xA5;

    #[test]
    fn guest_pointer_wrap_ioctlv_vector_lookup_reads_unmapped() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);
        wii.mmio.ram[0x100..0x104].copy_from_slice(&0x1234_5678u32.to_be_bytes());
        wii.mmio.ram[0x104..0x108].copy_from_slice(&0x40u32.to_be_bytes());

        let mmio = &wii.mmio;
        assert_eq!(vec_data(mmio, 0x100, 0), 0x1234_5678);
        assert_eq!(vec_len(mmio, 0x100, 0), 0x40);

        // Vector 1 of a table at 0xFFFF_FFF8 would sit at 0x1_0000_0000.
        assert_eq!(vec_data(mmio, 0xFFFF_FFF8, 1), u32::MAX);
        assert_eq!(vec_len(mmio, 0xFFFF_FFF8, 1), 0);
        // Vector 0's length word at 0xFFFF_FFFC + 4 wraps too.
        assert_eq!(vec_len(mmio, 0xFFFF_FFFC, 0), 0);
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }
}
