//! Reverb, chorus, and a peak limiter.
//!
//! Reverb is a Freeverb-style bank of combs and allpasses. Chorus is a
//! modulated delay. Both add their wet signal to the dry mix. The limiter
//! pulls the stereo output back under full scale and releases slowly.

/// Stereo Freeverb. Delay lengths follow the usual 44100 Hz tunings and
/// scale with the output sample rate.
#[derive(Clone, Debug)]
pub(crate) struct Reverb {
    combs_l: Vec<Comb>,
    combs_r: Vec<Comb>,
    all_l: Vec<Allpass>,
    all_r: Vec<Allpass>,
    feedback: f32,
    damp: f32,
    width: f32,
    level: f32,
}

impl Reverb {
    pub(crate) fn new(sample_rate: f32) -> Self {
        Self::with_scale(sample_rate, 1.0)
    }

    /// Shorter tank. Same comb structure, tighter delays.
    pub(crate) fn plate(sample_rate: f32) -> Self {
        Self::with_scale(sample_rate, 0.55)
    }

    fn with_scale(sample_rate: f32, tank: f32) -> Self {
        let scale = (sample_rate / 44_100.0).max(0.25) * tank.max(0.25);
        let comb = |length: usize, spread: usize| {
            (
                Comb::new((length as f32 * scale) as usize),
                Comb::new(((length + spread) as f32 * scale) as usize),
            )
        };
        let all = |length: usize| {
            (
                Allpass::new((length as f32 * scale) as usize),
                Allpass::new(((length + 23) as f32 * scale) as usize),
            )
        };
        let pairs = [
            comb(1116, 23),
            comb(1188, 23),
            comb(1277, 23),
            comb(1356, 23),
            comb(1422, 23),
            comb(1491, 23),
            comb(1557, 23),
            comb(1617, 23),
        ];
        let mut combs_l = Vec::with_capacity(8);
        let mut combs_r = Vec::with_capacity(8);
        for (left, right) in pairs {
            combs_l.push(left);
            combs_r.push(right);
        }
        let allpasses = [all(556), all(441), all(341), all(225)];
        let mut all_l = Vec::with_capacity(4);
        let mut all_r = Vec::with_capacity(4);
        for (left, right) in allpasses {
            all_l.push(left);
            all_r.push(right);
        }
        Self {
            combs_l,
            combs_r,
            all_l,
            all_r,
            feedback: 0.84,
            damp: 0.2,
            width: 1.0,
            level: 1.0,
        }
    }

    /// `room` and `damp` are 0 to 1. Width 1 keeps the two tanks apart.
    /// Level 1 is the historical wet gain.
    pub(crate) fn set_params(&mut self, room: f32, damp: f32, width: f32, level: f32) {
        let room = room.clamp(0.0, 1.0);
        self.feedback = 0.7 + room * 0.28;
        self.damp = damp.clamp(0.0, 1.0);
        self.width = width.clamp(0.0, 1.0);
        self.level = level.max(0.0);
    }

    /// Add reverberated `mono` into interleaved `output`.
    pub(crate) fn process(&mut self, mono: &[f32], output: &mut [f32]) {
        let frames = mono.len().min(output.len() / 2);
        for (frame, input) in mono.iter().take(frames).enumerate() {
            let input = *input;
            let mut left = 0.0;
            let mut right = 0.0;
            for comb in &mut self.combs_l {
                left += comb.process(input, self.feedback, self.damp);
            }
            for comb in &mut self.combs_r {
                right += comb.process(input, self.feedback, self.damp);
            }
            for allpass in &mut self.all_l {
                left = allpass.process(left);
            }
            for allpass in &mut self.all_r {
                right = allpass.process(right);
            }
            let wet = 0.015 * self.level;
            let mix = self.width;
            let out_l = left * (0.5 + 0.5 * mix) + right * (0.5 - 0.5 * mix);
            let out_r = right * (0.5 + 0.5 * mix) + left * (0.5 - 0.5 * mix);
            let base = frame * 2;
            output[base] += out_l * wet;
            output[base + 1] += out_r * wet;
        }
    }
}

#[derive(Clone, Debug)]
struct Comb {
    buffer: Vec<f32>,
    index: usize,
    filter: f32,
}

