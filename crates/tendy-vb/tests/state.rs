//! Save states (`02-virtual-boy.md` §7, §8.2): the 339,008-byte blob, the shared v2 container,
//! and the proof that a resumed state runs on identically.
//!
//! The machine here is the app's loop in miniature: one V810 instruction, the bus advanced by the
//! cycles it took, the interrupt it raises handed back to the CPU. The image is a synthetic
//! 256 KiB buffer with a header written into its tail; no Nintendo bytes.

use tendy_core::state::{HEADER_LEN, Header, check_header, unwrap, wrap};
use tendy_core::{StateRefusal, SystemKind, fnv1a64};
use tendy_vb::bus::VSU_START;
use tendy_vb::state::{BLOB_BYTES, STATE_MAGIC, STATE_VERSION, StateError, load, save};
use tendy_vb::vip::FRAME_CYCLES;
use tendy_vb::{Bus, CpuV810};

/// A 256 KiB image, the size of a real pak.
const SIZE: usize = 0x40000;
/// Where a cartridge's first instruction lands in the V810 address space.
const LOAD: u32 = 0x0700_0000;

/// The VIP's memory and registers, at byte addresses in its `0x00` window.
const CHARACTER_TABLE_0: u32 = 0x0000_6000;
const BACKGROUND_MAP_0: u32 = 0x0002_0000;
const WORLD_ATTRIBUTES: u32 = 0x0003_D800;
const VIP_REGISTERS: u32 = 0x0005_F800;
const TOP_WORLD: u32 = 31;
const END_WORLD: u32 = 30;

/// WRAM is written once the power-on sequence has settled: 200 µs, then eight dummy reads.
const WRAM_START: u32 = 0x0500_0000;

/// The VSU's register window and the registers channel 1 needs (`vsu.rs`).
const CHANNEL_1: u32 = 0x400;
const ENABLE: u32 = 0x0;
const LEVEL: u32 = 0x4;
const FREQUENCY_LOW: u32 = 0x8;
const FREQUENCY_HIGH: u32 = 0xC;
const ENVELOPE_0: u32 = 0x10;
const ENVELOPE_1: u32 = 0x14;
const WAVEFORM_BASE: u32 = 0x18;

// Instruction encodings, from the V810 manual's formats (`tests/v810.rs` assembles the same way).
fn movea(reg1: u16, reg2: u16, immediate: u16) -> [u16; 2] {
    [(0b101000 << 10) | (reg2 << 5) | reg1, immediate]
}

fn add_imm(reg2: u16, immediate: i16) -> u16 {
    (0b010001 << 10) | (reg2 << 5) | (immediate as u16 & 0x1F)
}

fn cmp_imm(reg2: u16, immediate: i16) -> u16 {
    (0b010011 << 10) | (reg2 << 5) | (immediate as u16 & 0x1F)
}

fn bne(displacement: i16) -> u16 {
    (0b10 << 14) | (0xA << 9) | (displacement as u16 & 0x1FF)
}

fn ldsr(system_register: u16, source: u16) -> u16 {
    (0b011100 << 10) | (source << 5) | system_register
}

fn reti() -> u16 {
    0b011001 << 10
}

/// The image offset of a halfword fetched through the top mirror at `0xFFFF_0000 | code`.
fn vector_at(code: u32) -> usize {
    let address = 0xFFFF_0000 | code;
    let word_mask = (SIZE / 2 - 1) as u32;
    (((address >> 1) & word_mask) * 2) as usize
}

struct Image {
    rom: Vec<u8>,
}

impl Image {
    fn new() -> Self {
        Image { rom: vec![0; SIZE] }
    }

    fn put(&mut self, at: usize, halfwords: &[u16]) {
        for (i, halfword) in halfwords.iter().enumerate() {
            let at = at + 2 * i;
            self.rom[at..at + 2].copy_from_slice(&halfword.to_le_bytes());
        }
    }

    fn put_bytes(&mut self, at: usize, bytes: &[u8]) {
        self.rom[at..at + bytes.len()].copy_from_slice(bytes);
    }
}

