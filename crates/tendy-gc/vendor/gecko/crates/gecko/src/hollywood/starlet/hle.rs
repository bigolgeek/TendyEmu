mod device;
pub mod di;
pub mod es;
pub mod fs;
pub mod net;
pub mod sdio;
pub mod stm;
pub mod sysconf;
pub mod usb;

use self::fs::host::HostBackedFile;
use crate::System;
use crate::hollywood::ipc::{
    IOS_CLOSE, IOS_IOCTL, IOS_IOCTLV, IOS_OPEN, IOS_READ, IOS_SEEK, IOS_WRITE,
};
use crate::hollywood::regs::ArmMsg;
use crate::scheduler::microseconds_to_cycles;
use crate::system::SystemId;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

pub use device::{DeviceContext, IPC_EINVAL, IPC_ENOENT, IPC_HUNG, IosDevice};
pub(crate) use device::{vec_data, vec_len, vec_lens_match};

const WIIMOTE_DEVICE_PATH: &str = "/dev/usb/oh1/57e/305";

// As per zayd. Tuned at GC clock (486 MHz, ~20 us).
const FINALIZE_DELAY_US: u64 = 20;
// Give the CPU breathing room between back-to-back IPC IRQs so other interrupt
// sources (DSP) actually get serviced. The BT stub's "no events" replies
// would otherwise hammer the IPC handler nonstop and starve the DSP IRQ.
const ACK_TO_NEXT_DELAY_US: u64 = 100;

const DEVICE_STATE_CAPACITY: usize = 256;

pub enum PendingResponse {
    Reply { cmd_paddr: u32, result: i32 },
    // A bare ACK without a reply, e.g. the second ACK of an IOS reload.
    Ack,
}

// Savestate encoding of `PendingResponse::Ack`, never a real IPC result.
const SAVED_ACK_RESULT: i32 = i32::MIN + 1;

/// Backing storage for an open fd. Control devices share state across fds via
/// a path key into the registry; host backed files own their device instance
/// directly so each fd has its own cursor.
enum FdEntry {
    Shared(String),
    Owned {
        path: String,
        dev: Box<dyn IosDevice>,
    },
}

pub struct StarletHle {
    devices: HashMap<String, Box<dyn IosDevice>>,
    handles: HashMap<i32, FdEntry>,
    next_fd: i32,
    pub pending: VecDeque<PendingResponse>,
    pub host_fs_root: PathBuf,
    delivery_scheduled: bool,
}

impl StarletHle {
    pub fn new() -> Self {
        StarletHle {
            devices: HashMap::new(),
            handles: HashMap::new(),
            next_fd: 1,
            pending: VecDeque::new(),
            host_fs_root: crate::paths::fs_root(),
            delivery_scheduled: false,
        }
    }

    /// Install a device at `path`. Replaces any existing registration.
    pub fn register(&mut self, path: &str, dev: Box<dyn IosDevice>) {
        self.devices.insert(path.to_owned(), dev);
    }

    /// Allocate a fresh fd bound to a registered (shared) device path.
    pub fn allocate_fd(&mut self, path: &str) -> i32 {
        let fd = self.fresh_fd();
        self.handles.insert(fd, FdEntry::Shared(path.to_owned()));
        fd
    }

    /// Allocate a fresh fd that owns the given device instance. Used for
    /// per-open resources (host-backed real files).
    pub fn allocate_owned_fd(&mut self, path: &str, dev: Box<dyn IosDevice>) -> i32 {
        let fd = self.fresh_fd();
        self.handles.insert(
            fd,
            FdEntry::Owned {
                path: path.to_owned(),
                dev,
            },
        );
        fd
    }

    fn fresh_fd(&mut self) -> i32 {
        let fd = self.next_fd;
        self.next_fd = self.next_fd.checked_add(1).expect("StarletHle fd overflow");
        fd
    }

    pub fn device_for_path(&mut self, path: &str) -> Option<&mut Box<dyn IosDevice>> {
        self.devices.get_mut(path)
    }

