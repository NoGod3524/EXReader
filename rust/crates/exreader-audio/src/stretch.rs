// SPDX-License-Identifier: MIT

//! Bounded native WSOLA pitch-preserving time stretcher mirroring
//! `exr_stretch_*` in `include/exr/audio.h` and `src/stretch.c`.

use std::f64::consts::PI;

use exreader_core::error::{Control, Error, Result, Stage, check_cancelled, poll_control};

use crate::wave::MAX_AUDIO_READ_FRAMES;

const STRETCH_Q: u64 = 1u64 << 32;

/// Snapshot of WSOLA time-stretcher state (`exr_stretch_state`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StretchState {
    /// Fixed input/output sample rate in Hz.
    pub sample_rate: u32,
    /// Fixed channel count (`1..=8`).
    pub channels: u32,
    /// Quantized Q32 playback rate reported by the engine.
    pub rate: f64,
    /// Total input frames accepted so far.
    pub input_frames: u64,
    /// Total output frames pulled so far.
    pub output_frames: u64,
    /// Input frames currently buffered in the ring.
    pub input_buffered: usize,
    /// Output frames currently queued for pull.
    pub output_buffered: usize,
    /// Nominal algorithmic latency in frames (`0` at rate `1.0`).
    pub latency_frames: usize,
    /// Whether [`Stretch::finish`] has been called.
    pub finished: bool,
    /// Whether finished and all exact target frames have been pulled.
    pub drained: bool,
}

/// Bounded pitch-preserving WSOLA time stretcher (`exr_stretch`).
pub struct Stretch {
    sample_rate: u32,
    channels: u32,
    rate: u64,
    input_frames: u64,
    output_frames: u64,
    generated: u64,
    goal: u64,
    base: u64,
    hop: usize,
    search: usize,
    capacity: usize,
    head: usize,
    count: usize,
    pending_at: usize,
    pending_count: usize,
    input: Vec<f32>,
    tail: Vec<f32>,
    pending: Vec<f32>,
    window: Vec<f32>,
    initialized: bool,
    finished: bool,
}

fn quantize_rate(rate: f64) -> Result<u64> {
    if !rate.is_finite() || !(0.5..=2.0).contains(&rate) {
        return Err(Error::argument(
            "Time-stretch rate must be between 0.5 and 2",
        ));
    }
    Ok((rate * (STRETCH_Q as f64) + 0.5).floor() as u64)
}

/// Exact `round(n * 2^32 / denominator)`.
fn stretch_duration(n: u64, denominator: u64) -> Option<u64> {
    let numerator = u128::from(n) << 32;
    let denom = u128::from(denominator);
    let half = denom / 2;
    let rounded = numerator.checked_add(half)? / denom;
    u64::try_from(rounded).ok()
}

/// Exact `round(position * rate / 2^32)` matching C's split 32-bit multiply.
fn stretch_position(position: u64, rate: u64) -> Option<u64> {
    let integer = rate >> 32;
    let fraction = rate & (STRETCH_Q - 1);
    let high = position >> 32;
    let low = position & (STRETCH_Q - 1);
    let whole = position.checked_mul(integer)?;
    let small = high
        .checked_mul(fraction)?
        .checked_add((low * fraction + STRETCH_Q / 2) >> 32)?;
    whole.checked_add(small)
}

fn distance(a: u64, b: u64) -> u64 {
    a.abs_diff(b)
}

fn better_candidate(score: f64, candidate: u64, best_score: f64, best: u64, desired: u64) -> bool {
    if score > best_score + 1e-12 {
        return true;
    }
    (score - best_score).abs() <= 1e-12
        && (distance(candidate, desired) < distance(best, desired)
            || (distance(candidate, desired) == distance(best, desired) && candidate < best))
}

impl Stretch {
    /// Construct a new WSOLA time stretcher (`exr_stretch_create`).
    pub fn create(sample_rate: u32, channels: u32, rate: f64) -> Result<Self> {
        if !(7_350..=192_000).contains(&sample_rate) || channels == 0 || channels > 8 {
            return Err(Error::argument(
                "Time-stretch requires 7350-192000 Hz and one to eight channels",
            ));
        }
        let fixed = quantize_rate(rate)?;
        let hop = (sample_rate as usize + 50) / 100;
        let search = (sample_rate as usize + 100) / 200;
        let capacity = hop * 8 + search * 4;
        let ch = channels as usize;
        let mut window = Vec::with_capacity(hop);
        for i in 0..hop {
            window.push((0.5 - 0.5 * (PI * (i as f64 + 0.5) / hop as f64).cos()) as f32);
        }
        Ok(Self {
            sample_rate,
            channels,
            rate: fixed,
            input_frames: 0,
            output_frames: 0,
            generated: 0,
            goal: 0,
            base: 0,
            hop,
            search,
            capacity,
            head: 0,
            count: 0,
            pending_at: 0,
            pending_count: 0,
            input: vec![0.0; capacity * ch],
            tail: vec![0.0; hop * ch],
            pending: vec![0.0; hop * ch],
            window,
            initialized: false,
            finished: false,
        })
    }

