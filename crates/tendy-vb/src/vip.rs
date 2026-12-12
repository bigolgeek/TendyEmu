// Ported from VirtualFriend (MIT), commit c6e312a929232e21e470c607071e81d15ef4ac9d; upstream path virtualfriend/src/.
//! The VIP, the Virtual Boy's video processor (`02-virtual-boy.md` §2, §5).
//!
//! Four frame buffers, two per eye, 384×224 at two bits per pixel; 32 worlds read out of the
//! world attribute table; background maps of 512×512 pixels in four character tables; and the
//! three brightness registers that turn a two-bit pixel into one of the panel's four shades.
//!
//! S4 ported `vip/{core,vram,world,util}.rs` and the standard/h-bias path of
//! `vip/drawing/{mod,shared,normal_hbias}.rs`: the frame buffers and their swap, the display
//! clock, drawing in eight-row blocks, the world attributes, background maps and character
//! tables, and the shades. Affine worlds, objects, the column table and per-column brightness are
//! S5; stereo presentation is S6. Upstream packed its registers through `bitvec` and
//! `tartan_bitfield`; plain masks do the same job with no dependency, the way `psw.rs` and
//! `timer.rs` replaced them.
//!
//! The two native buffers hold the shade the LED panel shows at each pixel (§5): 0 is off and 1-3
//! are the lit shades from `BRTA`-`BRTC`. They are what a frame pin hashes, never a composed RGBA
//! image, so a pin does not move when the presentation does.

use crate::state::{StateError, StateReader, StateWriter};
use crate::v810::util::sign_extend_16;

/// The panel is 384×224 (§2).
pub const FRAME_WIDTH: usize = 384;
pub const FRAME_HEIGHT: usize = 224;
const FRAME_PIXELS: usize = FRAME_WIDTH * FRAME_HEIGHT;

/// A frame buffer is 256 rows tall in memory; only the first 224 are shown.
const FRAME_BUFFER_HEIGHT: usize = 256;

/// The VIP's memory: four frame buffers, four character tables, background maps, world and
/// object tables, all one 256 KiB space (§2's VIP row, from upstream's memory map).
const VRAM_BYTES: usize = 0x4_0000;
const VRAM_MASK: u32 = VRAM_BYTES as u32 - 1;

/// The VIP's 16 MiB window. Its memory is the bottom 256 KiB, the registers sit at `0x5F800`,
/// and `0x78000` onwards are the character tables' second set of addresses.
const REGISTER_START: u32 = 0x05_F800;
const REGISTER_MASK: u32 = 0x7FF;
const CHARACTER_REMAP_START: u32 = 0x07_8000;
const CHARACTER_REMAP_END: u32 = 0x07_FFFF;

/// The four frame buffers: left 0, left 1, right 0, right 1, each 32 KiB apart (`§2`, and
/// `framebuffer_addresses` below).
const FRAME_BUFFER_1_LEFT: u32 = 0x0_8000;
const FRAME_BUFFER_RIGHT_STRIDE: u32 = 0x1_0000;

/// Character tables 0-3 start where each frame buffer's 24 KiB of visible pixels ends.
const CHARACTER_TABLE_0: u32 = 0x0_6000;
const CHARACTER_TABLE_1: u32 = 0x0_E000;
const CHARACTER_TABLE_2: u32 = 0x1_6000;
const CHARACTER_TABLE_3: u32 = 0x1_E000;

/// The background maps: fourteen 8 KiB maps from `0x20000`, each 512×512 pixels (§2).
const BACKGROUND_MAPS_START: u32 = 0x2_0000;
const BACKGROUND_MAP_STRIDE: u32 = 0x2000;
const BACKGROUND_MAP_PIXELS: u32 = 512;
const BACKGROUND_MAP_CHARACTERS: u32 = BACKGROUND_MAP_PIXELS / 8;

/// The 32 world attribute blocks, and the objects after them (S5).
const WORLD_ATTRIBUTES: u32 = 0x3_D800;
const WORLD_ATTRIBUTES_LENGTH: u32 = 32;
const WORLD_COUNT: usize = 32;

/// One display frame: 20 ms of the 20 MHz clock, 50 Hz (§2).
const CYCLES_PER_MS: usize = 1000 * crate::CYCLES_PER_US;
pub const FRAME_CYCLES: usize = 20 * CYCLES_PER_MS;

/// The display process' fixed points inside a frame: left eye at 3 ms, left eye done at 8 ms,
/// `FCLK` low at 10 ms, right eye at 13 ms, right eye done at 18 ms.
const LEFT_FRAME_BUFFER_CYCLE_OFFSET: usize = 3 * CYCLES_PER_MS;
const LEFT_FRAME_BUFFER_COMPLETE_CYCLE_OFFSET: usize = 8 * CYCLES_PER_MS;
const FCLK_LOW_CYCLE_OFFSET: usize = 10 * CYCLES_PER_MS;
const RIGHT_FRAME_BUFFER_CYCLE_OFFSET: usize = 13 * CYCLES_PER_MS;
const RIGHT_FRAME_BUFFER_COMPLETE_CYCLE_OFFSET: usize = 18 * CYCLES_PER_MS;

/// Drawing takes five of the frame's twenty milliseconds, in 28 blocks of eight rows.
const DRAWING_BLOCK_COUNT: usize = FRAME_HEIGHT / 8;
const DRAWING_BLOCK_CYCLES: usize = 5 * CYCLES_PER_MS / DRAWING_BLOCK_COUNT;
/// `SBOUT` stays high for 56 µs once drawing passes `SBCMP`.
const SBOUT_HIGH_CYCLES: usize = 56 * crate::CYCLES_PER_US;

/// The interrupt bits of `INTPND`/`INTENB`. Mirrors are not stable (§2).
const INTPND_LFBEND: u16 = 1 << 1;
const INTPND_RFBEND: u16 = 1 << 2;
const INTPND_GAMESTART: u16 = 1 << 3;
const INTPND_FRAMESTART: u16 = 1 << 4;
const INTPND_SBHIT: u16 = 1 << 13;
const INTPND_XPEND: u16 = 1 << 14;
const INTPND_TIMEERR: u16 = 1 << 15;