    pub fn device_for_fd(&mut self, fd: i32) -> Option<&mut dyn IosDevice> {
        let path = match self.handles.get(&fd)? {
            FdEntry::Shared(p) => Some(p.clone()),
            FdEntry::Owned { .. } => None,
        };

        if let Some(path) = path {
            return self
                .devices
                .get_mut(&path)
                .map(|b| b.as_mut() as &mut dyn IosDevice);
        }

        match self.handles.get_mut(&fd)? {
            FdEntry::Owned { dev, .. } => Some(dev.as_mut()),
            FdEntry::Shared(_) => unreachable!(),
        }
    }

    pub fn device_path_for_fd(&self, fd: i32) -> Option<String> {
        match self.handles.get(&fd)? {
            FdEntry::Shared(path) | FdEntry::Owned { path, .. } => Some(path.clone()),
        }
    }

    pub fn set_wiimote_buttons(&mut self, buttons: u16) -> bool {
        self.devices
            .get_mut(WIIMOTE_DEVICE_PATH)
            .is_some_and(|dev| dev.set_wiimote_buttons(buttons))
    }

    pub fn set_wiimote_shake(&mut self, active: bool) {
        if let Some(dev) = self.devices.get_mut(WIIMOTE_DEVICE_PATH) {
            dev.set_wiimote_shake(active);
        }
    }

    pub fn set_widescreen(&mut self, widescreen: bool) {
        if let Some(dev) = self.devices.get_mut("/shared2/sys/SYSCONF") {
            dev.set_widescreen(widescreen);
        }
    }

    pub fn set_wiimote_options(&mut self, attached: bool, sideways: bool) {
        if let Some(dev) = self.devices.get_mut(WIIMOTE_DEVICE_PATH) {
            dev.set_wiimote_options(attached, sideways);
        }
    }

    pub fn set_wiimote_accel(&mut self, accel: Option<[f32; 3]>) {
        if let Some(dev) = self.devices.get_mut(WIIMOTE_DEVICE_PATH) {
            dev.set_wiimote_accel(accel);
        }
    }

    pub fn wiimote_rumble(&self) -> bool {
        self.devices
            .get(WIIMOTE_DEVICE_PATH)
            .is_some_and(|dev| dev.wiimote_rumble())
    }

    pub fn set_nunchuk(&mut self, buttons: u8, stick_x: u8, stick_y: u8) -> bool {
        self.devices
            .get_mut(WIIMOTE_DEVICE_PATH)
            .is_some_and(|dev| dev.set_nunchuk(buttons, stick_x, stick_y))
    }

    pub fn set_ir_pointer(&mut self, pointer: Option<(u16, u16)>) -> bool {
        self.devices
            .get_mut(WIIMOTE_DEVICE_PATH)
            .is_some_and(|dev| dev.set_ir_pointer(pointer))
    }

    pub fn tick_wiimote(&mut self) {
        if let Some(dev) = self.devices.get_mut(WIIMOTE_DEVICE_PATH) {
            dev.tick_input_report();
        }
    }

    /// Drop an fd. Calls `close` on the underlying device first; for owned
    /// fds the device is dropped after close.
    pub fn close_fd(&mut self, fd: i32, ctx: &mut DeviceContext<'_>) -> i32 {
        let Some(entry) = self.handles.remove(&fd) else {
            return IPC_EINVAL;
        };

        match entry {
            FdEntry::Owned { mut dev, .. } => dev.close(ctx),
            FdEntry::Shared(path) => match self.devices.get_mut(&path) {
                Some(dev) => dev.close(ctx),
                None => IPC_EINVAL,
            },
        }
    }
}

impl System<{ crate::WII }> {
    fn reload_ios(&mut self, imv: &crate::wii::ios::MemoryValues) {
        // Refresh IOS memory without rerunning the disc boot
        // setup, which would overwrite the running loader's state.
        Self::write_ios_low_memory(self, imv);

        self.scheduler.cancel(crate::scheduler::Handler::IpcDeliver);

        let fs_root = self.starlet.hle_mut().host_fs_root.clone();
        let sysconf = self
            .starlet
            .hle_mut()
            .devices
            .remove("/shared2/sys/SYSCONF");
        *self.starlet.hle_mut() = StarletHle::new();
        self.starlet.hle_mut().host_fs_root = fs_root;

        self.starlet.hle_mut().initialize_devices();

        if let Some(sysconf) = sysconf {
            self.starlet
                .hle_mut()
                .register("/shared2/sys/SYSCONF", sysconf);
        }

        tracing::debug!(ios = imv.ios_number, "IOS reloaded");
    }

