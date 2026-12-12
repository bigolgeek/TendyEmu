use crate::flipper::exi::macronix::ExiMacronix;
use crate::gekko::IPL_RESET_VECTOR;
use crate::scheduler::Scheduler;
use crate::system::{GC, System};
use image::Executable;

pub type GameCube = System<{ GC }>;

impl GameCube {
    pub fn new(entrypoint: u32) -> Self {
        Self::with_scheduler(entrypoint, Scheduler::new_gamecube())
    }

    pub fn with_image(exe: &impl Executable) -> Self {
        let mut emulator = GameCube::new(exe.entry_point());
        emulator.load_image(exe);
        emulator
    }

    // TendyEmu spike edit: `with_ipl_hle` is deleted with the unlicensed IPL stub it
    // loaded. Disc boots go through `crate::boot::boot_dol_from_dvd` -> `with_image`.

    pub fn with_ipl(ipl: &[u8], skip: bool) -> Self {
        // Text Sections (1):
        // | idx | offset     | vaddr      | size       | end        |
        // |-----|------------|------------|------------|------------|
        // | 0   | 0x00000100 | 0x81300000 | 0x001FF7E0 | 0x814FF7E0 |
        // Data Sections (0):
        // | idx | offset | vaddr | size | end |
        // |-----|--------|-------|------|-----|
        // Entry point: 0x81300000
        // BSS: 0x00000000 - 0x00000000 (size: 0x00000000)
        // => BS2 DOL, does not apply to the actual IPL here!!

        let mut ipl = ipl.to_vec();
        if skip {
            crate::ipl::apply_skip_patch(&mut ipl);
        }

        let mut emulator = GameCube::new(IPL_RESET_VECTOR);
        emulator.gekko.msr.set_ip(true);
        emulator.mmio.ipl = ipl.clone();
        emulator.exi.attach_device(
            ExiMacronix::CHANNEL,
            ExiMacronix::DEVICE,
            Box::new(ExiMacronix::new(ipl)),
        );
        // TODO: this makes 0x8130107C (NTSC BS2) exit the DVD state machine
        // as it forces it to enter "state 19"
        emulator.open_cover();
        emulator
    }
}
