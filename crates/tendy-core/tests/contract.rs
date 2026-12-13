//! The tendy-core contract tests (DESIGN §8, #4).

use std::collections::HashSet;

use tendy_core::state::{HEADER_LEN, MAGIC, VERSION, unwrap, wrap};
use tendy_core::{
    Buttons, Capabilities, Capability, CartIdentity, DiskError, Frame, Machine, ScanError,
    StateRefusal, Stereo, Stick, SystemKind, crc32, fnv1a64,
};

#[test]
fn ten_systems_in_build_order() {
    assert_eq!(
        SystemKind::ALL,
        [
            SystemKind::Gb,
            SystemKind::Gba,
            SystemKind::Nes,
            SystemKind::Snes,
            SystemKind::N64,
            SystemKind::VirtualBoy,
            SystemKind::GameAndWatch,
            SystemKind::PokemonMini,
            SystemKind::Nds,
            SystemKind::Gc,
        ]
    );
    assert_eq!(SystemKind::VirtualBoy.tag(), *b"VB  ");
    assert_eq!(SystemKind::GameAndWatch.tag(), *b"GNW ");
    assert_eq!(SystemKind::PokemonMini.tag(), *b"PM  ");
    assert_eq!(SystemKind::Nds.tag(), *b"DS  ");
    assert_eq!(SystemKind::Gc.tag(), *b"GC  ");
    assert_eq!(SystemKind::VirtualBoy.key(), "vb");
    assert_eq!(SystemKind::GameAndWatch.key(), "gnw");
    assert_eq!(SystemKind::PokemonMini.key(), "pm");
    assert_eq!(SystemKind::Nds.key(), "ds");
    assert_eq!(SystemKind::Gc.key(), "gc");
    assert_eq!(SystemKind::VirtualBoy.display_name(), "Virtual Boy");
    assert_eq!(SystemKind::GameAndWatch.display_name(), "Game & Watch");
    assert_eq!(SystemKind::PokemonMini.display_name(), "Pokemon Mini");
    assert_eq!(SystemKind::Nds.display_name(), "Nintendo DS");
    assert_eq!(SystemKind::Gc.display_name(), "GameCube");
}

#[test]
fn system_tags_round_trip() {
    for system in SystemKind::ALL {
        assert_eq!(SystemKind::from_tag(system.tag()), Some(system));
    }
    assert_eq!(SystemKind::from_tag(*b"XXXX"), None);
}

#[test]
fn system_keys_unique() {
    let mut seen = HashSet::new();
    for system in SystemKind::ALL {
        assert!(seen.insert(system.key()), "duplicate key {}", system.key());
    }
    assert_eq!(seen.len(), SystemKind::ALL.len());
}

#[test]
fn legacy_magics_unique() {
    let mut seen = HashSet::new();
    for system in SystemKind::ALL {
        if let Some(magic) = system.legacy_state_magic() {
            assert!(seen.insert(magic));
        }
    }
    assert_eq!(seen.len(), 4);
    for system in [
        SystemKind::N64,
        SystemKind::VirtualBoy,
        SystemKind::GameAndWatch,
        SystemKind::PokemonMini,
        SystemKind::Nds,
        SystemKind::Gc,
    ] {
        assert_eq!(system.legacy_state_magic(), None);
    }
}

#[test]
fn buttons_bits_distinct() {
    let mut seen = 0u32;
    for (button, name) in Buttons::ALL {
        assert_eq!(button.0.count_ones(), 1, "{name} must be exactly one bit");
        assert_eq!(seen & button.0, 0, "{name} repeats a bit");
        seen |= button.0;
    }
    assert_eq!(seen.count_ones(), Buttons::ALL.len() as u32);
    assert_eq!(Buttons::ALL.len(), 21);
    assert_eq!(Buttons::R_UP, Buttons(1 << 17));
    assert_eq!(Buttons::R_DOWN, Buttons(1 << 18));
    assert_eq!(Buttons::R_LEFT, Buttons(1 << 19));
    assert_eq!(Buttons::R_RIGHT, Buttons(1 << 20));
    assert_eq!(Stick::default(), Stick { x: 0, y: 0 });
}

