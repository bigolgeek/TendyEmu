pub mod regs;

use crate::audio::{self, AidBlock};
use crate::flipper::dsp;
use crate::scheduler;
use crate::system::{System, SystemId};

const AUDIO_DMA_BLOCK_BYTES: u32 = 32;
const AUDIO_DMA_FRAMES_PER_BLOCK: u64 = 8;

#[derive(Clone, Copy)]
pub struct AudioInterface {
    pub control: regs::AiControl,
    pub volume: regs::AiVolume,
    pub sample_counter: regs::AiSampleCounter,
    pub interrupt_timing: regs::AiInterruptTiming,
    pub sample_counter_base_cycle: u64,
    pub audio_dma_remaining_blocks: u16,
    pub audio_dma_current_addr: u32,
    /// TendyEmu spike edit: explicit padding, always zero (`assert_no_padding`).
    _pad: [u8; 2],
}

crate::savestate::assert_no_padding!(AudioInterface {
    control,
    volume,
    sample_counter,
    interrupt_timing,
    sample_counter_base_cycle,
    audio_dma_remaining_blocks,
    audio_dma_current_addr,
    _pad,
});

impl AudioInterface {
    pub fn new() -> Self {
        Self {
            control: regs::AiControl::from_raw(0).with_dsp_sample_rate(regs::SampleRate::Rate32KHz),
            volume: regs::AiVolume::from_raw(0),
            sample_counter: regs::AiSampleCounter::from_raw(0),
            interrupt_timing: regs::AiInterruptTiming::from_raw(0),
            sample_counter_base_cycle: 0,
            audio_dma_remaining_blocks: 0,
            audio_dma_current_addr: 0,
            _pad: [0; 2],
        }
    }

    #[inline(always)]
    pub fn interrupt_active(&self) -> bool {
        self.control.interrupt() && self.control.interrupt_mask()
    }

    /// Compute the current sample counter based on elapsed cycles
    #[inline(always)]
    pub fn sample_count(&self, system: SystemId, current_cycles: u64) -> u32 {
        if self.control.playback_status() != regs::Status::Play {
            return 0;
        }

        let elapsed = current_cycles.saturating_sub(self.sample_counter_base_cycle);
        let sample_rate = self.control.sample_rate().hz() as u128;
        ((elapsed as u128 * sample_rate) / scheduler::cpu_clock(system) as u128) as u32
    }
}

crate::mmio_device_dispatch! {
    read = ai_read,
    write = ai_write,
    registers = [
        regs::AiControl,
        regs::AiVolume,
        regs::AiInterruptTiming,
        regs::AiSampleCounter,
    ],
}

#[inline(always)]
pub fn start_audio_dma<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    if !sys.dsp.audio_dma_control.play() {
        return;
    }

    let blocks = sys.dsp.audio_dma_control.length();
    if blocks == 0 {
        stop_audio_dma(sys);
        return;
    }

    sys.scheduler
        .cancel(crate::scheduler::Handler::AiAudioDmaBlock);
    self::latch_audio_dma(sys);

    let addr = sys.dsp.audio_dma_start_addr.raw();
    let len = blocks as u32 * AUDIO_DMA_BLOCK_BYTES;

    tracing::debug!(addr = format!("{addr:08X}"), len, "AID DMA started");

    sys.scheduler.schedule_in(
        cycles_per_audio_dma_block(sys),
        crate::scheduler::Handler::AiAudioDmaBlock,
    );
}

#[inline(always)]
fn latch_audio_dma<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    sys.ai.audio_dma_remaining_blocks = sys.dsp.audio_dma_control.length();
    sys.ai.audio_dma_current_addr = sys.dsp.audio_dma_start_addr.raw();
}

#[inline(always)]
pub fn stop_audio_dma<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    sys.scheduler
        .cancel(crate::scheduler::Handler::AiAudioDmaBlock);
    sys.ai.audio_dma_remaining_blocks = 0;
}