    fn create_device_context(&mut self) -> (&mut StarletHle, DeviceContext<'_>) {
        (
            self.starlet.hle_mut(),
            DeviceContext {
                mmio: &mut self.mmio,
                scheduler: &mut self.scheduler,
                di: &mut self.di,
                sd_card: &mut self.sd_card,
                pi: &mut self.pi,
                device_path: "<unbound>".to_owned(),
                reload_ios: None,
            },
        )
    }
}

pub(super) fn on_ppc_request<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    let cmd_paddr = sys.hollywood.ipc.ppcmsg.raw();
    sys.hollywood.ipc.ppcctrl = sys.hollywood.ipc.ppcctrl.with_execute(false);
    tracing::debug!(
        cmd_paddr = format!("{cmd_paddr:#010X}"),
        "PPC launched IPC command"
    );
    self::dispatch_command(sys, cmd_paddr);
}

fn dispatch_command<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>, cmd_paddr: u32) {
    assert!(
        SYSTEM == crate::WII,
        "Starlet dispatch reached on non-Wii system"
    );

    let wii: &mut crate::Wii = unsafe { ::core::mem::transmute(sys) };

    let (result, reload_ios) = self::process_command(wii, cmd_paddr);
    if let Some(imv) = reload_ios {
        self::deliver_ack(wii);
        wii.reload_ios(imv);
        // libogc's relaunch request waits for two ACKs. Queue the second one separately so the PPC can observe and
        // clear the first.
        wii.starlet
            .hle_mut()
            .pending
            .push_back(PendingResponse::Ack);
        self::ensure_delivery_scheduled(wii, ACK_TO_NEXT_DELAY_US);
        return;
    }

    if result == IPC_HUNG {
        self::deliver_ack(wii);
        return;
    }

    wii.starlet
        .hle_mut()
        .pending
        .push_back(PendingResponse::Reply { cmd_paddr, result });

    self::ensure_delivery_scheduled(wii, FINALIZE_DELAY_US);
}

pub(super) fn schedule_drain<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    self::ensure_delivery_scheduled::<SYSTEM>(sys, ACK_TO_NEXT_DELAY_US);
}

fn ensure_delivery_scheduled<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>, delay_us: u64) {
    if sys.starlet.hle_mut().delivery_scheduled {
        return;
    }

    sys.starlet.hle_mut().delivery_scheduled = true;
    sys.scheduler.schedule_in(
        microseconds_to_cycles(SYSTEM, delay_us),
        crate::scheduler::Handler::IpcDeliver,
    );
}