/// There is only one VIP version, and it reads as 2.
const VIP_VERSION: u16 = 2;

/// One of the panel's four shades: 0 is off, 1-3 come from the brightness registers.
struct Vram {
    bytes: Box<[u8; VRAM_BYTES]>,
}

impl Vram {
    fn new() -> Self {
        Vram {
            bytes: Box::new([0; VRAM_BYTES]),
        }
    }

    fn get_u16(&self, address: u32) -> u16 {
        let at = (address & VRAM_MASK) as usize & !1;
        u16::from_le_bytes([self.bytes[at], self.bytes[at + 1]])
    }

    fn get_u8(&self, address: u32) -> u8 {
        self.bytes[(address & VRAM_MASK) as usize]
    }

    fn set_u16(&mut self, address: u32, value: u16) {
        let at = (address & VRAM_MASK) as usize & !1;
        self.bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn set_u8(&mut self, address: u32, value: u8) {
        self.bytes[(address & VRAM_MASK) as usize] = value;
    }
}

/// The palette registers (`BRTA`-`BRTC` and their eight character-palette partners): three shades,
/// with the fourth being the palette's blank.
#[derive(Clone, Copy, Default)]
pub struct PaletteRegister {
    character1: u8,
    character2: u8,
    character3: u8,
}

impl PaletteRegister {
    fn get(self) -> u16 {
        u16::from((self.character3 << 6) | (self.character2 << 4) | (self.character1 << 2))
    }

    fn set(&mut self, value: u16) {
        self.character1 = ((value >> 2) & 0x3) as u8;
        self.character2 = ((value >> 4) & 0x3) as u8;
        self.character3 = ((value >> 6) & 0x3) as u8;
    }
}

/// Everything the block-row drawing reads: the world-independent registers and the block cursor.
pub struct RenderState {
    /// The background colour new rows are cleared to, and the value the last frame's first block
    /// used (§2: a new background colour lands after the next frame's first eight rows).
    bkcol: u8,
    last_bkcol: u8,

    /// Which group of eight rows is being drawn, and `SBCMP` to fire `SBHIT` on.
    sbcount: u8,
    sbcmp: u8,
    sbout: bool,

    object_group_end0: u16,
    object_group_end1: u16,
    object_group_end2: u16,
    object_group_end3: u16,

    brightness_a: u8,
    brightness_b: u8,
    brightness_c: u8,
    led_rest_duration: u8,

    background_palette_control0: PaletteRegister,
    background_palette_control1: PaletteRegister,
    background_palette_control2: PaletteRegister,
    background_palette_control3: PaletteRegister,

    object_palette_control0: PaletteRegister,
    object_palette_control1: PaletteRegister,
    object_palette_control2: PaletteRegister,
    object_palette_control3: PaletteRegister,

    /// Drawing into frame buffer 1 (and showing 0), or the other way round.
    drawing_framebuffer_1: bool,
}

impl RenderState {
    fn new() -> Self {
        RenderState {
            bkcol: 0,
            last_bkcol: 0,
            sbcount: 0,
            sbcmp: 0,
            sbout: false,
            object_group_end0: 0,
            object_group_end1: 0,
            object_group_end2: 0,
            object_group_end3: 0,
            brightness_a: 0,
            brightness_b: 0,
            brightness_c: 0,
            led_rest_duration: 0,
            background_palette_control0: PaletteRegister::default(),
            background_palette_control1: PaletteRegister::default(),
            background_palette_control2: PaletteRegister::default(),
            background_palette_control3: PaletteRegister::default(),
            object_palette_control0: PaletteRegister::default(),
            object_palette_control1: PaletteRegister::default(),
            object_palette_control2: PaletteRegister::default(),
            object_palette_control3: PaletteRegister::default(),
            drawing_framebuffer_1: false,
        }
    }
}

/// Which eye the display process is showing, for `DPSTTS`.
#[derive(PartialEq)]
enum Displaying {
    Left,
    Right,
    None,
}

/// The 32 byte world attribute block (§2, "worlds"): where the world's background sits, which
/// map and character table it reads, which eye it feeds, and how far in front of the others it is.
struct World {
    display_state: WorldDisplayState,
    background_type: BackgroundType,
    screen_x_size: u8,
    screen_y_size: u8,
    overplane: bool,
    end: bool,
    map_base_index: u8,
    background_x_destination: i16,
    background_parallax_destination: i16,
    background_y_destination: i16,
    background_x_source: i16,
    background_parallax_source: i16,
    background_y_source: i16,
    window_width: u16,
    window_height: u16,
    param_base: u32,
    overplane_character_index: u16,
}

#[derive(PartialEq)]
enum WorldDisplayState {
    Left,
    Right,
    Both,
    Dummy,
}

#[derive(PartialEq)]
enum BackgroundType {
    Standard,
    HBias,
    Affine,
    Obj,
}

impl World {
    /// Reads world `index` out of the world attribute table.
    fn parse(vram: &Vram, index: usize) -> World {
        let base = WORLD_ATTRIBUTES + (index as u32) * WORLD_ATTRIBUTES_LENGTH;
        let mut halfwords = [0u16; 11];
        for (offset, halfword) in halfwords.iter_mut().enumerate() {
            *halfword = vram.get_u16(base + (offset as u32) * 2);
        }

        let value = halfwords[0];
        let display_state = match (value & 0x8000 != 0, value & 0x4000 != 0) {
            (true, true) => WorldDisplayState::Both,
            (true, false) => WorldDisplayState::Left,
            (false, true) => WorldDisplayState::Right,
            (false, false) => WorldDisplayState::Dummy,
        };
        let background_type = match (value >> 12) & 0x3 {
            0 => BackgroundType::Standard,
            1 => BackgroundType::HBias,
            2 => BackgroundType::Affine,
            _ => BackgroundType::Obj,
        };

        World {
            display_state,
            background_type,
            screen_x_size: ((value >> 10) & 0x3) as u8,
            screen_y_size: ((value >> 8) & 0x3) as u8,
            overplane: value & 0x0080 != 0,
            end: value & 0x0040 != 0,
            map_base_index: (value & 0xF) as u8,
            // Masking is not required: the bit above the field is shifted out by the extension.
            background_x_destination: sign_extend_16(halfwords[1], 10),
            background_parallax_destination: sign_extend_16(halfwords[2], 10),
            background_y_destination: halfwords[3] as i16,
            background_x_source: sign_extend_16(halfwords[4], 13),
            background_parallax_source: sign_extend_16(halfwords[5], 15),
            background_y_source: sign_extend_16(halfwords[6], 13),
            window_width: halfwords[7] & 0x1FFF,
            window_height: halfwords[8],
            param_base: u32::from(halfwords[9]),
            overplane_character_index: halfwords[10],
        }
    }
}

/// The left and right frame buffer a drawing/holding side uses: `use_fb_1` picks the second pair.
fn framebuffer_addresses(use_fb_1: bool) -> (u32, u32) {
    let left = if use_fb_1 { FRAME_BUFFER_1_LEFT } else { 0 };
    (left, left + FRAME_BUFFER_RIGHT_STRIDE)
}

pub struct Vip {
    /// Where the display process is in the 20 ms frame, in cycles.
    clock: usize,