impl Comb {
    fn new(length: usize) -> Self {
        Self {
            buffer: vec![0.0; length.max(8)],
            index: 0,
            filter: 0.0,
        }
    }

    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let output = self.buffer[self.index];
        self.filter = output * (1.0 - damp) + self.filter * damp;
        let store = input + self.filter * feedback;
        self.buffer[self.index] = if store.is_finite() { store } else { 0.0 };
        self.index += 1;
        if self.index == self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

#[derive(Clone, Debug)]
struct Allpass {
    buffer: Vec<f32>,
    index: usize,
}

impl Allpass {
    fn new(length: usize) -> Self {
        Self {
            buffer: vec![0.0; length.max(8)],
            index: 0,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.buffer[self.index];
        let output = delayed - input;
        self.buffer[self.index] = input + delayed * 0.5;
        self.index += 1;
        if self.index == self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

/// Stereo chorus: one modulated delay, heard from two phases.
#[derive(Clone, Debug)]
pub(crate) struct Chorus {
    buffer: Vec<f32>,
    write: usize,
    phase: f32,
    inc: f32,
    base: f32,
    depth: f32,
    voices: u8,
    level: f32,
    triangle: bool,
}

impl Chorus {
    pub(crate) fn new(sample_rate: f32) -> Self {
        let rate = sample_rate.max(1.0);
        let length = (rate * 0.05) as usize;
        Self {
            buffer: vec![0.0; length.max(32)],
            write: 0,
            phase: 0.0,
            inc: 0.8 / rate,
            base: rate * 0.012,
            depth: rate * 0.004,
            voices: 1,
            level: 0.6,
            triangle: false,
        }
    }

    pub(crate) fn configure(
        &mut self,
        voices: u8,
        level: f32,
        speed_hz: f32,
        depth_ms: f32,
        triangle: bool,
        sample_rate: f32,
    ) {
        let rate = sample_rate.max(1.0);
        self.voices = voices.clamp(1, 8);
        self.level = level.max(0.0);
        self.inc = speed_hz.max(0.0) / rate;
        self.depth = rate * (depth_ms.max(0.0) / 1000.0);
        self.triangle = triangle;
    }

    pub(crate) fn process(&mut self, mono: &[f32], output: &mut [f32]) {
        let frames = mono.len().min(output.len() / 2);
        let len = self.buffer.len() as f32;
        let voices = self.voices.max(1);
        for (frame, input) in mono.iter().take(frames).enumerate() {
            let input = *input;
            self.buffer[self.write] = input;
            let mut left = 0.0;
            let mut right = 0.0;
            for voice in 0..voices {
                let phase = (self.phase + f32::from(voice) / f32::from(voices)) % 1.0;
                let lfo = if self.triangle {
                    4.0 * (phase - 0.5).abs() - 1.0
                } else {
                    (phase * std::f32::consts::TAU).sin()
                };
                let side = if voice % 2 == 0 { lfo } else { -lfo };
                left += read_delay(&self.buffer, self.write, self.base + self.depth * side, len);
                right += read_delay(
                    &self.buffer,
                    self.write,
                    self.base + self.depth * (-side),
                    len,
                );
            }
            let gain = self.level / f32::from(voices);
            let base = frame * 2;
            output[base] += left * gain;
            output[base + 1] += right * gain;
            self.write += 1;
            if self.write == self.buffer.len() {
                self.write = 0;
            }
            self.phase = (self.phase + self.inc) % 1.0;
        }
    }
}

fn read_delay(buffer: &[f32], write: usize, delay: f32, len: f32) -> f32 {
    let delay = delay.clamp(1.0, len - 2.0);
    let pos = write as f32 - delay;
    let pos = if pos < 0.0 { pos + len } else { pos };
    let index = pos as usize;
    let frac = pos - index as f32;
    let a = buffer[index % buffer.len()];
    let b = buffer[(index + 1) % buffer.len()];
    a + (b - a) * frac
}

/// Smooth peak limiter. Gain drops as soon as a sample would exceed full
/// scale, then eases back toward unity.
#[derive(Clone, Debug)]
pub(crate) struct Limiter {
    gain: f32,
}

impl Limiter {
    pub(crate) fn new() -> Self {
        Self { gain: 1.0 }
    }

    pub(crate) fn process(&mut self, output: &mut [f32]) {
        for sample in output.iter_mut() {
            let magnitude = sample.abs();
            if magnitude > 1.0e-8 {
                let needed = 0.98 / magnitude;
                if needed < self.gain {
                    self.gain = needed;
                }
            }
            self.gain += (1.0 - self.gain) * 0.000_8;
            if self.gain > 1.0 {
                self.gain = 1.0;
            }
            *sample = (*sample * self.gain).clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reverb_rings_after_the_input_stops() {
        let mut reverb = Reverb::new(44_100.0);
        let mut dry = vec![0.0; 8_000];
        let mut send = vec![0.0; 4_000];
        send[0] = 1.0;
        reverb.process(&send, &mut dry);
        let early = dry.iter().map(|s| s.abs()).sum::<f32>();
        let mut later = vec![0.0; 8_000];
        reverb.process(&vec![0.0; 4_000], &mut later);
        let tail = later.iter().map(|s| s.abs()).sum::<f32>();
        assert!(early > 0.01, "early energy {early}");
        assert!(tail > 0.01, "reverb tail {tail}");
    }

    #[test]
    fn chorus_moves_a_sustained_send() {
        let mut chorus = Chorus::new(44_100.0);
        let send: Vec<f32> = (0..4_000)
            .map(|index| (index as f32 * 0.07).sin() * 0.4)
            .collect();
        let mut output = vec![0.0; 8_000];
        chorus.process(&send, &mut output);
        let unique = output
            .windows(2)
            .filter(|pair| (pair[0] - pair[1]).abs() > 1.0e-6)
            .count();
        assert!(unique > 100, "chorus produced {unique} moving samples");
    }

    #[test]
    fn limiter_holds_a_hot_signal_at_full_scale() {
        let mut limiter = Limiter::new();
        let mut buffer = vec![4.0; 1_000];
        limiter.process(&mut buffer);
        let peak = buffer.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        assert!(peak <= 1.0, "peak {peak}");
        assert!(peak > 0.5, "peak {peak}");
    }
}