/// A cartridge: a header in the tail, an infinite counting loop at `LOAD`, a timer handler that
/// counts and returns, and the instruction cache on.
///
/// The loop is `r1 += 1; cmp r1, 0; bne` — it never compares equal until the register wraps, so
/// the CPU keeps executing for as long as a test cares to run it.
fn image() -> Vec<u8> {
    let mut image = Image::new();

    // PSW = 0 (nothing masked), the instruction cache on, then the counting loop.
    image.put(0, &movea(0, 1, 0));
    image.put(4, &[ldsr(5, 1)]);
    image.put(6, &movea(0, 1, 1));
    image.put(10, &[ldsr(24, 1)]);
    image.put(12, &[add_imm(1, 1)]);
    image.put(14, &[cmp_imm(1, 0)]);
    image.put(16, &[bne(-4)]);

    // Timer 0 vectors to 0xFFFFFE10: the handler counts and returns.
    image.put(vector_at(0xFE10), &[add_imm(2, 1), reti()]);

    // The header, 0x220 bytes from the end, which is also the state's cartridge identity.
    let header = SIZE - 0x220;
    image.put_bytes(header, b"Tendy state test\0\0");
    image.put_bytes(header + 0x19, b"TD");
    image.put_bytes(header + 0x1B, b"VBT1");
    image.rom[header + 0x1F] = 1;

    image.rom
}

/// A picture for the VIP to draw: the four shades as characters, a 64×64 background map cycling
/// through them, one world covering the left 256 columns, display and drawing on.
fn scene(bus: &mut Bus) {
    for (index, row) in [0x0000u16, 0x5555, 0xAAAA, 0xFFFF].iter().enumerate() {
        for y in 0..8u32 {
            bus.set_u16(CHARACTER_TABLE_0 + index as u32 * 16 + y * 2, *row);
        }
    }

    for y in 0..64u32 {
        for x in 0..64u32 {
            bus.set_u16(BACKGROUND_MAP_0 + (y * 64 + x) * 2, ((x + y) % 4) as u16);
        }
    }

    let mut world = [0u16; 11];
    world[0] = 0xC000;
    world[7] = 255;
    world[8] = 223;
    for (offset, value) in world.iter().enumerate() {
        bus.set_u16(
            WORLD_ATTRIBUTES + TOP_WORLD * 32 + (offset as u32) * 2,
            *value,
        );
    }
    bus.set_u16(WORLD_ATTRIBUTES + END_WORLD * 32, 0x0040);

    // Colours 1-3 to shades 1-3, three of the four shades lit, display and sync on, drawing on.
    bus.set_u16(VIP_REGISTERS + 0x060, 0x00E4);
    bus.set_u16(VIP_REGISTERS + 0x024, 0x20);
    bus.set_u16(VIP_REGISTERS + 0x026, 0x40);
    bus.set_u16(VIP_REGISTERS + 0x022, 0x0202);
    bus.set_u16(VIP_REGISTERS + 0x042, 0x0002);
}

/// One channel playing, hard left, at a fixed frequency: enough for the state to carry a live
/// waveform, a sample index and an envelope.
fn sound(bus: &mut Bus) {
    for sample in 0..32u32 {
        let value = (sample as u8 * 2) & 0x3F;
        bus.set_u16(VSU_START + sample * 4, u16::from(value));
    }

    bus.set_u16(VSU_START + CHANNEL_1 + ENABLE, 0x80);
    bus.set_u16(VSU_START + CHANNEL_1 + LEVEL, 0xF0);
    bus.set_u16(VSU_START + CHANNEL_1 + FREQUENCY_LOW, 0x40);
    bus.set_u16(VSU_START + CHANNEL_1 + FREQUENCY_HIGH, 0x01);
    bus.set_u16(VSU_START + CHANNEL_1 + ENVELOPE_0, 0xF0);
    bus.set_u16(VSU_START + CHANNEL_1 + ENVELOPE_1, 0x00);
    bus.set_u16(VSU_START + CHANNEL_1 + WAVEFORM_BASE, 0);
}

/// The timer, reloading every 20 µs with its interrupt on: the state's timer row has something to
/// say, and the CPU's PSW and ECR change as the interrupt is entered and returned from.
fn timer(bus: &mut Bus) {
    bus.set_u16(0x0200_0018, 1);
    bus.set_u16(0x0200_0020, 0x19);
}

struct Machine {
    cpu: CpuV810,
    bus: Bus,
}

impl Machine {
    fn new() -> Self {
        let mut bus = Bus::new(image());
        scene(&mut bus);
        sound(&mut bus);
        timer(&mut bus);

        let mut cpu = CpuV810::new();
        cpu.set_pc(LOAD);
        Machine { cpu, bus }
    }

    /// One instruction, then the bus for the cycles it took; the bus's interrupt goes to the CPU.
    fn step(&mut self) -> usize {
        let cycles = self.cpu.step(&mut self.bus).max(1);
        if let Some(request) = self.bus.step(cycles) {
            self.cpu.request_interrupt(request);
        }
        cycles
    }