    vram: Vram,

    /// The two native buffers the boundary frame and the frame pins are built from (§5).
    left_frame: Box<[u8; FRAME_PIXELS]>,
    right_frame: Box<[u8; FRAME_PIXELS]>,

    /// The brightness registers and the frame buffer pair of the last readout, and whether there
    /// has been one: the native buffers are a projection of memory through these, so the state
    /// stores the trio instead of 168 KiB of pixels and [`Vip::project_frames`] rebuilds them.
    shown: bool,
    shown_framebuffer_1: bool,
    shown_brightness: [u8; 3],

    interrupt_pending: u16,
    interrupt_enabled: u16,

    render: RenderState,

    /// `DPSTTS` bit 1.
    display_enabled: bool,
    refresh_ram: bool,
    fclk: bool,
    /// Sync signals are being sent to the panels, so a picture is shown.
    sync_enabled: bool,
    lock_column_table: bool,

    /// `XPSTTS` bit 1: the drawing process runs.
    drawing_enabled: bool,

    /// `FRMCYC`: this many extra display frames per drawn frame.
    frmcyc: u8,

    /// The most recent column table entry per eye. The column table itself is S5.
    last_left_column_table_index: u8,
    last_right_column_table_index: u8,

    /// How long `SBOUT` has read high.
    sbout_high_cycles: usize,

    displaying: Displaying,

    in_drawing: bool,
    drawing_cycle_count: usize,
    frame_count: u8,
}

impl Vip {
    pub fn new() -> Self {
        Vip {
            clock: 0,
            vram: Vram::new(),
            left_frame: Box::new([0; FRAME_PIXELS]),
            right_frame: Box::new([0; FRAME_PIXELS]),
            shown: false,
            shown_framebuffer_1: false,
            shown_brightness: [0; 3],
            interrupt_pending: 0,
            interrupt_enabled: 0,
            render: RenderState::new(),
            // Mednafen starts with the display enabled.
            display_enabled: true,
            refresh_ram: true,
            fclk: false,
            sync_enabled: false,
            lock_column_table: false,
            drawing_enabled: false,
            frmcyc: 0,
            last_left_column_table_index: 0,
            last_right_column_table_index: 0,
            sbout_high_cycles: 0,
            displaying: Displaying::None,
            in_drawing: false,
            drawing_cycle_count: 0,
            frame_count: 0,
        }
    }

    /// The two native buffers, left then right, row-major, one byte per pixel and one shade per
    /// byte (§5).
    pub fn frames(&self) -> (&[u8], &[u8]) {
        (&self.left_frame[..], &self.right_frame[..])
    }