fn process_command(
    wii: &mut crate::Wii,
    cmd_paddr: u32,
) -> (i32, Option<&'static crate::wii::ios::MemoryValues>) {
    use self::fs::FS_ENOENT;

    let cmd = wii.mmio.phys_read_u32(cmd_paddr);

    // TendyEmu spike edit: reject an IPC message block whose field offsets would wrap past
    // 32 bits instead of aliasing low memory (each command reads at most its last field).
    let last_offset = match cmd {
        IOS_IOCTL => 0x1C,
        IOS_IOCTLV => 0x18,
        IOS_OPEN | IOS_READ | IOS_WRITE | IOS_SEEK => 0x10,
        _ => 0x08,
    };
    if cmd_paddr.checked_add(last_offset).is_none() {
        return (IPC_EINVAL, None);
    }

    let fd = wii.mmio.phys_read_u32(cmd_paddr + 0x08) as i32;

    self::sync_ios_buffers(wii, cmd_paddr, cmd);

    let (starlet, mut ctx) = wii.create_device_context();

    let result = match cmd {
        IOS_OPEN => {
            let path_ptr = ctx.mmio.phys_read_u32(cmd_paddr + 0x0C);
            let mode = ctx.mmio.phys_read_u32(cmd_paddr + 0x10);
            let path = self::read_c_string(&mut ctx, path_ptr);

            let fd = if let Some(dev) = starlet.device_for_path(&path) {
                ctx.device_path = path.clone();
                let rc = dev.open(&mut ctx, mode);
                if rc >= 0 {
                    starlet.allocate_fd(&path)
                } else {
                    rc
                }
            } else if let Some(real) = HostBackedFile::try_open(&starlet.host_fs_root, &path, mode)
            {
                starlet.allocate_owned_fd(&path, Box::new(real))
            } else {
                let rc = if path.starts_with("/dev/") {
                    IPC_ENOENT
                } else {
                    FS_ENOENT
                };
                tracing::debug!(%path, rc, "IOS_Open: not found");
                rc
            };
            tracing::debug!(%path, mode, fd, "IOS_Open");

            fd
        }
        IOS_CLOSE => {
            let device_path = self::bind_fd_context(starlet, &mut ctx, fd);

            tracing::debug!(fd, device = device_path.as_str(), "IOS_Close");
            starlet.close_fd(fd, &mut ctx)
        }
        IOS_READ => {
            let out_ptr = ctx.mmio.phys_read_u32(cmd_paddr + 0x0C);
            let out_len = ctx.mmio.phys_read_u32(cmd_paddr + 0x10);
            let device_path = self::bind_fd_context(starlet, &mut ctx, fd);

            tracing::debug!(
                fd,
                device = device_path.as_str(),
                out_ptr = format!("{out_ptr:#010X}"),
                out_len,
                "IOS_Read"
            );

            match starlet.device_for_fd(fd) {
                Some(dev) => dev.read(&mut ctx, out_ptr, out_len),
                None => IPC_EINVAL,
            }
        }
        IOS_WRITE => {
            let in_ptr = ctx.mmio.phys_read_u32(cmd_paddr + 0x0C);
            let in_len = ctx.mmio.phys_read_u32(cmd_paddr + 0x10);
            let device_path = self::bind_fd_context(starlet, &mut ctx, fd);

            tracing::debug!(
                fd,
                device = device_path.as_str(),
                in_ptr = format!("{in_ptr:#010X}"),
                in_len,
                "IOS_Write"
            );

            match starlet.device_for_fd(fd) {
                Some(dev) => dev.write(&mut ctx, in_ptr, in_len),
                None => IPC_EINVAL,
            }
        }
        IOS_SEEK => {
            let offset = ctx.mmio.phys_read_u32(cmd_paddr + 0x0C) as i32;
            let whence = ctx.mmio.phys_read_u32(cmd_paddr + 0x10) as i32;
            let device_path = self::bind_fd_context(starlet, &mut ctx, fd);

            tracing::debug!(
                fd,
                device = device_path.as_str(),
                offset,
                whence,
                "IOS_Seek"
            );

            match starlet.device_for_fd(fd) {
                Some(dev) => dev.seek(&mut ctx, offset, whence),
                None => IPC_EINVAL,
            }
        }
        IOS_IOCTL => {
            let ioctl_cmd = ctx.mmio.phys_read_u32(cmd_paddr + 0x0C);
            let in_ptr = ctx.mmio.phys_read_u32(cmd_paddr + 0x10);
            let in_len = ctx.mmio.phys_read_u32(cmd_paddr + 0x14);
            let out_ptr = ctx.mmio.phys_read_u32(cmd_paddr + 0x18);
            let out_len = ctx.mmio.phys_read_u32(cmd_paddr + 0x1C);
            let device_path = self::bind_fd_context(starlet, &mut ctx, fd);

            tracing::debug!(
                fd,
                device = device_path.as_str(),
                ioctl_cmd = format!("{ioctl_cmd:#010X}"),
                in_ptr = format!("{in_ptr:#010X}"),
                in_len,
                out_ptr = format!("{out_ptr:#010X}"),
                out_len,
                "IOS_Ioctl"
            );

            match starlet.device_for_fd(fd) {
                Some(dev) => dev.ioctl(&mut ctx, ioctl_cmd, in_ptr, in_len, out_ptr, out_len),
                None => IPC_EINVAL,
            }
        }
        IOS_IOCTLV => {
            let ioctl_cmd = ctx.mmio.phys_read_u32(cmd_paddr + 0x0C);
            let in_count = ctx.mmio.phys_read_u32(cmd_paddr + 0x10);
            let io_count = ctx.mmio.phys_read_u32(cmd_paddr + 0x14);
            let vec_ptr = ctx.mmio.phys_read_u32(cmd_paddr + 0x18);
            let device_path = self::bind_fd_context(starlet, &mut ctx, fd);

            tracing::debug!(
                fd,
                device = device_path.as_str(),
                ioctl_cmd = format!("{ioctl_cmd:#010X}"),
                "IOS_Ioctlv"
            );

            match starlet.device_for_fd(fd) {
                Some(dev) => dev.ioctlv(&mut ctx, ioctl_cmd, in_count, io_count, vec_ptr),
                None => IPC_EINVAL,
            }
        }
        other => {
            tracing::error!(cmd = other, "unimplemented IOS command");
            IPC_EINVAL
        }
    };

    (result, ctx.reload_ios)
}