    fn run_cycles(&mut self, cycles: usize) {
        let mut ran = 0;
        while ran < cycles {
            ran += self.step();
        }
    }

    /// The audio the unit holds, drained the way the front end does.
    fn drain(&mut self) -> Vec<f32> {
        let mut audio = Vec::new();
        let mut buffer = vec![0.0f32; 4_096];

        loop {
            let frames = self.bus.vsu_mut().drain(&mut buffer);
            audio.extend_from_slice(&buffer[..frames * 2]);
            if frames * 2 < buffer.len() {
                return audio;
            }
        }
    }

    /// Runs `frames` video frames, handing each frame's picture checksum and audio to `on_frame`.
    fn run_frames(&mut self, frames: usize, mut on_frame: impl FnMut(u64, &[f32])) {
        for _ in 0..frames {
            self.run_cycles(FRAME_CYCLES);
            let audio = self.drain();
            on_frame(picture_checksum(&self.bus), &audio);
        }
    }

    fn save(&self) -> Vec<u8> {
        save(&self.cpu, &self.bus)
    }

    fn load(&mut self, blob: &[u8]) -> Result<(), StateError> {
        load(&mut self.cpu, &mut self.bus, blob)
    }
}

/// FNV-1a 64 over both eye buffers, as `tests/vip.rs` pins a picture.
fn picture_checksum(bus: &Bus) -> u64 {
    let (left, right) = bus.frames();
    let mut bytes = Vec::with_capacity(left.len() + right.len());
    bytes.extend_from_slice(left);
    bytes.extend_from_slice(right);
    fnv1a64(&bytes)
}

/// The machine after twelve frames with the battery RAM written: enough motion that a lost field
/// shows up. The first frame lets the WRAM settle; the eight dummy reads are its start-up
/// sequence; then a word goes in so the blob carries non-zero WRAM.
fn running_machine() -> Machine {
    let mut machine = Machine::new();
    machine.run_cycles(FRAME_CYCLES);

    for _ in 0..8 {
        machine.bus.get_u16(WRAM_START);
    }
    machine.bus.set_u16(WRAM_START + 0x40, 0xBEEF);
    machine.bus.set_u16(0x0600_0010, 0x5A5A);
    machine.bus.set_buttons(tendy_core::Buttons(0b1 << 17));

    machine.run_cycles(FRAME_CYCLES * 11);
    // The front end drains every frame; a state does not carry the queue, so the queue is empty
    // at the moment a state is taken.
    machine.drain();
    machine
}