    /// A halfword of the VIP's window at a byte address (`§2`: memory, registers, character table
    /// remap; everything else reads as open bus).
    pub fn read(&self, address: u32) -> u16 {
        match address {
            0x00_0000..=0x03_FFFF => self.vram.get_u16(address),
            REGISTER_START..=0x05_FFFF => self.read_register((address & REGISTER_MASK) as u16),
            CHARACTER_REMAP_START..=CHARACTER_REMAP_END => {
                self.vram.get_u16(character_table_remap(address))
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, address: u32, value: u16) {
        match address {
            0x00_0000..=0x03_FFFF => self.vram.set_u16(address, value),
            REGISTER_START..=0x05_FFFF => {
                self.write_register((address & REGISTER_MASK) as u16, value)
            }
            CHARACTER_REMAP_START..=CHARACTER_REMAP_END => {
                self.vram.set_u16(character_table_remap(address), value)
            }
            _ => {}
        }
    }

    /// Runs the VIP for `cycles`, and returns whether an enabled interrupt is pending. The line is
    /// level-triggered: it stays up until software clears the bit in `INTCLEAR`.
    ///
    /// Cycles between two events only advance the two counters, so they are skipped in one step
    /// rather than stepped: upstream walks all 400,000 of a frame, which is a fifth of the frame's
    /// cost spent on a `match` that fires six times (§9's 4 ms budget).
    pub fn step(&mut self, cycles: usize) -> bool {
        let mut remaining = cycles;

        while remaining > 0 {
            // Cycles that cannot reach an event, minus the one the event itself happens on.
            let advance = (self.cycles_to_next_event() - 1).min(remaining);

            if advance > 0 {
                self.clock += advance;

                if self.in_drawing {
                    self.drawing_cycle_count += advance;
                }
                if self.render.sbout {
                    self.sbout_high_cycles += advance;
                }

                remaining -= advance;
            } else {
                self.step_cycle();
                remaining -= 1;
            }
        }

        self.interrupt_pending & self.interrupt_enabled != 0
    }

    /// How many cycles until the next one that changes anything: a display event, a drawing block
    /// boundary, the end of `SBOUT`, or the frame's wrap.
    fn cycles_to_next_event(&self) -> usize {
        let mut cycles = FRAME_CYCLES - self.clock;

        for offset in [
            // The frame's start event is at cycle zero, after the wrap below.
            0,
            LEFT_FRAME_BUFFER_CYCLE_OFFSET,
            LEFT_FRAME_BUFFER_COMPLETE_CYCLE_OFFSET,
            FCLK_LOW_CYCLE_OFFSET,
            RIGHT_FRAME_BUFFER_CYCLE_OFFSET,
            RIGHT_FRAME_BUFFER_COMPLETE_CYCLE_OFFSET,
        ] {
            if offset >= self.clock {
                cycles = cycles.min(offset - self.clock);
            }
        }

        if self.in_drawing {
            cycles = cycles.min(DRAWING_BLOCK_CYCLES - self.drawing_cycle_count);
        }
        if self.render.sbout {
            cycles = cycles.min(SBOUT_HIGH_CYCLES - self.sbout_high_cycles);
        }

        cycles.max(1)
    }

    fn read_register(&self, offset: u16) -> u16 {
        match offset & !1 {
            0x000 => self.interrupt_pending,
            0x002 => self.interrupt_enabled,
            // Reading INTCLEAR is undefined.
            0x004 => 0,
            0x020 => self.display_status(),
            0x024 => u16::from(self.render.brightness_a),
            0x026 => u16::from(self.render.brightness_b),
            0x028 => u16::from(self.render.brightness_c),
            0x02A => u16::from(self.render.led_rest_duration),
            0x02E => u16::from(self.frmcyc),
            0x030 => {
                (u16::from(self.last_right_column_table_index) << 8)
                    | u16::from(self.last_left_column_table_index)
            }
            0x040 => self.drawing_status(),
            0x044 => VIP_VERSION,
            0x048 => self.render.object_group_end0,
            0x04A => self.render.object_group_end1,
            0x04C => self.render.object_group_end2,
            0x04E => self.render.object_group_end3,
            0x060 => self.render.background_palette_control0.get(),
            0x062 => self.render.background_palette_control1.get(),
            0x064 => self.render.background_palette_control2.get(),
            0x066 => self.render.background_palette_control3.get(),
            0x068 => self.render.object_palette_control0.get(),
            0x06A => self.render.object_palette_control1.get(),
            0x06C => self.render.object_palette_control2.get(),
            0x06E => self.render.object_palette_control3.get(),
            0x070 => u16::from(self.render.bkcol),
            _ => 0,
        }
    }

    fn write_register(&mut self, offset: u16, value: u16) {
        match offset & !1 {
            // INTPND is read-only; writes have no effect.
            0x000 => {}
            0x002 => self.interrupt_enabled = value,
            0x004 => self.interrupt_pending &= !value,
            0x022 => self.write_display_control(value),
            0x024 => self.render.brightness_a = value as u8,
            0x026 => self.render.brightness_b = value as u8,
            0x028 => self.render.brightness_c = value as u8,
            0x02A => self.render.led_rest_duration = value as u8,
            0x02E => self.frmcyc = (value & 0xF) as u8,
            0x042 => self.write_drawing_control(value),
            0x048 => self.render.object_group_end0 = value & 0x3FF,
            0x04A => self.render.object_group_end1 = value & 0x3FF,
            0x04C => self.render.object_group_end2 = value & 0x3FF,
            0x04E => self.render.object_group_end3 = value & 0x3FF,
            0x060 => self.render.background_palette_control0.set(value),
            0x062 => self.render.background_palette_control1.set(value),
            0x064 => self.render.background_palette_control2.set(value),
            0x066 => self.render.background_palette_control3.set(value),
            0x068 => self.render.object_palette_control0.set(value),
            0x06A => self.render.object_palette_control1.set(value),
            0x06C => self.render.object_palette_control2.set(value),
            0x06E => self.render.object_palette_control3.set(value),
            0x070 => self.render.bkcol = (value & 0x3) as u8,
            _ => {}
        }
    }

    /// `DPSTTS`: which frame buffer each eye is showing, `FCLK`, and the display's switches.
    fn display_status(&self) -> u16 {
        let mut value = 0u16;

        if self.display_enabled {
            value |= 1 << 1;
        }
        if self.render.drawing_framebuffer_1 && self.displaying == Displaying::Left {
            value |= 1 << 2;
        }
        if self.render.drawing_framebuffer_1 && self.displaying == Displaying::Right {
            value |= 1 << 3;
        }
        if !self.render.drawing_framebuffer_1 && self.displaying == Displaying::Left {
            value |= 1 << 4;
        }
        if !self.render.drawing_framebuffer_1 && self.displaying == Displaying::Right {
            value |= 1 << 5;
        }
        // Scan ready.
        value |= 1 << 6;
        if self.fclk {
            value |= 1 << 7;
        }
        if self.refresh_ram {
            value |= 1 << 8;
        }
        if self.sync_enabled {
            value |= 1 << 9;
        }
        if self.lock_column_table {
            value |= 1 << 10;
        }

        value
    }

    /// `XPSTTS`: whether drawing runs, which frame buffer it writes, `SBOUT` and `SBCOUNT`.
    fn drawing_status(&self) -> u16 {
        let mut value = u16::from(self.render.sbcount) << 8;

        if self.drawing_enabled {
            value |= 1 << 1;
        }
        if self.in_drawing && !self.render.drawing_framebuffer_1 {
            value |= 1 << 2;
        }
        if self.in_drawing && self.render.drawing_framebuffer_1 {
            value |= 1 << 3;
        }
        if self.render.sbout {
            value |= 1 << 15;
        }

        value
    }

    /// `DPCTRL`. Bit 0 resets the display clock and its interrupts; bits 1, 8, 9 and 10 are the
    /// display's enable, memory refresh, sync output and column table lock.
    fn write_display_control(&mut self, value: u16) {
        if value & 1 != 0 {
            self.clock = 0;
            self.displaying = Displaying::None;

            let display_interrupts =
                INTPND_GAMESTART | INTPND_FRAMESTART | INTPND_LFBEND | INTPND_RFBEND;
            self.interrupt_pending &= !display_interrupts;
            self.interrupt_enabled &= !display_interrupts;
        }

        self.display_enabled = value & (1 << 1) != 0;
        self.refresh_ram = value & (1 << 8) != 0;
        self.sync_enabled = value & (1 << 9) != 0;
        self.lock_column_table = value & (1 << 10) != 0;
    }

    /// `XPCTRL`. Bit 0 resets the drawing process and its interrupts, bit 1 enables drawing and
    /// the top five bits of the high byte are `SBCMP`.
    fn write_drawing_control(&mut self, value: u16) {
        if value & 1 != 0 {
            self.in_drawing = false;
            self.drawing_cycle_count = 0;
            self.sbout_high_cycles = 0;
            self.render.sbout = false;
            self.render.sbcount = 0;

            let drawing_interrupts = INTPND_XPEND | INTPND_SBHIT | INTPND_TIMEERR;
            self.interrupt_enabled &= !drawing_interrupts;
            self.interrupt_pending &= !drawing_interrupts;
        }

        self.drawing_enabled = value & (1 << 1) != 0;
        self.render.sbcmp = ((value >> 8) & 0x1F) as u8;
    }

    /// One cycle of the display clock and the drawing process, which run in parallel.
    fn step_cycle(&mut self) {
        match self.clock {
            // Raise FCLK and start the frame.
            0 => self.start_frame(),
            LEFT_FRAME_BUFFER_CYCLE_OFFSET => {
                self.show_framebuffer();

                if self.display_enabled && self.sync_enabled {
                    self.displaying = Displaying::Left;
                }
            }
            LEFT_FRAME_BUFFER_COMPLETE_CYCLE_OFFSET => {
                if self.display_enabled {
                    self.interrupt_pending |= INTPND_LFBEND;
                    self.displaying = Displaying::None;
                }
            }
            FCLK_LOW_CYCLE_OFFSET => self.fclk = false,
            RIGHT_FRAME_BUFFER_CYCLE_OFFSET => {
                // The right eye shows the same framebuffer; only the eye offset differs, and that
                // is the display's, not the VIP's (S6).
                if self.display_enabled && self.sync_enabled {
                    self.displaying = Displaying::Right;
                }
            }
            RIGHT_FRAME_BUFFER_COMPLETE_CYCLE_OFFSET => {
                if self.display_enabled {
                    self.interrupt_pending |= INTPND_RFBEND;
                }

                self.displaying = Displaying::None;
            }
            _ => {}
        }

        if self.in_drawing {
            self.drawing_cycle_count += 1;

            if self.drawing_cycle_count == DRAWING_BLOCK_CYCLES {
                self.drawing_cycle_count = 0;

                if self.render.sbcount < DRAWING_BLOCK_COUNT as u8 {
                    draw_block_row(&mut self.vram, &self.render, self.render.sbcount);

                    if self.render.sbcount == 0 {
                        // The first eight rows above used the previous background colour.
                        self.render.last_bkcol = self.render.bkcol;
                    }

                    if self.render.sbcount == self.render.sbcmp {
                        self.interrupt_pending |= INTPND_SBHIT;
                        self.sbout_high_cycles = 0;
                        self.render.sbout = true;
                    }

                    self.render.sbcount += 1;
                } else {
                    self.in_drawing = false;
                    self.interrupt_pending |= INTPND_XPEND;
                }
            }
        }

        self.clock += 1;

        if self.clock == FRAME_CYCLES {
            self.clock = 0;
        }

        if self.render.sbout {
            self.sbout_high_cycles += 1;

            if self.sbout_high_cycles == SBOUT_HIGH_CYCLES {
                self.render.sbout = false;
            }
        }
    }

    fn start_frame(&mut self) {
        self.fclk = true;
        self.interrupt_pending |= INTPND_FRAMESTART;
        self.frame_count += 1;

        if self.frame_count > self.frmcyc {
            self.frame_count = 0;

            self.start_drawing_frame();
        }
    }

    fn start_drawing_frame(&mut self) {
        self.interrupt_pending |= INTPND_GAMESTART;

        if self.drawing_enabled {
            // Draw into the framebuffer that is not being shown.
            self.render.drawing_framebuffer_1 = !self.render.drawing_framebuffer_1;
            self.render.sbcount = 0;
            self.drawing_cycle_count = 0;
            self.in_drawing = true;
        }
        // With drawing disabled nothing is drawn and XPEND never fires.
    }

    /// Copies the frame buffer that is not being drawn into the two native buffers, mapping the
    /// two-bit pixels through the brightness registers onto the panel's four shades.
    fn show_framebuffer(&mut self) {
        if !self.display_enabled || !self.sync_enabled {
            return;
        }

        self.shown = true;
        self.shown_framebuffer_1 = !self.render.drawing_framebuffer_1;
        self.shown_brightness = [
            self.render.brightness_a,
            self.render.brightness_b,
            self.render.brightness_c,
        ];
        self.project_frames();
    }

    /// Maps the frame buffer pair through the brightness of the last readout into the native
    /// buffers. `show_framebuffer` latches that trio and calls this; `load_state` restores the
    /// latch and calls it to rebuild the same pixels, which is why the state does not carry them.
    fn project_frames(&mut self) {
        let (left_address, right_address) = framebuffer_addresses(self.shown_framebuffer_1);

        // Pixels range 0-127 in brightness on the panel, so double them to use 0-255; the third
        // shade may exceed it and is clamped.
        let brightness_a = (u16::from(self.shown_brightness[0]) * 2).min(255) as u8;
        let brightness_b = (u16::from(self.shown_brightness[1]) * 2).min(255) as u8;
        let brightness_c = ((u16::from(self.shown_brightness[0])
            + u16::from(self.shown_brightness[1])
            + u16::from(self.shown_brightness[2]))
            * 2)
        .min(255) as u8;

        for x in 0..FRAME_WIDTH {
            for y in 0..FRAME_HEIGHT {
                // Pixels are stored in columns: x's 256 rows come before x + 1's.
                let pixel_byte_index = ((x * FRAME_BUFFER_HEIGHT + y) >> 2) as u32;
                let bit_index = (y & 0x3) << 1;

                let left = (self.vram.get_u8(left_address + pixel_byte_index) >> bit_index) & 0x3;
                let right = (self.vram.get_u8(right_address + pixel_byte_index) >> bit_index) & 0x3;

                let shade = |pixel: u8| match pixel {
                    0 => 0,
                    1 => brightness_a,
                    2 => brightness_b,
                    _ => brightness_c,
                };

                let index = y * FRAME_WIDTH + x;
                self.left_frame[index] = shade(left);
                self.right_frame[index] = shade(right);
            }
        }
    }

    /// Appends the VIP to a state blob: §7's VIP row, as its 256 KiB memory map and then a
    /// length-prefixed register block.
    ///
    /// S5 (affine worlds, objects, the column table) reads its parameters and tables out of
    /// memory, which is the first part, so only new *registers* or counters need a field here:
    /// append them to `registers` and extend `load_state`'s reader in step, bumping
    /// [`crate::state::STATE_VERSION`]. A block longer than this build knows is refused rather
    /// than half-read.
    pub(crate) fn save_state(&self, w: &mut StateWriter) {
        // The memory map: frame buffers, character tables, maps, world attributes, object table
        // and column table.
        w.raw(&*self.vram.bytes);

        let mut registers = StateWriter::new();
        registers.u16(self.interrupt_pending);
        registers.u16(self.interrupt_enabled);
        registers.bool(self.display_enabled);
        registers.bool(self.refresh_ram);
        registers.bool(self.fclk);
        registers.bool(self.sync_enabled);
        registers.bool(self.lock_column_table);
        registers.bool(self.drawing_enabled);
        registers.u8(self.frmcyc);
        registers.u8(self.last_left_column_table_index);
        registers.u8(self.last_right_column_table_index);
        registers.usize(self.clock);
        registers.usize(self.sbout_high_cycles);
        registers.bool(self.in_drawing);
        registers.usize(self.drawing_cycle_count);
        registers.u8(self.frame_count);
        registers.u8(match self.displaying {
            Displaying::None => 0,
            Displaying::Left => 1,
            Displaying::Right => 2,
        });
        registers.u8(self.render.bkcol);
        registers.u8(self.render.last_bkcol);
        registers.u8(self.render.sbcount);
        registers.u8(self.render.sbcmp);
        registers.bool(self.render.sbout);
        registers.u16(self.render.object_group_end0);
        registers.u16(self.render.object_group_end1);
        registers.u16(self.render.object_group_end2);
        registers.u16(self.render.object_group_end3);
        registers.u8(self.render.brightness_a);
        registers.u8(self.render.brightness_b);
        registers.u8(self.render.brightness_c);
        registers.u8(self.render.led_rest_duration);
        for palette in [
            self.render.background_palette_control0,
            self.render.background_palette_control1,
            self.render.background_palette_control2,
            self.render.background_palette_control3,
            self.render.object_palette_control0,
            self.render.object_palette_control1,
            self.render.object_palette_control2,
            self.render.object_palette_control3,
        ] {
            registers.u8(palette.character1);
            registers.u8(palette.character2);
            registers.u8(palette.character3);
        }
        registers.bool(self.render.drawing_framebuffer_1);
        registers.bool(self.shown);
        registers.bool(self.shown_framebuffer_1);
        registers.raw(&self.shown_brightness);
        w.bytes(&registers.finish());
    }

    /// Restores what [`Self::save_state`] wrote, then rebuilds the native buffers.
    pub(crate) fn load_state(&mut self, r: &mut StateReader<'_>) -> Result<(), StateError> {
        let mut vram = Vram::new();
        r.raw_into(&mut vram.bytes[..])?;

        let block = r.bytes_vec()?;
        let mut r = StateReader::new(&block);
        let interrupt_pending = r.u16()?;
        let interrupt_enabled = r.u16()?;
        let display_enabled = r.bool()?;
        let refresh_ram = r.bool()?;
        let fclk = r.bool()?;
        let sync_enabled = r.bool()?;
        let lock_column_table = r.bool()?;
        let drawing_enabled = r.bool()?;
        let frmcyc = r.u8()?;
        let last_left_column_table_index = r.u8()?;
        let last_right_column_table_index = r.u8()?;
        let clock = r.usize()?;
        let sbout_high_cycles = r.usize()?;
        let in_drawing = r.bool()?;
        let drawing_cycle_count = r.usize()?;
        let frame_count = r.u8()?;
        let displaying = match r.u8()? {
            0 => Displaying::None,
            1 => Displaying::Left,
            2 => Displaying::Right,
            _ => return Err(StateError::BadValue),
        };

        let mut render = RenderState::new();
        render.bkcol = r.u8()?;
        render.last_bkcol = r.u8()?;
        render.sbcount = r.u8()?;
        render.sbcmp = r.u8()?;
        render.sbout = r.bool()?;
        render.object_group_end0 = r.u16()?;
        render.object_group_end1 = r.u16()?;
        render.object_group_end2 = r.u16()?;
        render.object_group_end3 = r.u16()?;
        render.brightness_a = r.u8()?;
        render.brightness_b = r.u8()?;
        render.brightness_c = r.u8()?;
        render.led_rest_duration = r.u8()?;
        for palette in [
            &mut render.background_palette_control0,
            &mut render.background_palette_control1,
            &mut render.background_palette_control2,
            &mut render.background_palette_control3,
            &mut render.object_palette_control0,
            &mut render.object_palette_control1,
            &mut render.object_palette_control2,
            &mut render.object_palette_control3,
        ] {
            palette.character1 = r.u8()?;
            palette.character2 = r.u8()?;
            palette.character3 = r.u8()?;
        }
        render.drawing_framebuffer_1 = r.bool()?;

        let shown = r.bool()?;
        let shown_framebuffer_1 = r.bool()?;
        let mut shown_brightness = [0u8; 3];
        r.raw_into(&mut shown_brightness)?;

        if r.remaining() != 0 {
            return Err(StateError::BadValue);
        }

        self.vram = vram;
        self.interrupt_pending = interrupt_pending;
        self.interrupt_enabled = interrupt_enabled;
        self.display_enabled = display_enabled;
        self.refresh_ram = refresh_ram;
        self.fclk = fclk;
        self.sync_enabled = sync_enabled;
        self.lock_column_table = lock_column_table;
        self.drawing_enabled = drawing_enabled;
        self.frmcyc = frmcyc;
        self.last_left_column_table_index = last_left_column_table_index;
        self.last_right_column_table_index = last_right_column_table_index;
        self.clock = clock;
        self.sbout_high_cycles = sbout_high_cycles;
        self.in_drawing = in_drawing;
        self.drawing_cycle_count = drawing_cycle_count;
        self.frame_count = frame_count;
        self.displaying = displaying;
        self.render = render;
        self.shown = shown;
        self.shown_framebuffer_1 = shown_framebuffer_1;
        self.shown_brightness = shown_brightness;

        if shown {
            self.project_frames();
        } else {
            self.left_frame.fill(0);
            self.right_frame.fill(0);
        }
        Ok(())
    }
}

impl Default for Vip {
    fn default() -> Self {
        Self::new()
    }
}

/// The character tables' second addresses: four 8 KiB windows at `0x78000`, one per table.
fn character_table_remap(address: u32) -> u32 {
    match address {
        0x07_8000..=0x07_9FFF => (address & 0x1FFF) + CHARACTER_TABLE_0,
        0x07_A000..=0x07_BFFF => (address & 0x1FFF) + CHARACTER_TABLE_1,
        0x07_C000..=0x07_DFFF => (address & 0x1FFF) + CHARACTER_TABLE_2,
        _ => (address & 0x1FFF) + CHARACTER_TABLE_3,
    }
}

/// Draws one block row (1×8) for every world, in reverse world order, into the framebuffer that is
/// not being shown. The hardware draws eight pixels at a time, not whole rows; without racing the
/// beam there is nothing to gain from it, and `SBCOUNT` is what software watches.
fn draw_block_row(vram: &mut Vram, state: &RenderState, block: u8) {
    let (left_address, right_address) = framebuffer_addresses(state.drawing_framebuffer_1);

    // Clear the block to the background colour: four two-bit pixels in each of two bytes.
    let clear = u16::from(
        (state.last_bkcol << 6)
            | (state.last_bkcol << 4)
            | (state.last_bkcol << 2)
            | state.last_bkcol,
    );
    let clear = (clear << 8) | clear;

    let y = u32::from(block) * 8;

    for x in 0..FRAME_WIDTH {
        let pixel_byte_index = ((x * FRAME_BUFFER_HEIGHT + y as usize) >> 2) as u32;
        vram.set_u16(left_address + pixel_byte_index, clear);
        vram.set_u16(right_address + pixel_byte_index, clear);
    }

    for index in (0..WORLD_COUNT).rev() {
        let world = World::parse(vram, index);

        if world.end {
            break;
        }
        if world.display_state == WorldDisplayState::Dummy {
            continue;
        }

        let (render_left, render_right) = match world.display_state {
            WorldDisplayState::Left => (true, false),
            WorldDisplayState::Right => (false, true),
            WorldDisplayState::Both => (true, true),
            WorldDisplayState::Dummy => (false, false),
        };

        match world.background_type {
            BackgroundType::Standard | BackgroundType::HBias => {
                let hbias = world.background_type == BackgroundType::HBias;

                if render_left {
                    draw_normal_background(vram, state, &world, true, hbias, y);
                }
                if render_right {
                    draw_normal_background(vram, state, &world, false, hbias, y);
                }
            }
            // S5: an affine world's background and an object world's objects.
            BackgroundType::Affine | BackgroundType::Obj => {}
        }
    }
}

/// Walks the world's window and paints its background for one eye, a character run at a time.
///
/// `block_start_y` is the first of the eight rows being drawn. The window is clipped to the block
/// and the frame before either loop runs, rather than tested inside them: upstream skips the same
/// rows and columns, but only after walking all of them for every block. The picture is the same;
/// the clipping is what keeps a full-screen frame inside the 4 ms budget of `02-virtual-boy.md` §9.
fn draw_normal_background(
    vram: &mut Vram,
    state: &RenderState,
    world: &World,
    left_eye: bool,
    hbias: bool,
    block_start_y: u32,
) {
    // Depth of the world in the picture: the left eye sees it to the left of centre, the right eye
    // to the right.
    let parallax_x = i64::from(world.background_x_destination)
        + if left_eye {
            -i64::from(world.background_parallax_destination)
        } else {
            i64::from(world.background_parallax_destination)
        };
    let destination_y = i64::from(world.background_y_destination);

    let world_height = i64::from(world.window_height) + 1;
    let world_width = i64::from(world.window_width) + 1;

    // The window columns and rows that land on this block.
    let first_column = parallax_x.max(0);
    let last_column = (parallax_x + world_width).min(FRAME_WIDTH as i64);
    let first_row = (i64::from(block_start_y) - destination_y).max(0);
    let last_row = (i64::from(block_start_y) + 8 - destination_y).min(world_height);

    if first_column >= last_column || first_row >= last_row {
        return;
    }

    for window_y in (first_row as u32)..(last_row as u32) {
        let pixel_y = (destination_y + i64::from(window_y)) as u32;

        let line_offset = if hbias {
            // An h-bias world has 16-bit line offsets per row: one for the left eye, and the
            // right eye's at the next halfword.
            let base_address = BACKGROUND_MAPS_START + world.param_base * 2 + window_y * 4;
            let address = if left_eye {
                base_address
            } else {
                base_address | 2
            };

            sign_extend_16(vram.get_u16(address), 13)
        } else {
            0
        };

        // The source coordinate moves one pixel per column, so the map and character reads are
        // done once per run of columns that land inside one character: eightfold fewer than
        // upstream's read per pixel, for the same picture. A run never crosses a character or a
        // background page boundary, because both are eight-pixel aligned.
        let source_y = window_y.wrapping_add(world.background_y_source as u32);
        let offset_y = source_y & 0x7;

        let mut window_x = (first_column - parallax_x) as u32;
        let last_window_x = (last_column - parallax_x) as u32;
        let mut source_x = window_x
            .wrapping_add(world.background_x_source as u32)
            .wrapping_add(line_offset as u32);
        source_x = if left_eye {
            source_x.wrapping_sub(world.background_parallax_source as u32)
        } else {
            source_x.wrapping_add(world.background_parallax_source as u32)
        };

        while window_x < last_window_x {
            let run = (8 - (source_x & 0x7)).min(last_window_x - window_x);
            let character = background_character(vram, world, source_x, source_y);
            let pixel_x = (parallax_x + i64::from(window_x)) as u32;

            draw_character_run(
                vram,
                state,
                left_eye,
                pixel_x,
                pixel_y,
                source_x & 0x7,
                offset_y,
                run,
                character,
            );

            window_x += run;
            source_x = source_x.wrapping_add(run);
        }
    }
}

/// The map entry — a character and its flags — that the world's background names at a source
/// coordinate, or the overplane character when the coordinate lies outside the background.
fn background_character(vram: &Vram, world: &World, background_x: u32, background_y: u32) -> u16 {
    let screen_x_size = 1 << world.screen_x_size;
    let screen_y_size = 1 << world.screen_y_size;

    // Every background is 512×512 pixels, and the world's screen is a grid of them.
    let total_background_width = screen_x_size * BACKGROUND_MAP_PIXELS;
    let total_background_height = screen_y_size * BACKGROUND_MAP_PIXELS;

    // Upstream compares x against the height and y against the width here, and takes the bounds
    // the other way round.
    let outside = world.overplane
        && (background_x >= total_background_width || background_y >= total_background_height);

    if outside {
        return vram
            .get_u16(BACKGROUND_MAPS_START + u32::from(world.overplane_character_index) * 2);
    }

    // The map the coordinate falls in, wrapping within the world's screen.
    let map_x = (background_x / BACKGROUND_MAP_PIXELS) & (screen_x_size - 1);
    let map_y = (background_y / BACKGROUND_MAP_PIXELS) & (screen_y_size - 1);

    let map_address = BACKGROUND_MAPS_START
        + u32::from(world.map_base_index) * BACKGROUND_MAP_STRIDE
        + (map_y * screen_x_size + map_x) * BACKGROUND_MAP_STRIDE;

    // A character is one 8×8 block of the 512×512 map, two bytes each.
    let character_x = (background_x & 0x1FF) / 8;
    let character_y = (background_y & 0x1FF) / 8;
    let character_address =
        map_address + (character_y * BACKGROUND_MAP_CHARACTERS + character_x) * 2;

    vram.get_u16(character_address)
}

/// Where a character's first row is: the top three bits of a map entry pick one of the four
/// character tables, and the low nine bits the 16-byte block inside it.
fn character_row_address(character_index: u16, row: u32) -> u32 {
    let local_index = u32::from(character_index & 0x1FF);
    let block = match character_index {
        0..=0x1FF => CHARACTER_TABLE_0 + u32::from(character_index) * 16,
        0x200..=0x3FF => CHARACTER_TABLE_1 + local_index * 16,
        0x400..=0x5FF => CHARACTER_TABLE_2 + local_index * 16,
        _ => CHARACTER_TABLE_3 + local_index * 16,
    };

    block + row * 2
}

/// Draws `count` pixels of one character row starting at the character's column `offset_x`, one
/// 2-bit pixel at a time, flipped or not, through the palette the map entry names.
#[allow(clippy::too_many_arguments)]
fn draw_character_run(
    vram: &mut Vram,
    state: &RenderState,
    left_eye: bool,
    x: u32,
    y: u32,
    offset_x: u32,
    offset_y: u32,
    count: u32,
    character: u16,
) {
    let palette = match character >> 14 {
        0 => state.background_palette_control0,
        1 => state.background_palette_control1,
        2 => state.background_palette_control2,
        _ => state.background_palette_control3,
    };

    let offset_y = if character & 0x1000 != 0 {
        7 - offset_y
    } else {
        offset_y
    };
    let row = vram.get_u16(character_row_address(character & 0x7FF, offset_y));

    // A row of eight transparent pixels is a blank row of a blank character; that is most of a
    // real map, and skipping it costs one test.
    if row == 0 {
        return;
    }

    let horizontal_flip = character & 0x2000 != 0;

    let (left_address, right_address) = framebuffer_addresses(state.drawing_framebuffer_1);
    let base = if left_eye {
        left_address
    } else {
        right_address
    };

    // What each of the four pixel values draws; zero leaves the background showing.
    let shades = [
        0,
        palette.character1,
        palette.character2,
        palette.character3,
    ];

    // The framebuffer holds four pixels per byte, in columns: consecutive x are 64 bytes apart and
    // y picks the two bits inside the byte.
    let pixel_shift = (y & 0x3) * 2;
    let removal_mask = !(0x3u8 << pixel_shift);
    let column = (y >> 2) + base;

    for step in 0..count {
        let offset = offset_x + step;
        let shift = if horizontal_flip {
            (7 - offset) * 2
        } else {
            offset * 2
        };

        let pixel = shades[((row >> shift) & 0x3) as usize];

        if pixel == 0 {
            continue;
        }

        let address = column + (x + step) * (FRAME_BUFFER_HEIGHT as u32 / 4);
        let existing = vram.get_u8(address);
        vram.set_u8(address, (existing & removal_mask) | (pixel << pixel_shift));
    }
}