    /// Snapshot current state (`exr_stretch_get`).
    pub fn get(&self) -> StretchState {
        StretchState {
            sample_rate: self.sample_rate,
            channels: self.channels,
            rate: (self.rate as f64) / (STRETCH_Q as f64),
            input_frames: self.input_frames,
            output_frames: self.output_frames,
            input_buffered: self.count,
            output_buffered: self.pending_count,
            latency_frames: if self.rate == STRETCH_Q {
                0
            } else {
                self.hop * 2 + self.search
            },
            finished: self.finished,
            drained: self.finished && self.output_frames == self.goal,
        }
    }

    /// Push interleaved finite `f32` frames into the bounded ring buffer
    /// (`exr_stretch_push`). Returns accepted frame count (`<= frames`).
    pub fn push(
        &mut self,
        input: &[f32],
        frames: usize,
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        let ch = self.channels as usize;
        let required = frames
            .checked_mul(ch)
            .ok_or_else(|| Error::argument("Time-stretch input size overflows"))?;
        if self.finished || input.len() < required {
            return Err(Error::argument(
                "Invalid, finished, or undersized time-stretch input",
            ));
        }
        if frames > MAX_AUDIO_READ_FRAMES {
            return Err(Error::limit("Time-stretch input exceeds 65536 frames"));
        }
        for &s in &input[..required] {
            if !s.is_finite() {
                return Err(Error::argument("Time-stretch input must be finite"));
            }
        }
        let n = (self.capacity - self.count).min(frames);
        if (n as u64) > u64::MAX - self.input_frames {
            return Err(Error::limit("Time-stretch input timeline overflows"));
        }
        poll_control(control, Stage::Read, 0, n as u64)?;
        for i in 0..n {
            let slot = (self.head + self.count + i) % self.capacity;
            let dst = slot * ch;
            let src = i * ch;
            self.input[dst..dst + ch].copy_from_slice(&input[src..src + ch]);
        }
        self.count += n;
        self.input_frames += n as u64;
        Ok(n)
    }

    /// Pull up to `frames` stretched interleaved `f32` frames
    /// (`exr_stretch_pull`). Zeros `output[..frames * channels]` on failure or
    /// beyond available samples.
    pub fn pull(
        &mut self,
        output: &mut [f32],
        frames: usize,
        control: Option<&Control<'_>>,
    ) -> Result<usize> {
        let ch = self.channels as usize;
        let required = frames
            .checked_mul(ch)
            .ok_or_else(|| Error::argument("Time-stretch output size overflows"))?;
        if output.len() < required {
            return Err(Error::argument("Invalid or undersized time-stretch output"));
        }
        if frames > MAX_AUDIO_READ_FRAMES {
            return Err(Error::limit("Time-stretch output exceeds 65536 frames"));
        }
        output[..required].fill(0.0);
        check_cancelled(control)?;
        if frames == 0 {
            return Ok(0);
        }

        let n = if self.rate == STRETCH_Q {
            let n = self.count.min(frames);
            poll_control(control, Stage::Read, 0, n as u64)?;
            for i in 0..n {
                let slot = (self.head + i) % self.capacity;
                let src = slot * ch;
                let dst = i * ch;
                output[dst..dst + ch].copy_from_slice(&self.input[src..src + ch]);
            }
            self.discard(self.base + n as u64);
            self.generated += n as u64;
            n
        } else {
            if self.pending_count == 0 {
                self.generate(control)?;
            }
            let n = self.pending_count.min(frames);
            poll_control(control, Stage::Read, n as u64, n as u64)?;
            if n > 0 {
                let src = self.pending_at * ch;
                let len = n * ch;
                output[..len].copy_from_slice(&self.pending[src..src + len]);
            }
            self.pending_at += n;
            self.pending_count -= n;
            n
        };
        self.output_frames += n as u64;
        Ok(n)
    }

    /// Close input stream so remaining frames can be drained (`exr_stretch_finish`).
    pub fn finish(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        let goal = stretch_duration(self.input_frames, self.rate)
            .ok_or_else(|| Error::limit("Time-stretch final duration overflows"))?;
        if goal < self.generated {
            return Err(Error::format("Time-stretch generated past final duration"));
        }
        self.goal = goal;
        self.finished = true;
        Ok(())
    }

    /// Reset all buffered state and change playback rate (`exr_stretch_reset`).
    pub fn reset(&mut self, rate: f64) -> Result<()> {
        let fixed = quantize_rate(rate)?;
        self.rate = fixed;
        self.input_frames = 0;
        self.output_frames = 0;
        self.generated = 0;
        self.goal = 0;
        self.base = 0;
        self.head = 0;
        self.count = 0;
        self.pending_at = 0;
        self.pending_count = 0;
        self.initialized = false;
        self.finished = false;
        self.tail.fill(0.0);
        Ok(())
    }

    fn sample(&self, frame: u64, channel: usize) -> f32 {
        if frame < self.base || frame >= self.input_frames {
            return 0.0;
        }
        let offset = (self.head + (frame - self.base) as usize) % self.capacity;
        self.input[offset * (self.channels as usize) + channel]
    }