fn sync_ios_buffers(wii: &mut crate::Wii, cmd_paddr: u32, cmd: u32) {
    if !wii.mmio.has_deferred_efb_writebacks() {
        return;
    }

    // TendyEmu spike edit: command-block fields whose offsets would wrap past 32 bits are
    // dropped instead of aliasing low memory.
    let arg = |wii: &crate::Wii, offset: u32| -> Option<u32> {
        cmd_paddr
            .checked_add(offset)
            .map(|addr| wii.mmio.phys_read_u32(addr))
    };

    match cmd {
        IOS_READ | IOS_WRITE => {
            let (Some(ptr), Some(len)) = (arg(wii, 0x0C), arg(wii, 0x10)) else {
                return;
            };
            wii.sync_deferred_efb_writeback(ptr, len as usize);
        }
        IOS_IOCTL => {
            let (Some(in_ptr), Some(in_len), Some(out_ptr), Some(out_len)) = (
                arg(wii, 0x10),
                arg(wii, 0x14),
                arg(wii, 0x18),
                arg(wii, 0x1C),
            ) else {
                return;
            };
            wii.sync_deferred_efb_writeback(in_ptr, in_len as usize);
            wii.sync_deferred_efb_writeback(out_ptr, out_len as usize);
        }
        IOS_IOCTLV => {
            let (Some(in_count), Some(io_count), Some(vec_ptr)) =
                (arg(wii, 0x10), arg(wii, 0x14), arg(wii, 0x18))
            else {
                return;
            };
            let Some(vector_bytes) = in_count
                .checked_add(io_count)
                .and_then(|n| n.checked_mul(8))
            else {
                return;
            };

            wii.sync_deferred_efb_writeback(vec_ptr, vector_bytes as usize);

            for offset in (0..vector_bytes).step_by(8) {
                // TendyEmu spike edit: a vector-table entry address that would wrap past
                // 32 bits reads as unmapped and is skipped instead of aliasing low memory.
                let Some(entry) = vec_ptr.checked_add(offset) else {
                    break;
                };
                let Some(len_entry) = entry.checked_add(4) else {
                    break;
                };
                let addr = wii.mmio.phys_read_u32(entry);
                let len = wii.mmio.phys_read_u32(len_entry);
                wii.sync_deferred_efb_writeback(addr, len as usize);
            }
        }
        _ => {}
    }
}

fn read_c_string(ctx: &mut DeviceContext<'_>, paddr: u32) -> String {
    let mut bytes = Vec::with_capacity(64);

    for i in 0..64 {
        // TendyEmu spike edit: a string address that would wrap past 32 bits reads as
        // unmapped (NUL), ending the string instead of aliasing low memory.
        let Some(addr) = paddr.checked_add(i) else {
            break;
        };
        let b = ctx.mmio.phys_read_u8(addr);
        if b == 0 {
            break;
        }

        bytes.push(b);
    }

    String::from_utf8_lossy(&bytes).into_owned()
}

fn bind_fd_context(starlet: &StarletHle, ctx: &mut DeviceContext<'_>, fd: i32) -> String {
    let device_path = starlet
        .device_path_for_fd(fd)
        .unwrap_or_else(|| "<invalid>".to_owned());
    ctx.device_path = device_path.clone();
    device_path
}