#[inline(always)]
#[cfg_attr(feature = "hotpath", hotpath::measure)]
pub fn audio_dma_block_handler<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    if !sys.dsp.audio_dma_control.play() {
        stop_audio_dma(sys);
        return;
    }

    if sys.ai.audio_dma_remaining_blocks == 0 {
        self::latch_audio_dma(sys);
    }

    if sys.ai.audio_dma_remaining_blocks == 0 {
        stop_audio_dma(sys);
        return;
    }

    let block_bytes: [u8; 32] = {
        let src = sys.mmio.virt_slice(
            sys.ai.audio_dma_current_addr,
            AUDIO_DMA_BLOCK_BYTES as usize,
        );
        // TendyEmu spike edit: an unmapped/straddling block resolves to an empty slice.
        let mut buf = [0u8; 32];
        let n = src.len().min(buf.len());
        buf[..n].copy_from_slice(&src[..n]);
        buf
    };
    let frames: AidBlock = audio::decode_aid_block(&block_bytes);

    sys.audio_sink.push_stereo_block(&frames);
    sys.ai.audio_dma_current_addr = sys
        .ai
        .audio_dma_current_addr
        .wrapping_add(AUDIO_DMA_BLOCK_BYTES);

    sys.ai.audio_dma_remaining_blocks -= 1;

    if sys.ai.audio_dma_remaining_blocks == 0 {
        self::latch_audio_dma(sys);
        sys.dsp.csr.set_ai_interrupt(true);
        dsp::refresh_interrupts(sys);

        tracing::debug!(
            cycles = sys.scheduler.cycles,
            csr = format!("{:04X}", sys.dsp.csr.raw()),
            pi_intsr = format!("{:08X}", sys.pi.intsr.raw()),
            pi_intmr = format!("{:08X}", sys.pi.intmr.raw()),
            "Audio DMA completion"
        );
    }

    if sys.dsp.audio_dma_control.play() {
        sys.scheduler.schedule_in(
            cycles_per_audio_dma_block(sys),
            crate::scheduler::Handler::AiAudioDmaBlock,
        );
    } else {
        stop_audio_dma(sys);
    }
}

#[inline(always)]
fn cycles_per_audio_dma_block<const SYSTEM: SystemId>(sys: &System<SYSTEM>) -> u64 {
    let sample_rate = sys.ai.control.aid_sample_rate_hz() as u64;
    AUDIO_DMA_FRAMES_PER_BLOCK * scheduler::cpu_clock(SYSTEM) / sample_rate
}

#[inline(always)]
pub fn refresh_interrupts<const SYSTEM: SystemId>(sys: &mut System<SYSTEM>) {
    use crate::flipper::pi::InterruptFlag;

    let threshold = sys.ai.interrupt_timing.sample_count();
    if threshold != 0 {
        let count = sys.ai.sample_count(SYSTEM, sys.scheduler.cycles);
        sys.ai.sample_counter = regs::AiSampleCounter::from_raw(count);
        if count >= threshold {
            sys.ai.control = sys.ai.control.with_interrupt(true);
        }
    }

    if sys.ai.interrupt_active() {
        sys.pi.assert_interrupt(InterruptFlag::Ai);
    } else {
        sys.pi.clear_interrupt(InterruptFlag::Ai);
    }
}

// TendyEmu spike edit: RAM-end straddle coverage for the audio DMA caller (#269).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioSink;
    use crate::flipper::dsp::regs::AudioDmaControl;
    use crate::test_support::{assert_ram_intact, fresh_gamecube, seed_ram};
    use std::sync::{Arc, Mutex};

    struct RecordingSink(Arc<Mutex<Vec<AidBlock>>>);

    impl AudioSink for RecordingSink {
        fn push_stereo_i16(&mut self, _left: i16, _right: i16) {}

        fn push_stereo_block(&mut self, frames: &AidBlock) {
            self.0.lock().unwrap().push(*frames);
        }
    }

    #[test]
    fn audio_dma_block_at_ram_end_is_zero_filled() {
        let mut sys = fresh_gamecube();
        let tail = seed_ram(&mut sys.mmio);
        let blocks = Arc::new(Mutex::new(Vec::new()));
        sys.audio_sink = Box::new(RecordingSink(Arc::clone(&blocks)));

        sys.dsp.audio_dma_control = AudioDmaControl::from_raw(0).with_play(true).with_length(1);
        sys.ai.audio_dma_remaining_blocks = 1;
        // A 32-byte block starting 16 bytes before RAM end straddles it.
        sys.ai.audio_dma_current_addr = 0x817F_FFF0;

        audio_dma_block_handler(&mut sys);

        let pushed = blocks.lock().unwrap().clone();
        assert_eq!(pushed.len(), 1);
        assert_eq!(pushed[0], [(0, 0); 8]);
        assert_ram_intact(&sys.mmio, &tail);
    }
}
