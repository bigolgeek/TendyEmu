// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/.
//! The V810's hardware interrupt sources and their exception codes (`02-virtual-boy.md` §2).
//!
//! The low nibble of each code is zero; the level in bits 4-7 is what `request_interrupt`
//! compares against the PSW's interrupt level.

#[allow(dead_code)]
pub enum InterruptRequest {
    GamePad,
    TimerZero,
    GamePak,
    Communication,
    VIP,
}

impl InterruptRequest {
    pub fn code(&self) -> usize {
        match self {
            Self::VIP => 0xFE40,
            Self::Communication => 0xFE30,
            Self::GamePak => 0xFE20,
            Self::TimerZero => 0xFE10,
            Self::GamePad => 0xFE00,
        }
    }
}