pub(super) fn deliver_pending<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    sys.starlet.hle_mut().delivery_scheduled = false;

    let ppcctrl = &sys.hollywood.ipc.ppcctrl;
    let busy = match sys.starlet.hle_mut().pending.front() {
        Some(PendingResponse::Ack) => ppcctrl.arm_response() || ppcctrl.arm_post_ack(),
        _ => ppcctrl.arm_response(),
    };
    if busy {
        tracing::trace!(
            queue_len = sys.starlet.hle_mut().pending.len(),
            "deliver_pending: waiting for PPC to consume the previous IPC signal"
        );

        if !sys.starlet.hle_mut().pending.is_empty() {
            self::ensure_delivery_scheduled::<SYSTEM>(sys, ACK_TO_NEXT_DELAY_US);
        }

        return;
    }

    let Some(p) = sys.starlet.hle_mut().pending.pop_front() else {
        tracing::trace!("deliver_pending: queue empty");
        return;
    };

    match p {
        PendingResponse::Reply { cmd_paddr, result } => {
            tracing::trace!(
                cmd_paddr = format!("{cmd_paddr:#010X}"),
                result,
                remaining = sys.starlet.hle_mut().pending.len(),
                "deliver_pending"
            );
            self::deliver_response(sys, cmd_paddr, result);
        }
        PendingResponse::Ack => {
            tracing::trace!(
                remaining = sys.starlet.hle_mut().pending.len(),
                "deliver_pending: ack"
            );
            self::deliver_ack(sys);
        }
    }

    if !sys.starlet.hle_mut().pending.is_empty() {
        self::ensure_delivery_scheduled::<SYSTEM>(sys, ACK_TO_NEXT_DELAY_US);
    }
}

impl StarletHle {
    pub fn save_state(&mut self, w: &mut crate::savestate::StateWriter) {
        w.i32(self.next_fd);
        w.bool(self.delivery_scheduled);

        w.u32(self.pending.len() as u32);
        for response in &self.pending {
            let (cmd_paddr, result) = match *response {
                PendingResponse::Reply { cmd_paddr, result } => (cmd_paddr, result),
                PendingResponse::Ack => (0, SAVED_ACK_RESULT),
            };
            w.u32(cmd_paddr);
            w.i32(result);
        }

        let mut devices: Vec<_> = self.devices.iter_mut().collect();
        devices.sort_by(|a, b| a.0.cmp(b.0));

        w.u32(devices.len() as u32);
        for (path, dev) in devices {
            w.str(path);

            let mut inner = crate::savestate::StateWriter::with_capacity(DEVICE_STATE_CAPACITY);
            dev.save_state(&mut inner);
            w.bytes(&inner.into_inner());
        }

        let mut handles: Vec<_> = self.handles.iter_mut().collect();
        handles.sort_by_key(|(fd, _)| **fd);

        w.u32(handles.len() as u32);
        for (fd, entry) in handles {
            w.i32(*fd);
            match entry {
                FdEntry::Shared(path) => {
                    w.u8(0);
                    w.str(path);
                }
                FdEntry::Owned { path, dev } => {
                    w.u8(1);
                    w.str(path);

                    let (mode, offset) = dev.host_file_state().unwrap_or((0, 0));
                    w.u32(mode);
                    w.u64(offset);
                }
            }
        }
    }

    pub fn load_state(
        &mut self,
        r: &mut crate::savestate::StateReader<'_>,
    ) -> Result<(), crate::savestate::StateError> {
        self.next_fd = r.i32()?;
        self.delivery_scheduled = r.bool()?;

        self.pending.clear();
        let pending_count = r.u32()?;
        for _ in 0..pending_count {
            let (cmd_paddr, result) = (r.u32()?, r.i32()?);
            self.pending.push_back(match result {
                SAVED_ACK_RESULT => PendingResponse::Ack,
                _ => PendingResponse::Reply { cmd_paddr, result },
            });
        }

        let device_count = r.u32()?;
        for _ in 0..device_count {
            let path = r.str()?;
            let payload = r.bytes()?;

            let Some(dev) = self.devices.get_mut(&path) else {
                return Err(crate::savestate::StateError::Corrupt(
                    "savestate references an unregistered IOS device",
                ));
            };

            let mut inner = crate::savestate::StateReader::new(payload);
            dev.load_state(&mut inner)?;
        }

        self.handles.clear();
        let handle_count = r.u32()?;
        for _ in 0..handle_count {
            let fd = r.i32()?;
            match r.u8()? {
                0 => {
                    self.handles.insert(fd, FdEntry::Shared(r.str()?));
                }
                1 => {
                    let path = r.str()?;
                    let mode = r.u32()?;
                    let offset = r.u64()?;

                    match HostBackedFile::reopen(&self.host_fs_root, &path, mode, offset) {
                        Some(dev) => {
                            self.handles.insert(
                                fd,
                                FdEntry::Owned {
                                    path,
                                    dev: Box::new(dev),
                                },
                            );
                        }
                        None => {
                            tracing::warn!(
                                path,
                                "savestate: failed to reopen NAND file, dropping fd"
                            );
                        }
                    }
                }
                _ => return Err(crate::savestate::StateError::Corrupt("bad fd entry tag")),
            }
        }

        Ok(())
    }
}

