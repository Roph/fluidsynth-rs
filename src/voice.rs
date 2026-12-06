//! One playing note: sample oscillator, two envelopes, two LFOs, and a filter.

use crate::conv::{cb_to_amp, cents_to_hz, cents_to_ratio, convex, timecents_to_seconds};
use crate::gen::{
    self, ATTENUATION, CHORUS_SEND, COARSE_TUNE, END_ADDR_COARSE, END_ADDR_OFFSET,
    END_LOOP_ADDR_COARSE, END_LOOP_ADDR_OFFSET, EXCLUSIVE_CLASS, FILTER_FC, FILTER_Q, FINE_TUNE,
    GEN_COUNT, KEYNUM, KEY_TO_MOD_ENV_DECAY, KEY_TO_MOD_ENV_HOLD, KEY_TO_VOL_ENV_DECAY,
    KEY_TO_VOL_ENV_HOLD, MOD_ENV_ATTACK, MOD_ENV_DECAY, MOD_ENV_DELAY, MOD_ENV_HOLD,
    MOD_ENV_RELEASE, MOD_ENV_SUSTAIN, MOD_ENV_TO_FILTER, MOD_ENV_TO_PITCH, MOD_LFO_DELAY,
    MOD_LFO_FREQ, MOD_LFO_TO_FILTER, MOD_LFO_TO_PITCH, MOD_LFO_TO_VOL, OVERRIDE_ROOT_KEY, PAN,
    REVERB_SEND, SAMPLE_MODES, SCALE_TUNE, START_ADDR_COARSE, START_ADDR_OFFSET,
    START_LOOP_ADDR_COARSE, START_LOOP_ADDR_OFFSET, VIB_LFO_DELAY, VIB_LFO_FREQ, VIB_LFO_TO_PITCH,
    VOL_ENV_ATTACK, VOL_ENV_DECAY, VOL_ENV_DELAY, VOL_ENV_HOLD, VOL_ENV_RELEASE, VOL_ENV_SUSTAIN,
};
use crate::modulator::{ModInput, ModList};
use crate::sf2::SoundFont;

const AMP_FLOOR: f32 = 1.0e-4;
const STEAL_FADE: u16 = 64;

/// How the oscillator reads between samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Interpolation {
    /// Repeat the sample until the next index. No fractional read.
    None,
    /// Straight line between the two nearest samples.
    #[default]
    Linear,
    /// Four-point cubic. This is the default in [`crate::Settings`].
    Point4,
    /// Seven-point windowed sinc.
    Sinc7,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Delay,
    Attack,
    Hold,
    Decay,
    Sustain,
    Release,
    Finished,
}

#[derive(Clone, Copy)]
struct Envelope {
    stage: Stage,
    level: f32,
    counter: u32,
    attack_len: u32,
    hold_len: u32,
    decay_mul: f32,
    sustain: f32,
    release_mul: f32,
}

impl Envelope {
    fn new(
        delay: u32,
        attack: u32,
        hold: u32,
        decay_mul: f32,
        sustain: f32,
        release_mul: f32,
    ) -> Self {
        let attack_len = attack.max(1);
        let (stage, counter) = if delay > 0 {
            (Stage::Delay, delay)
        } else {
            (Stage::Attack, attack_len)
        };
        Self {
            stage,
            level: 0.0,
            counter,
            attack_len,
            hold_len: hold,
            decay_mul,
            sustain: sustain.clamp(0.0, 1.0),
            release_mul,
        }
    }