#[test]
fn capabilities_with_has() {
    let all = [
        Capability::ChannelMask,
        Capability::Cheats,
        Capability::SgbBorder,
        Capability::SgbSound,
        Capability::BootRom,
        Capability::Palettes,
        Capability::LcdFilter,
        Capability::Link,
        Capability::Tilt,
        Capability::DiskSwap,
        Capability::Debugger,
        Capability::Trace,
        Capability::MemoryView,
        Capability::Movies,
        Capability::Tas,
        Capability::RunAhead,
        Capability::HdPacks,
        Capability::CrtNtsc,
        Capability::Shaders,
        Capability::RetroAchievements,
        Capability::NsfPlayer,
        Capability::VsSystem,
        Capability::AnalogStick,
        Capability::FourPlayers,
        Capability::Rumble,
        Capability::ControllerPak,
        Capability::MemoryCard,
        Capability::Stereo3d,
        Capability::Touchscreen,
        Capability::DualScreen,
        Capability::Microphone,
        Capability::CardScan,
        Capability::DiskImage,
    ];
    assert_eq!(all.len(), 33);
    assert_eq!(Capability::Stereo3d as u8, 27);
    assert_eq!(Capability::DiskImage as u8, 32);
    assert_eq!(Capabilities::default(), Capabilities::NONE);
    // Bit 32 is the last capability and needs a 64-bit mask; a `u32` would lose it silently.
    assert_eq!(Capabilities::NONE.with(Capability::DiskImage).0, 1 << 32);
    assert!(
        Capabilities::NONE
            .with(Capability::DiskImage)
            .has(Capability::DiskImage)
    );
    for (i, cap) in all.iter().enumerate() {
        let caps = Capabilities::NONE.with(*cap);
        assert!(caps.has(*cap));
        for (j, other) in all.iter().enumerate() {
            if i != j {
                assert!(!caps.has(*other), "{other:?} must not be set by {cap:?}");
            }
        }
    }
}

#[test]
fn fnv1a64_known_vectors() {
    assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
}

#[test]
fn crc32_known_vectors() {
    assert_eq!(crc32(b""), 0);
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
}

#[test]
fn frame_is_complete_checks_length() {
    let rgba = [0u8; 24];
    assert!(Frame::new(2, 3, &rgba).is_complete());
    assert!(!Frame::new(2, 3, &rgba[..23]).is_complete());
    assert!(!Frame::new(2, 3, &[]).is_complete());
}

#[test]
fn state_refusal_texts_start_refused() {
    let refusals = [
        StateRefusal::NotAState,
        StateRefusal::NewerContainer(2),
        StateRefusal::WrongSystem {
            state: SystemKind::Nes,
            running: SystemKind::Gb,
        },
        StateRefusal::Truncated,
        StateRefusal::Corrupt,
        StateRefusal::Core("checksum mismatch".to_owned()),
    ];
    for refusal in &refusals {
        assert!(
            refusal.to_string().starts_with("refused: "),
            "{refusal:?} prints {:?}",
            refusal.to_string()
        );
    }
}

#[test]
fn state_container_round_trip_each_system() {
    let blob: Vec<u8> = (0..=255).chain(0..=255).collect();
    for system in SystemKind::ALL {
        let wrapped = wrap(system, &blob);
        assert_eq!(wrapped.len(), HEADER_LEN + blob.len());
        assert_eq!(&wrapped[..4], &MAGIC);
        assert_eq!(u16::from_le_bytes([wrapped[4], wrapped[5]]), VERSION);
        assert_eq!(&wrapped[6..10], &system.tag());
        assert_eq!(&wrapped[10..14], &(blob.len() as u32).to_le_bytes());
        assert_eq!(&wrapped[14..18], &crc32(&blob).to_le_bytes());
        assert_eq!(unwrap(&wrapped, system), Ok(&blob[..]));
    }
}

#[test]
fn state_container_refuses_other_system() {
    let wrapped = wrap(SystemKind::Nes, b"NESSTATE");
    assert_eq!(
        unwrap(&wrapped, SystemKind::Gb),
        Err(StateRefusal::WrongSystem {
            state: SystemKind::Nes,
            running: SystemKind::Gb
        })
    );
}

#[test]
fn legacy_state_of_running_system_accepted_whole() {
    let mut bytes = Vec::from(*b"GBST");
    bytes.extend_from_slice(b"legacy body");
    assert_eq!(unwrap(&bytes, SystemKind::Gb), Ok(&bytes[..]));
}

#[test]
fn legacy_state_of_other_system_refused() {
    let bytes = b"GBAG legacy body";
    assert_eq!(
        unwrap(bytes, SystemKind::Gb),
        Err(StateRefusal::WrongSystem {
            state: SystemKind::Gba,
            running: SystemKind::Gb
        })
    );
}