impl StarletHle {
    pub(super) fn initialize_devices(&mut self) {
        let fs_root = self.host_fs_root.clone();
        fs::nand::ensure_skeleton(&fs_root);
        fs::nand::ensure_wc24_files(&fs_root);

        self.register("/dev/stm/immediate", Box::new(stm::Immediate));
        self.register("/dev/stm/eventhook", Box::new(stm::EventHook));
        self.register("/dev/fs", Box::new(fs::FileSystem::new(fs_root.clone())));
        self.register(
            "/shared2/sys/SYSCONF",
            Box::new(sysconf::SysConf::new(&fs_root)),
        );
        self.register("/dev/di", Box::new(di::DiskInterface::new()));
        self.register("/dev/es", Box::new(es::ETicketServices));
        for path in ["/dev/net/kd/request", "/dev/net/kd/time"] {
            self.register(path, Box::new(net::Wc24::new(&fs_root)));
        }
        self.register(
            WIIMOTE_DEVICE_PATH,
            Box::new(usb::Bluetooth::new(usb::WIIMOTE_ADDR, sysconf::SENSOR_BAR)),
        );
        self.register("/dev/sdio/slot0", Box::new(sdio::SdCard));
    }
}

fn deliver_response<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>, cmd_paddr: u32, result: i32) {
    // TendyEmu spike edit: a reply block whose field offsets would wrap past 32 bits is
    // dropped instead of aliasing low memory.
    let (Some(reply_addr), Some(cmd_type_addr)) =
        (cmd_paddr.checked_add(0x04), cmd_paddr.checked_add(0x08))
    else {
        tracing::debug!(
            cmd_paddr = format!("{cmd_paddr:#010X}"),
            "deliver_response: wrapped reply address"
        );
        return;
    };
    let cmd_type = sys.mmio.phys_read_u32(cmd_paddr);
    sys.mmio.phys_write_u32(reply_addr, result as u32);
    sys.mmio.phys_write_u32(cmd_type_addr, cmd_type);
    sys.hollywood.ipc.armmsg = ArmMsg::from_raw(cmd_paddr);
    sys.hollywood.ipc.ppcctrl = sys
        .hollywood
        .ipc
        .ppcctrl
        .with_arm_response(true)
        .with_arm_post_ack(true);
    tracing::debug!(
        cmd_paddr = format!("{cmd_paddr:#010X}"),
        cmd_type,
        result,
        irq_mask = sys.hollywood.irq.mask.raw(),
        "deliver_response: posting reply"
    );
    crate::hollywood::irq::assert_ipc(sys);
}

fn deliver_ack<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    sys.hollywood.ipc.ppcctrl = sys.hollywood.ipc.ppcctrl.with_arm_post_ack(true);
    tracing::debug!("deliver_ack: relaunch without reply");
    crate::hollywood::irq::assert_ipc(sys);
}

impl StarletHle {
    pub(super) fn prepare_disc_boot(&mut self, game_code: [u8; 4], title_id: u64) {
        fs::nand::sync_setting_txt(&self.host_fs_root, game_code);

        let fs_root = self.host_fs_root.clone();
        self.register(
            "/shared2/sys/SYSCONF",
            Box::new(sysconf::SysConf::for_game_code(&fs_root, game_code)),
        );

        // Create the booting title's content/data dirs so saves can be written.
        fs::nand::ensure_title_dirs(&self.host_fs_root, title_id);
    }
}