#[test]
fn state_round_trips_339k() {
    let mut machine = running_machine();

    let blob = machine.save();
    assert_eq!(blob.len(), BLOB_BYTES, "§7's composition total");
    assert_eq!(blob[..4], STATE_MAGIC, "the blob's own magic");
    assert_eq!(
        u16::from_le_bytes([blob[4], blob[5]]),
        STATE_VERSION,
        "the blob's layout version"
    );

    // The shared container: v2, the console's tag, the length and the CRC over the blob.
    let wrapped = wrap(SystemKind::VirtualBoy, &blob);
    assert_eq!(wrapped.len(), HEADER_LEN + BLOB_BYTES);
    assert_eq!(&wrapped[..4], b"TNDY");
    assert_eq!(u16::from_le_bytes([wrapped[4], wrapped[5]]), 2);
    assert_eq!(&wrapped[6..10], b"VB  ", "the console's tag");
    assert_eq!(
        u32::from_le_bytes([wrapped[10], wrapped[11], wrapped[12], wrapped[13]]) as usize,
        BLOB_BYTES
    );
    assert_eq!(
        u32::from_le_bytes([wrapped[14], wrapped[15], wrapped[16], wrapped[17]]),
        tendy_core::crc32(&blob),
        "the CRC covers the whole blob"
    );

    match check_header(&wrapped, SystemKind::VirtualBoy) {
        Ok(Header::Container {
            header_len,
            blob_len,
            expected_crc,
        }) => {
            assert_eq!(header_len, HEADER_LEN);
            assert_eq!(blob_len, BLOB_BYTES);
            assert_eq!(expected_crc, Some(tendy_core::crc32(&blob)));
        }
        other => panic!("a v2 container was not recognised: {other:?}"),
    }

    // The header check is what stops a state of another console being handed to this core.
    assert_eq!(
        check_header(&wrapped, SystemKind::Nes),
        Err(StateRefusal::WrongSystem {
            state: SystemKind::VirtualBoy,
            running: SystemKind::Nes
        })
    );

    // A load takes the body out of the container, and a resumed machine saves the same bytes.
    let body = unwrap(&wrapped, SystemKind::VirtualBoy).expect("a state this build wrote");
    assert_eq!(body, blob);

    let mut resumed = Machine::new();
    resumed.load(body).expect("the state loads");
    assert_eq!(
        resumed.save(),
        blob,
        "the state is a fixed point: load then save is byte-identical"
    );

    // One flipped byte in the body fails the CRC before anything is restored.
    let mut corrupt = wrapped.clone();
    corrupt[HEADER_LEN + 1_000] ^= 0x01;
    assert!(
        unwrap(&corrupt, SystemKind::VirtualBoy).is_err(),
        "a corrupt blob must not reach the core"
    );

    // A truncated body is refused by the core's own length check.
    assert_eq!(
        machine.load(&blob[..BLOB_BYTES - 1]),
        Err(StateError::LengthMismatch {
            expected: BLOB_BYTES,
            found: BLOB_BYTES - 1
        })
    );

    // A state from a different cartridge is refused, and the machine keeps running.
    let mut other = Machine::new();
    other.bus = Bus::new(vec![0x11; SIZE]);
    let before_other = other.save();
    assert_eq!(
        other.load(&blob),
        Err(StateError::RomMismatch),
        "the header copy is the cartridge identity"
    );
    let after_other = other.save();
    let first_diff = before_other
        .iter()
        .zip(&after_other)
        .position(|(a, b)| a != b);
    assert!(
        first_diff.is_none(),
        "a refused load must change nothing: first difference at {:?} ({:?} then {:?})",
        first_diff,
        first_diff.map(|at| before_other[at]),
        first_diff.map(|at| after_other[at])
    );
}

#[test]
fn a_resumed_state_runs_on_identically() {
    let mut uninterrupted = running_machine();
    let blob = uninterrupted.save();

    // Twelve frames in, the state is saved; then both machines run six more. The first machine
    // keeps its history, the second is a fresh one that only ever saw the blob.
    let mut resumed = Machine::new();
    resumed.load(&blob).expect("the state loads");

    let mut expected = Vec::new();
    uninterrupted.run_frames(6, |picture, audio| {
        expected.push((picture, audio.to_vec()));
    });

    let mut found = Vec::new();
    resumed.run_frames(6, |picture, audio| {
        found.push((picture, audio.to_vec()));
    });

    assert_eq!(found.len(), expected.len());
    for (index, (resumed_frame, original_frame)) in found.iter().zip(&expected).enumerate() {
        assert_eq!(
            resumed_frame.0, original_frame.0,
            "frame {index}'s picture differs after a resume"
        );
        assert_eq!(
            resumed_frame.1.len(),
            original_frame.1.len(),
            "frame {index}'s audio length differs after a resume"
        );
        for (sample, expected_sample) in resumed_frame.1.iter().zip(&original_frame.1) {
            assert_eq!(
                sample.to_bits(),
                expected_sample.to_bits(),
                "frame {index}'s audio differs after a resume"
            );
        }
    }

    // And the audio is not silence, so the comparison above means something.
    let energy: f32 = expected
        .iter()
        .flat_map(|(_, audio)| audio.iter())
        .map(|sample| sample.abs())
        .sum();
    assert!(energy > 0.0, "the resumed run's audio is silent");
}

#[test]
fn rewind_replays_the_same_frames() {
    // A ring of one state per frame, rewind's shape: the last four frames are kept, and any of
    // them replays into the run the machine actually had.
    let mut machine = running_machine();
    let mut ring: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut pictures = Vec::new();

    for _ in 0..8 {
        // The state is taken at the start of a frame, so replaying one frame from it must land
        // on that frame's picture.
        ring.push((pictures.len(), machine.save()));
        if ring.len() > 4 {
            ring.remove(0);
        }

        machine.run_cycles(FRAME_CYCLES);
        pictures.push(picture_checksum(&machine.bus));
    }

    for (frame, blob) in &ring {
        let mut replay = Machine::new();
        replay.load(blob).expect("a rewind state loads");
        replay.run_cycles(FRAME_CYCLES);
        assert_eq!(
            picture_checksum(&replay.bus),
            pictures[*frame],
            "rewinding to frame {frame} replayed a different picture"
        );
    }
}