#[test]
fn newer_container_refused() {
    let mut wrapped = wrap(SystemKind::Gb, b"body");
    wrapped[4..6].copy_from_slice(&(VERSION + 1).to_le_bytes());
    assert_eq!(
        unwrap(&wrapped, SystemKind::Gb),
        Err(StateRefusal::NewerContainer(VERSION + 1))
    );
}

#[test]
fn unknown_tag_refused() {
    let mut wrapped = wrap(SystemKind::Gb, b"body");
    wrapped[6..10].copy_from_slice(b"XXXX");
    assert_eq!(
        unwrap(&wrapped, SystemKind::Gb),
        Err(StateRefusal::NotAState)
    );
}

#[test]
fn truncated_container_refused() {
    let wrapped = wrap(SystemKind::Gb, b"body");
    assert_eq!(
        unwrap(&wrapped[..wrapped.len() - 1], SystemKind::Gb),
        Err(StateRefusal::Truncated)
    );
    assert_eq!(
        unwrap(&wrapped[..HEADER_LEN - 4], SystemKind::Gb),
        Err(StateRefusal::Truncated)
    );
}

#[test]
fn not_a_state_refused() {
    assert_eq!(
        unwrap(b"garbage", SystemKind::Gb),
        Err(StateRefusal::NotAState)
    );
}

/// The smallest core: every required method answers, and nothing overrides a provided default.
struct Stub;

impl Machine for Stub {
    fn kind(&self) -> SystemKind {
        SystemKind::Gb
    }
    fn console_name(&self) -> &'static str {
        "Stub"
    }
    fn cart_identity(&self) -> CartIdentity {
        CartIdentity::default()
    }
    fn cart_storage(&self) -> String {
        String::new()
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::NONE
    }
    fn run_frame(&mut self) -> u32 {
        0
    }
    fn frames(&self) -> u64 {
        0
    }
    fn frame_rate(&self) -> f64 {
        60.0
    }
    fn reset(&mut self) {}
    fn frame(&mut self) -> Frame<'_> {
        Frame::new(0, 0, &[])
    }
    fn frame_checksum(&self) -> u64 {
        0
    }
    fn set_sample_rate(&mut self, _hz: u32) {}
    fn sample_rate(&self) -> u32 {
        48_000
    }
    fn drain_audio(&mut self, _out: &mut [f32]) -> usize {
        0
    }
    fn channel_names(&self) -> &'static [&'static str] {
        &[]
    }
    fn set_channel_mask(&mut self, _mask: u32) {}
    fn set_buttons(&mut self, _buttons: Buttons) {}
    fn battery_body(&self) -> Option<Vec<u8>> {
        None
    }
    fn load_battery_body(&mut self, _bytes: &[u8], _now_ms: u64) -> Result<bool, String> {
        Ok(false)
    }
    fn save_state(&mut self) -> Vec<u8> {
        Vec::new()
    }
    fn load_state(&mut self, _blob: &[u8]) -> Result<(), StateRefusal> {
        Ok(())
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[test]
fn new_provided_methods_default_to_silent() {
    let mut stub = Stub;
    for mode in [
        Stereo::Anaglyph,
        Stereo::SideBySide,
        Stereo::LeftEye,
        Stereo::RightEye,
    ] {
        stub.set_stereo_mode(mode);
    }
    stub.set_touch(Some((10, 20)));
    stub.set_touch(None);
    stub.set_lid(true);
    stub.set_lid(false);
    stub.set_microphone(255);
    assert_eq!(stub.scan_card(&[0u8; 1872]), Err(ScanError::Unsupported));
    assert_eq!(stub.insert_disk(vec![0u8; 16]), Err(DiskError::Unsupported));
    assert_eq!(
        stub.set_disc(2, vec![0u8; 16]),
        Err("refused: this system has no disc drive".to_owned()),
        "a system without a drive refuses a disc swap by name"
    );
    assert_eq!(stub.disk(), None);
    assert_eq!(stub.disk_body(), None);
    assert_eq!(stub.debug_text(), None);
    assert!(
        ScanError::BadSize(2_000)
            .to_string()
            .starts_with("refused: ")
    );
    assert!(
        DiskError::BadSize(0x40_0000)
            .to_string()
            .contains("0x400000")
    );
}