    fn next(&mut self) -> f32 {
        if !self.level.is_finite() {
            self.stage = Stage::Finished;
            self.level = 0.0;
            return 0.0;
        }
        match self.stage {
            Stage::Delay => {
                self.level = 0.0;
                self.counter = self.counter.saturating_sub(1);
                if self.counter == 0 {
                    self.stage = Stage::Attack;
                    self.counter = self.attack_len;
                }
            }
            Stage::Attack => {
                self.counter = self.counter.saturating_sub(1);
                let done = self.attack_len.saturating_sub(self.counter);
                let x = done as f32 / self.attack_len as f32;
                self.level = convex(x);
                if self.counter == 0 {
                    self.level = 1.0;
                    self.enter_decay();
                }
            }
            Stage::Hold => {
                self.level = 1.0;
                self.counter = self.counter.saturating_sub(1);
                if self.counter == 0 {
                    self.enter_decay();
                }
            }
            Stage::Decay => {
                self.level *= self.decay_mul;
                if self.level <= self.sustain {
                    self.level = self.sustain;
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => self.level = self.sustain,
            Stage::Release => {
                self.level *= self.release_mul;
                if self.level < AMP_FLOOR {
                    self.level = 0.0;
                    self.stage = Stage::Finished;
                }
            }
            Stage::Finished => self.level = 0.0,
        }
        self.level
    }

    fn enter_decay(&mut self) {
        if self.hold_len > 0 && self.stage == Stage::Attack {
            self.stage = Stage::Hold;
            self.counter = self.hold_len;
            self.level = 1.0;
            return;
        }
        if self.sustain >= 0.999 {
            self.level = self.sustain.min(1.0);
            self.stage = Stage::Sustain;
        } else {
            self.level = 1.0;
            self.stage = Stage::Decay;
        }
    }

    fn release(&mut self) {
        if self.stage != Stage::Release && self.stage != Stage::Finished {
            self.stage = Stage::Release;
        }
    }

    fn set_release_mul(&mut self, mul: f32) {
        self.release_mul = mul;
    }

    fn set_decay_mul(&mut self, mul: f32) {
        self.decay_mul = mul;
    }

    fn set_attack_len(&mut self, len: u32) {
        let len = len.max(1);
        if self.stage == Stage::Attack && self.counter > len {
            self.counter = len;
        }
        self.attack_len = len;
    }

    fn retrigger(&mut self) {
        self.stage = Stage::Attack;
        self.level = 0.0;
        self.counter = self.attack_len;
    }

    fn releasing(&self) -> bool {
        matches!(self.stage, Stage::Release | Stage::Finished)
    }
}

#[derive(Clone, Copy)]
struct Lfo {
    value: f32,
    inc: f32,
    delay: u32,
}

impl Lfo {
    fn new(delay_tc: f32, freq_tc: f32, sample_rate: f32) -> Self {
        let delay = timecents_to_seconds(delay_tc.clamp(-12000.0, 5000.0));
        let hz = cents_to_hz(freq_tc.clamp(-16000.0, 4500.0)).max(0.0);
        // Triangle: a cycle travels 0 → 1 → −1 → 0, four units per period.
        Self {
            value: 0.0,
            inc: 4.0 * hz / sample_rate.max(1.0),
            delay: (delay * sample_rate) as u32,
        }
    }

    fn next(&mut self) -> f32 {
        if self.delay > 0 {
            self.delay -= 1;
            return 0.0;
        }
        self.value += self.inc;
        if self.value > 1.0 {
            self.inc = -self.inc;
            self.value = 2.0 - self.value;
        } else if self.value < -1.0 {
            self.inc = -self.inc;
            self.value = -2.0 - self.value;
        }
        self.value
    }
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
    enabled: bool,
}

impl Biquad {
    fn new() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
            enabled: false,
        }
    }