    fn discard(&mut self, before: u64) {
        if before <= self.base {
            return;
        }
        let n = ((before - self.base).min(self.count as u64)) as usize;
        self.base += n as u64;
        self.head = (self.head + n) % self.capacity;
        self.count -= n;
    }

    fn score(&self, candidate: u64, channel: usize, stride: usize) -> f64 {
        let ch = self.channels as usize;
        let mut dot = 0.0_f64;
        let mut reference = 0.0_f64;
        let mut energy = 0.0_f64;
        let mut i = 0usize;
        while i < self.hop {
            let a = f64::from(self.tail[i * ch + channel]);
            let b = f64::from(self.sample(candidate + i as u64, channel));
            dot += a * b;
            reference += a * a;
            energy += b * b;
            i += stride;
        }
        if reference < 1e-30 || energy < 1e-30 {
            return -2.0;
        }
        dot / (reference * energy).sqrt()
    }

    fn generate(&mut self, control: Option<&Control<'_>>) -> Result<()> {
        if self.finished && self.generated >= self.goal {
            return Ok(());
        }
        let ch = self.channels as usize;
        let mut chosen = 0u64;
        if self.initialized {
            let desired = stretch_position(self.generated, self.rate)
                .ok_or_else(|| Error::limit("Time-stretch analysis timeline overflows"))?;
            if desired > u64::MAX - self.search as u64 - (self.hop * 2) as u64 {
                return Err(Error::limit("Time-stretch analysis timeline overflows"));
            }
            let mut low = desired.saturating_sub(self.search as u64);
            let mut high = desired + self.search as u64;
            if !self.finished && high + (self.hop * 2) as u64 > self.input_frames {
                return Ok(());
            }
            if self.finished && high >= self.input_frames {
                high = self.input_frames.saturating_sub(1);
            }
            if low > high {
                low = high;
            }
            if low < self.base {
                return Err(Error::format("Time-stretch input history is unavailable"));
            }
            chosen = desired.clamp(low, high);

            let mut best_energy = 0.0_f64;
            let mut channel = 0usize;
            for c in 0..ch {
                let mut total = 0.0_f64;
                for i in 0..self.hop {
                    let s = f64::from(self.tail[i * ch + c]);
                    total += s * s;
                }
                if total > best_energy {
                    best_energy = total;
                    channel = c;
                }
            }

            if best_energy > 1e-30 {
                let step = (self.sample_rate as usize / 4_000).max(1) as u64;
                let coarse = (self.hop / 128).max(1);
                let fine = (self.hop / 256).max(1);
                let mut j = 0u64;
                let mut best_score = self.score(chosen, channel, coarse);
                let mut candidate = low;
                loop {
                    let sc = self.score(candidate, channel, coarse);
                    if better_candidate(sc, candidate, best_score, chosen, desired) {
                        chosen = candidate;
                        best_score = sc;
                    }
                    if j.trailing_zeros() >= 4 {
                        poll_control(control, Stage::Read, j, 0)?;
                    }
                    j += 1;
                    if high - candidate < step {
                        break;
                    }
                    candidate += step;
                }
                let end_sc = self.score(high, channel, coarse);
                if better_candidate(end_sc, high, best_score, chosen, desired) {
                    chosen = high;
                }
                candidate = chosen.saturating_sub(step).max(low);
                let stop = chosen.saturating_add(step).min(high);
                best_score = self.score(chosen, channel, fine);
                loop {
                    let sc = self.score(candidate, channel, fine);
                    if better_candidate(sc, candidate, best_score, chosen, desired) {
                        chosen = candidate;
                        best_score = sc;
                    }
                    if j.trailing_zeros() >= 4 {
                        poll_control(control, Stage::Read, j, 0)?;
                    }
                    j += 1;
                    if candidate == stop {
                        break;
                    }
                    candidate += 1;
                }
            }
        } else if !self.finished && self.input_frames < (self.hop * 2) as u64 {
            return Ok(());
        }

        check_cancelled(control)?;
        let n = if self.finished {
            ((self.goal - self.generated).min(self.hop as u64)) as usize
        } else {
            self.hop
        };
        if self.generated > u64::MAX - n as u64 {
            return Err(Error::limit("Time-stretch output timeline overflows"));
        }
        for i in 0..self.hop {
            let w = f64::from(self.window[i]);
            for c in 0..ch {
                let at = i * ch + c;
                let current = f64::from(self.sample(chosen + i as u64, c));
                self.pending[at] = if self.initialized {
                    let tail_v = f64::from(self.tail[at]);
                    (tail_v + (current - tail_v) * w) as f32
                } else {
                    current as f32
                };
                self.tail[at] = self.sample(chosen + self.hop as u64 + i as u64, c);
            }
        }
        self.initialized = true;
        self.pending_at = 0;
        self.pending_count = n;
        self.generated += n as u64;
        if self.finished && self.generated == self.goal {
            self.discard(self.input_frames);
        } else if let Some(next) = stretch_position(self.generated, self.rate) {
            self.discard(next.saturating_sub(self.search as u64));
        }
        Ok(())
    }
}