#[cfg(test)]
mod tests {
    use super::device::fresh_test_wii;
    use super::*;

    /// Sentinel written over low RAM so any aliased access is visible.
    const LOW_SENTINEL: u8 = 0xA5;

    #[test]
    fn guest_pointer_wrap_command_block_is_rejected() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);

        // The IPC message block address is guest controlled (IPC PPCMSG). A pointer near the
        // top of the 32-bit space makes every command field offset wrap.
        let (result, _) = process_command(&mut wii, 0xFFFF_FFFF);

        assert_eq!(result, IPC_EINVAL);
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }

    #[test]
    fn guest_pointer_wrap_sync_command_args_are_dropped() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);
        wii.mmio.defer_efb_writeback(0x1000, 4);

        // READ reads its pointer/length at +0x0C/+0x10 and IOCTL its four fields at
        // +0x10..+0x1C; both wrap for a command block address at the top of the space.
        sync_ios_buffers(&mut wii, 0xFFFF_FFF4, IOS_READ);
        sync_ios_buffers(&mut wii, 0xFFFF_FFF4, IOS_IOCTL);

        assert!(wii.mmio.has_deferred_efb_writebacks());
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }

    #[test]
    fn guest_pointer_wrap_sync_ioctlv_vector_entry_is_dropped() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);
        wii.mmio.defer_efb_writeback(0x1000, 4);

        // Two vector entries from 0xFFFF_FFF8: the second entry sits at 0x1_0000_0000.
        wii.mmio.ram[0x110..0x114].copy_from_slice(&2u32.to_be_bytes());
        wii.mmio.ram[0x114..0x118].copy_from_slice(&0u32.to_be_bytes());
        wii.mmio.ram[0x118..0x11C].copy_from_slice(&0xFFFF_FFF8u32.to_be_bytes());

        sync_ios_buffers(&mut wii, 0x100, IOS_IOCTLV);

        assert!(wii.mmio.has_deferred_efb_writebacks());
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }

    #[test]
    fn guest_pointer_wrap_sync_ioctlv_vector_length_is_dropped() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);
        wii.mmio.defer_efb_writeback(0x1000, 4);

        // One vector entry at 0xFFFF_FFFC: its length word at +4 wraps past 32 bits.
        wii.mmio.ram[0x110..0x114].copy_from_slice(&1u32.to_be_bytes());
        wii.mmio.ram[0x114..0x118].copy_from_slice(&0u32.to_be_bytes());
        wii.mmio.ram[0x118..0x11C].copy_from_slice(&0xFFFF_FFFCu32.to_be_bytes());

        sync_ios_buffers(&mut wii, 0x100, IOS_IOCTLV);

        assert!(wii.mmio.has_deferred_efb_writebacks());
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }

    #[test]
    fn guest_pointer_wrap_open_path_pointer_is_refused() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);
        wii.mmio.ram[0x100..0x104].copy_from_slice(&IOS_OPEN.to_be_bytes());
        wii.mmio.ram[0x10C..0x110].copy_from_slice(&0xFFFF_FFFFu32.to_be_bytes());

        let (result, _) = process_command(&mut wii, 0x100);

        assert_eq!(result, fs::FS_ENOENT);
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }

    #[test]
    fn guest_pointer_wrap_deliver_response_reply_is_dropped() {
        let mut wii = fresh_test_wii();
        wii.mmio.ram[..64].fill(LOW_SENTINEL);

        // A reply block at 0xFFFF_FFFC puts the result word at 0x1_0000_0000 and one at
        // 0xFFFF_FFF8 puts the command-type word there.
        deliver_response(&mut wii, 0xFFFF_FFFC, IPC_EINVAL);
        deliver_response(&mut wii, 0xFFFF_FFF8, IPC_EINVAL);

        assert!(!wii.hollywood.ipc.ppcctrl.arm_response());
        assert_eq!(wii.hollywood.ipc.armmsg.raw(), 0);
        assert!(wii.mmio.ram[..64].iter().all(|&b| b == LOW_SENTINEL));
    }
}