    fn set_mode(&mut self, fc: f32, q: f32, sample_rate: f32, highpass: bool) {
        if !(fc.is_finite() && q.is_finite() && sample_rate > 0.0) {
            self.enabled = false;
            return;
        }
        if highpass && fc <= 20.0 {
            self.enabled = false;
            return;
        }
        // Keep the low-pass on at the top of the band. An open cutoff is an
        // anti-alias filter, and its resonance still scales the passband.
        let fc = fc.clamp(20.0, sample_rate * 0.45);
        let q = q.clamp(0.5, 20.0);
        let filter_gain = 1.0 / q.sqrt();
        let w0 = std::f32::consts::TAU * fc / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        if highpass {
            self.b0 = ((1.0 + cos) * 0.5) / a0 * filter_gain;
            self.b1 = -(1.0 + cos) / a0 * filter_gain;
            self.b2 = self.b0;
        } else {
            self.b0 = ((1.0 - cos) * 0.5) / a0 * filter_gain;
            self.b1 = (1.0 - cos) / a0 * filter_gain;
            self.b2 = self.b0;
        }
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha) / a0;
        self.enabled = true;
    }

    fn process(&mut self, x: f32) -> f32 {
        if !self.enabled {
            return x;
        }
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Voice {
    active: bool,
    pub channel: u8,
    pub key: u8,
    pub exclusive: u16,
    pub note_id: u32,
    pub note_released: bool,
    pub sustain_held: bool,
    pub sostenuto_held: bool,
    font: u16,
    nominal: [f32; GEN_COUNT],
    mods: ModList,
    pitch_key: f32,
    vel: u8,
    root: f32,
    pitch_correction: f32,
    sample_rate: f32,
    end: u32,
    loop_start: u32,
    loop_end: u32,
    looping: bool,
    loop_during_release: bool,
    phase: f64,
    stereo: bool,
    right_end: u32,
    right_loop_start: u32,
    right_loop_end: u32,
    right_looping: bool,
    right_phase: f64,
    release_tc: f32,
    decay_tc: f32,
    attack_tc: f32,
    env_cc72: u8,
    env_cc73: u8,
    env_cc75: u8,
    glide_cents: f32,
    glide_step: f32,
    tail_l: f32,
    tail_r: f32,
    orphan_l: f32,
    orphan_r: f32,
    orphan_left: u16,
    fade_in: u16,
    vol: Envelope,
    mod_env: Envelope,
    mod_lfo: Lfo,
    vib_lfo: Lfo,
    filter: Biquad,
    filter_r: Biquad,
}

impl Voice {
    pub(crate) fn inactive() -> Self {
        Self {
            active: false,
            channel: 0,
            key: 0,
            exclusive: 0,
            note_id: 0,
            note_released: false,
            sustain_held: false,
            sostenuto_held: false,
            font: 0,
            nominal: gen::defaults(),
            mods: ModList::defaults(),
            pitch_key: 60.0,
            vel: 0,
            root: 60.0,
            pitch_correction: 0.0,
            sample_rate: 44100.0,
            end: 0,
            loop_start: 0,
            loop_end: 0,
            looping: false,
            loop_during_release: false,
            phase: 0.0,
            stereo: false,
            right_end: 0,
            right_loop_start: 0,
            right_loop_end: 0,
            right_looping: false,
            right_phase: 0.0,
            release_tc: 0.0,
            decay_tc: 0.0,
            attack_tc: 0.0,
            env_cc72: 64,
            env_cc73: 64,
            env_cc75: 64,
            glide_cents: 0.0,
            glide_step: 0.0,
            tail_l: 0.0,
            tail_r: 0.0,
            orphan_l: 0.0,
            orphan_r: 0.0,
            orphan_left: 0,
            fade_in: 0,
            vol: Envelope::new(0, 1, 0, 0.9, 1.0, 0.9),
            mod_env: Envelope::new(0, 1, 0, 0.9, 1.0, 0.9),
            mod_lfo: Lfo::new(-12000.0, 0.0, 44100.0),
            vib_lfo: Lfo::new(-12000.0, 0.0, 44100.0),
            filter: Biquad::new(),
            filter_r: Biquad::new(),
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    pub(crate) fn velocity(&self) -> u8 {
        self.vel
    }

    pub(crate) fn font_index(&self) -> u16 {
        self.font
    }

    pub(crate) fn amplitude(&self) -> f32 {
        self.vol.level
    }

    pub(crate) fn is_releasing(&self) -> bool {
        self.vol.releasing()
    }

    pub(crate) fn release_envelopes(&mut self) {
        self.vol.release();
        self.mod_env.release();
        if self.looping && !self.loop_during_release {
            self.looping = false;
        }
    }

    pub(crate) fn kill(&mut self) {
        self.active = false;
    }

    /// Move this voice to `key`. `samples` is how long the glide takes.
    pub(crate) fn glide_to(&mut self, key: u8, samples: u32) {
        let scale = self.nominal[SCALE_TUNE];
        let cents = (self.pitch_key - f32::from(key)) * scale;
        self.pitch_key = f32::from(key);
        self.key = key;
        self.glide_cents = cents;
        self.glide_step = if samples == 0 {
            -cents
        } else {
            -cents / samples as f32
        };
    }

    pub(crate) fn retrigger(&mut self) {
        self.vol.retrigger();
        self.mod_env.retrigger();
        self.note_released = false;
        self.sustain_held = false;
        self.sostenuto_held = false;
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        &mut self,
        font_index: u16,
        channel: u8,
        key: u8,
        vel: u8,
        cc: &[u8; 128],
        nominal: [f32; GEN_COUNT],
        mods: ModList,
        soundfont: &SoundFont,
        output_rate: f32,
    ) -> bool {
        let vel_used = if nominal[gen::VELOCITY] >= 0.0 {
            nominal[gen::VELOCITY].clamp(0.0, 127.0) as u8
        } else {
            vel
        };
        let pitch_key = if nominal[KEYNUM] >= 0.0 {
            nominal[KEYNUM].clamp(0.0, 127.0)
        } else {
            key as f32
        };
        let input = ModInput {
            cc,
            key,
            vel: vel_used,
            key_pressure: 0,
            pressure: 0,
            pitch_bend: 8192,
            bend_range_cents: 200,
            tune_cents: 0.0,
            soft: false,
            breath_cb: 0.0,
            mod_depth: 50.0,
            gen_offset: &crate::modulator::ZERO_OFFSET,
            scale: &crate::modulator::ZERO_SCALE,
        };
        // Envelope times and sample addresses are fixed at note-on. Filter
        // controllers are applied again on every render block.
        let mut init = apply_mods(&nominal, &mods, &input);
        gs_controllers(&mut init, cc);
        let Some(header) = soundfont.sample_header(init_sample_id(&init)) else {
            return false;
        };
        if header.sample_type & 0x8000 != 0 || header.sample_rate == 0 {
            return false;
        }
        let sample_len = soundfont.sample_len() as i64;
        let start = address(
            header.start,
            init[START_ADDR_OFFSET],
            init[START_ADDR_COARSE],
            sample_len,
        );
        let end = address(
            header.end,
            init[END_ADDR_OFFSET],
            init[END_ADDR_COARSE],
            sample_len,
        );
        if end - start < 2 {
            return false;
        }
        let mut loop_start = address(
            header.loop_start,
            init[START_LOOP_ADDR_OFFSET],
            init[START_LOOP_ADDR_COARSE],
            sample_len,
        );
        let mut loop_end = address(
            header.loop_end,
            init[END_LOOP_ADDR_OFFSET],
            init[END_LOOP_ADDR_COARSE],
            sample_len,
        );
        let mode = init[SAMPLE_MODES] as i32;
        let mut looping = mode & 1 != 0;
        if looping && (loop_end - loop_start < 2 || loop_start < start || loop_end > end) {
            looping = false;
        }
        if !looping {
            loop_start = start;
            loop_end = end;
        }
        let root = if init[OVERRIDE_ROOT_KEY] >= 0.0 {
            init[OVERRIDE_ROOT_KEY]
        } else {
            header.original_pitch as f32
        };
        let key_i = pitch_key as i32;
        let vol = envelope_from_gens(&init, key_i, output_rate, VOL_ENV_IDS, true);
        let mod_env = envelope_from_gens(&init, key_i, output_rate, MOD_ENV_IDS, false);
        let (orphan_l, orphan_r, fade_in) = if self.active {
            (self.tail_l, self.tail_r, STEAL_FADE)
        } else {
            (0.0, 0.0, 0)
        };
        let (stereo, right_phase, right_end, right_loop_start, right_loop_end, right_looping) =
            linked_right(soundfont, header, looping);
        let decay_tc = init[VOL_ENV_DECAY] + init[KEY_TO_VOL_ENV_DECAY] * (60 - key_i) as f32;
        *self = Self {
            active: true,
            channel,
            key,
            exclusive: init[EXCLUSIVE_CLASS].max(0.0) as u16,
            note_id: 0,
            note_released: false,
            sustain_held: false,
            sostenuto_held: false,
            font: font_index,
            nominal,
            mods,
            pitch_key,
            vel: vel_used,
            root,
            pitch_correction: header.pitch_correction as f32,
            sample_rate: header.sample_rate as f32,
            end: end as u32,
            loop_start: loop_start as u32,
            loop_end: loop_end as u32,
            looping,
            loop_during_release: mode != 3,
            phase: start as f64,
            stereo,
            right_end,
            right_loop_start,
            right_loop_end,
            right_looping,
            right_phase,
            release_tc: init[VOL_ENV_RELEASE],
            decay_tc,
            attack_tc: init[VOL_ENV_ATTACK],
            env_cc72: cc[72],
            env_cc73: cc[73],
            env_cc75: cc[75],
            glide_cents: 0.0,
            glide_step: 0.0,
            tail_l: 0.0,
            tail_r: 0.0,
            orphan_l,
            orphan_r,
            orphan_left: fade_in,
            fade_in,
            vol,
            mod_env,
            mod_lfo: Lfo::new(init[MOD_LFO_DELAY], init[MOD_LFO_FREQ], output_rate),
            vib_lfo: Lfo::new(init[VIB_LFO_DELAY], init[VIB_LFO_FREQ], output_rate),
            filter: Biquad::new(),
            filter_r: Biquad::new(),
        };
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        font: &SoundFont,
        input: &ModInput<'_>,
        output: &mut [f32],
        reverb: &mut [f32],
        chorus: &mut [f32],
        output_rate: f32,
        gain: f32,
        interpolation: Interpolation,
        highpass: bool,
    ) {
        if !self.active {
            return;
        }
        let frames = output.len() / 2;
        let mut g = apply_mods(&self.nominal, &self.mods, input);
        gs_controllers(&mut g, input.cc);
        let pan = g[PAN].clamp(-500.0, 500.0);
        let angle = (pan + 500.0) / 1000.0 * std::f32::consts::FRAC_PI_2;
        let balance = (f32::from(input.cc[8]) - 64.0) / 64.0;
        let (bal_l, bal_r) = if balance >= 0.0 {
            (cb_to_amp(balance * 960.0), 1.0)
        } else {
            (1.0, cb_to_amp(-balance * 960.0))
        };
        let left = angle.cos() * bal_l;
        let right = angle.sin() * bal_r;
        let scale_cents = input
            .scale
            .get(usize::from(self.key) % 12)
            .copied()
            .unwrap_or(0.0);
        let static_cents = (self.pitch_key - self.root) * g[SCALE_TUNE]
            + g[COARSE_TUNE] * 100.0
            + g[FINE_TUNE]
            + self.pitch_correction
            + input.tune_cents
            + scale_cents;
        let static_ratio = cents_to_ratio(static_cents) * (self.sample_rate / output_rate.max(1.0));
        let mut attenuation = g[ATTENUATION];
        if input.soft {
            attenuation += 80.0;
        }
        attenuation += input.breath_cb;
        let atten = cb_to_amp(attenuation.clamp(-200.0, 1440.0)) * gain;
        let reverb_send = (g[REVERB_SEND].clamp(0.0, 1000.0)) / 1000.0;
        let chorus_send = (g[CHORUS_SEND].clamp(0.0, 1000.0)) / 1000.0;
        let q = 0.707_106_77 * 10f32.powf(g[FILTER_Q].clamp(0.0, 960.0) / 200.0);
        let filter_static =
            g[MOD_ENV_TO_FILTER].abs() < 1.0e-3 && g[MOD_LFO_TO_FILTER].abs() < 1.0e-3;
        let fc = cents_to_hz(g[FILTER_FC].clamp(1500.0, 13500.0));
        if filter_static {
            self.filter.set_mode(fc, q, output_rate, highpass);
            self.filter_r.set_mode(fc, q, output_rate, highpass);
        }
        let release_tc =
            self.release_tc + (f32::from(input.cc[72]) - f32::from(self.env_cc72)) * 80.0;
        self.vol.set_release_mul(drop_multiplier(
            timecents_to_seconds(release_tc),
            output_rate,
        ));
        let decay_tc = self.decay_tc + (f32::from(input.cc[75]) - f32::from(self.env_cc75)) * 80.0;
        self.vol
            .set_decay_mul(drop_multiplier(timecents_to_seconds(decay_tc), output_rate));
        let attack_tc =
            self.attack_tc + (f32::from(input.cc[73]) - f32::from(self.env_cc73)) * 80.0;
        self.vol.set_attack_len(seconds_to_samples(
            timecents_to_seconds(attack_tc),
            output_rate,
        ));

        for frame in 0..frames {
            if !self.active {
                break;
            }
            let vol = self.vol.next();
            if self.vol.stage == Stage::Finished {
                self.active = false;
                break;
            }
            let mod_level = self.mod_env.next();
            let mod_lfo = self.mod_lfo.next();
            let vib_lfo = self.vib_lfo.next();
            if self.phase >= self.end as f64 || self.phase < 0.0 {
                self.active = false;
                break;
            }
            if self.stereo
                && !self.right_looping
                && (self.right_phase >= self.right_end as f64 || self.right_phase < 0.0)
            {
                self.active = false;
                break;
            }
            let mut sample_l = interpolate(font, self.phase, interpolation);
            let mut sample_r = if self.stereo {
                interpolate(font, self.right_phase, interpolation)
            } else {
                sample_l
            };
            if !filter_static {
                let cents = (g[FILTER_FC]
                    + mod_level * g[MOD_ENV_TO_FILTER]
                    + mod_lfo * g[MOD_LFO_TO_FILTER])
                    .clamp(1500.0, 13500.0);
                let fc = cents_to_hz(cents);
                self.filter.set_mode(fc, q, output_rate, highpass);
                self.filter_r.set_mode(fc, q, output_rate, highpass);
            }
            sample_l = self.filter.process(sample_l);
            sample_r = if self.stereo {
                self.filter_r.process(sample_r)
            } else {
                sample_l
            };

            if self.glide_step != 0.0 {
                self.glide_cents += self.glide_step;
                let arrived = (self.glide_step > 0.0 && self.glide_cents >= 0.0)
                    || (self.glide_step < 0.0 && self.glide_cents <= 0.0);
                if arrived {
                    self.glide_cents = 0.0;
                    self.glide_step = 0.0;
                }
            }
            let vib_scale = input.mod_depth / 50.0;
            let dyn_cents = mod_level * g[MOD_ENV_TO_PITCH]
                + mod_lfo * g[MOD_LFO_TO_PITCH]
                + vib_lfo * g[VIB_LFO_TO_PITCH] * vib_scale
                + self.glide_cents;
            let ratio = (static_ratio * cents_to_ratio(dyn_cents)).clamp(1.0e-5, 256.0);
            self.phase += ratio as f64;
            if self.looping {
                let span = (self.loop_end - self.loop_start) as f64;
                if span >= 2.0 {
                    while self.phase >= self.loop_end as f64 {
                        self.phase -= span;
                    }
                }
            }
            if self.stereo {
                self.right_phase += ratio as f64;
                if self.right_looping {
                    let span = (self.right_loop_end - self.right_loop_start) as f64;
                    if span >= 2.0 {
                        while self.right_phase >= self.right_loop_end as f64 {
                            self.right_phase -= span;
                        }
                    }
                }
            }

            // A positive amount means a positive LFO excursion gets louder.
            let mut amp = atten * cb_to_amp(-mod_lfo * g[MOD_LFO_TO_VOL]) * vol;
            if self.fade_in > 0 {
                let done = STEAL_FADE - self.fade_in;
                amp *= f32::from(done) / f32::from(STEAL_FADE);
                self.fade_in -= 1;
            }
            let base = frame * 2;
            if self.orphan_left > 0 {
                let mix = f32::from(self.orphan_left) / f32::from(STEAL_FADE);
                output[base] += self.orphan_l * mix;
                output[base + 1] += self.orphan_r * mix;
                self.orphan_left -= 1;
            }
            let left_s = sample_l * amp * left;
            let right_s = sample_r * amp * right;
            self.tail_l = left_s;
            self.tail_r = right_s;
            output[base] += left_s;
            output[base + 1] += right_s;
            let send = (sample_l + sample_r) * 0.5 * amp;
            if frame < reverb.len() {
                reverb[frame] += send * reverb_send;
            }
            if frame < chorus.len() {
                chorus[frame] += send * chorus_send;
            }
        }
    }
}

fn linked_right(
    font: &SoundFont,
    header: &crate::sf2::SampleHeader,
    looping: bool,
) -> (bool, f64, u32, u32, u32, bool) {
    let none = (false, 0.0, 0, 0, 0, false);
    if header.sample_type & 4 == 0 {
        return none;
    }
    let Some(right) = font.sample_header(usize::from(header.sample_link)) else {
        return none;
    };
    if right.sample_type & 2 == 0 || right.sample_type & 0x8000 != 0 || right.sample_rate == 0 {
        return none;
    }
    let start = right.start as i64;
    let end = right.end as i64;
    if end - start < 2 {
        return none;
    }
    let mut loop_start = right.loop_start as i64;
    let mut loop_end = right.loop_end as i64;
    let mut right_looping = looping;
    if right_looping && (loop_end - loop_start < 2 || loop_start < start || loop_end > end) {
        right_looping = false;
    }
    if !right_looping {
        loop_start = start;
        loop_end = end;
    }
    (
        true,
        start as f64,
        end as u32,
        loop_start as u32,
        loop_end as u32,
        right_looping,
    )
}

fn interpolate(font: &SoundFont, phase: f64, interpolation: Interpolation) -> f32 {
    let idx = phase.floor() as isize;
    let frac = (phase - idx as f64) as f32;
    match interpolation {
        Interpolation::None => font.sample_at(idx),
        Interpolation::Linear => {
            let a = font.sample_at(idx);
            let b = font.sample_at(idx + 1);
            a + (b - a) * frac
        }
        Interpolation::Point4 => {
            let s0 = font.sample_at(idx - 1);
            let s1 = font.sample_at(idx);
            let s2 = font.sample_at(idx + 1);
            let s3 = font.sample_at(idx + 2);
            let c1 = 0.5 * (s2 - s0);
            let c2 = s0 - 2.5 * s1 + 2.0 * s2 - 0.5 * s3;
            let c3 = 0.5 * (s3 - s0) + 1.5 * (s1 - s2);
            ((c3 * frac + c2) * frac + c1) * frac + s1
        }
        Interpolation::Sinc7 => {
            let mut sum = 0.0;
            for tap in 0..7 {
                let offset = tap as f32 - 3.0 - frac;
                sum += font.sample_at(idx + tap as isize - 3) * sinc_window(offset);
            }
            sum
        }
    }
}

/// GS sound controllers. 64 is the center and adds nothing.
///
/// Attack, decay, and release are read when the note starts. Filter cutoff
/// and resonance are read on every block.
fn gs_controllers(g: &mut [f32; GEN_COUNT], cc: &[u8]) {
    if cc.len() < 76 {
        return;
    }
    let delta = |controller: usize| f32::from(cc[controller]) - 64.0;
    g[FILTER_Q] += delta(71) * 10.0;
    g[VOL_ENV_RELEASE] += delta(72) * 80.0;
    g[VOL_ENV_ATTACK] += delta(73) * 80.0;
    g[FILTER_FC] += delta(74) * 100.0;
    g[VOL_ENV_DECAY] += delta(75) * 80.0;
}

fn sinc_window(offset: f32) -> f32 {
    let distance = offset.abs();
    if distance < 1.0e-5 {
        return 1.0;
    }
    if distance >= 3.5 {
        return 0.0;
    }
    let pi_x = std::f32::consts::PI * offset;
    let sinc = pi_x.sin() / pi_x;
    let hann = 0.5 + 0.5 * (std::f32::consts::PI * offset / 3.5).cos();
    sinc * hann
}

fn init_sample_id(values: &[f32; GEN_COUNT]) -> usize {
    values[gen::SAMPLE_ID].max(0.0) as usize
}

fn apply_mods(
    nominal: &[f32; GEN_COUNT],
    mods: &ModList,
    input: &ModInput<'_>,
) -> [f32; GEN_COUNT] {
    let mut values = *nominal;
    for (index, offset) in input.gen_offset.iter().enumerate() {
        values[index] += *offset;
    }
    for modulator in mods.iter() {
        let (dest, amount) = modulator.eval(input);
        if (dest as usize) < GEN_COUNT {
            values[dest as usize] += amount;
        }
    }
    values
}

fn address(base: u32, fine: f32, coarse: f32, sample_len: i64) -> i64 {
    let value = base as i64 + fine as i64 + coarse as i64 * 32768;
    value.clamp(0, sample_len)
}

struct EnvIds {
    delay: usize,
    attack: usize,
    hold: usize,
    decay: usize,
    sustain: usize,
    release: usize,
    key_hold: usize,
    key_decay: usize,
}

const VOL_ENV_IDS: EnvIds = EnvIds {
    delay: VOL_ENV_DELAY,
    attack: VOL_ENV_ATTACK,
    hold: VOL_ENV_HOLD,
    decay: VOL_ENV_DECAY,
    sustain: VOL_ENV_SUSTAIN,
    release: VOL_ENV_RELEASE,
    key_hold: KEY_TO_VOL_ENV_HOLD,
    key_decay: KEY_TO_VOL_ENV_DECAY,
};

const MOD_ENV_IDS: EnvIds = EnvIds {
    delay: MOD_ENV_DELAY,
    attack: MOD_ENV_ATTACK,
    hold: MOD_ENV_HOLD,
    decay: MOD_ENV_DECAY,
    sustain: MOD_ENV_SUSTAIN,
    release: MOD_ENV_RELEASE,
    key_hold: KEY_TO_MOD_ENV_HOLD,
    key_decay: KEY_TO_MOD_ENV_DECAY,
};

fn envelope_from_gens(
    values: &[f32; GEN_COUNT],
    key: i32,
    sample_rate: f32,
    ids: EnvIds,
    volume: bool,
) -> Envelope {
    let hold_tc = values[ids.hold] + values[ids.key_hold] * (60 - key) as f32;
    let decay_tc = values[ids.decay] + values[ids.key_decay] * (60 - key) as f32;
    let delay = seconds_to_samples(timecents_to_seconds(values[ids.delay]), sample_rate);
    let attack = seconds_to_samples(timecents_to_seconds(values[ids.attack]), sample_rate).max(1);
    let hold = seconds_to_samples(
        timecents_to_seconds(hold_tc.clamp(-12000.0, 5000.0)),
        sample_rate,
    );
    let decay_mul = drop_multiplier(timecents_to_seconds(decay_tc), sample_rate);
    let release_mul = drop_multiplier(timecents_to_seconds(values[ids.release]), sample_rate);
    let sustain = if volume {
        cb_to_amp(values[ids.sustain].clamp(0.0, 1440.0))
    } else {
        1.0 - (values[ids.sustain] / 1000.0).clamp(0.0, 1.0)
    };
    Envelope::new(delay, attack, hold, decay_mul, sustain, release_mul)
}

fn seconds_to_samples(seconds: f32, sample_rate: f32) -> u32 {
    if !(seconds.is_finite() && sample_rate.is_finite()) {
        return 0;
    }
    (seconds.max(0.0) * sample_rate).round().min(10_000_000.0) as u32
}

/// Per-sample amplitude multiplier that falls 100 dB over `seconds`.
fn drop_multiplier(seconds: f32, sample_rate: f32) -> f32 {
    let samples = (seconds.max(0.0) * sample_rate).max(1.0);
    10f32.powf(-5.0 / samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_rises_faster_than_a_straight_line() {
        let mut env = Envelope::new(0, 8, 0, 0.99, 1.0, 0.99);
        let first = env.next();
        assert!(first > 0.2, "convex attack started at {first}");
        assert!(first < 1.0, "convex attack started at {first}");
    }

    #[test]
    fn volume_envelope_reaches_sustain_then_releases() {
        let mut env = Envelope::new(0, 4, 0, 0.5, 0.25, 0.5);
        let mut peak = 0.0f32;
        for _ in 0..8 {
            peak = peak.max(env.next());
        }
        assert!(peak > 0.9, "attack peak was {peak}");
        assert!(env.level <= 0.25 + 1e-3);
        env.release();
        let mut last = env.level;
        for _ in 0..16 {
            last = env.next();
            if env.stage == Stage::Finished {
                break;
            }
        }
        assert!(last < 1.0e-3 || env.stage == Stage::Finished);
    }

    #[test]
    fn open_lowpass_passes_dc() {
        let mut filter = Biquad::new();
        filter.set_mode(20_000.0, 0.707, 44100.0, false);
        assert!(filter.enabled);
        let expected = 1.0 / 0.707_f32.sqrt();
        let mut y = 0.0;
        for _ in 0..8_000 {
            y = filter.process(1.0);
        }
        assert!((y - expected).abs() < 0.05, "open DC was {y}");
        let mut closed = Biquad::new();
        closed.set_mode(1000.0, 0.707, 44100.0, false);
        for _ in 0..8_000 {
            y = closed.process(1.0);
        }
        assert!((y - expected).abs() < 0.05, "closed DC was {y}");
    }
}
