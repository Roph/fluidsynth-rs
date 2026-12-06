//! SoundFont 2 generator indices and default values.
//!
//! Indices match SoundFont 2.01 section 8.1. Defaults match section 8.1.3.
//! Generator 59 and the FluidSynth-only generators above it are not used.

pub(crate) const GEN_COUNT: usize = 59;

pub(crate) const START_ADDR_OFFSET: usize = 0;
pub(crate) const END_ADDR_OFFSET: usize = 1;
pub(crate) const START_LOOP_ADDR_OFFSET: usize = 2;
pub(crate) const END_LOOP_ADDR_OFFSET: usize = 3;
pub(crate) const START_ADDR_COARSE: usize = 4;
pub(crate) const MOD_LFO_TO_PITCH: usize = 5;
pub(crate) const VIB_LFO_TO_PITCH: usize = 6;
pub(crate) const MOD_ENV_TO_PITCH: usize = 7;
pub(crate) const FILTER_FC: usize = 8;
pub(crate) const FILTER_Q: usize = 9;
pub(crate) const MOD_LFO_TO_FILTER: usize = 10;
pub(crate) const MOD_ENV_TO_FILTER: usize = 11;
pub(crate) const END_ADDR_COARSE: usize = 12;
pub(crate) const MOD_LFO_TO_VOL: usize = 13;
/// Chorus send, in tenths of a percent. `1000` is fully wet.
pub(crate) const CHORUS_SEND: usize = 15;
/// Reverb send, in tenths of a percent. `1000` is fully wet.
pub(crate) const REVERB_SEND: usize = 16;
pub(crate) const PAN: usize = 17;
pub(crate) const MOD_LFO_DELAY: usize = 21;
pub(crate) const MOD_LFO_FREQ: usize = 22;
pub(crate) const VIB_LFO_DELAY: usize = 23;
pub(crate) const VIB_LFO_FREQ: usize = 24;
pub(crate) const MOD_ENV_DELAY: usize = 25;
pub(crate) const MOD_ENV_ATTACK: usize = 26;
pub(crate) const MOD_ENV_HOLD: usize = 27;
pub(crate) const MOD_ENV_DECAY: usize = 28;
pub(crate) const MOD_ENV_SUSTAIN: usize = 29;
pub(crate) const MOD_ENV_RELEASE: usize = 30;
pub(crate) const KEY_TO_MOD_ENV_HOLD: usize = 31;
pub(crate) const KEY_TO_MOD_ENV_DECAY: usize = 32;
pub(crate) const VOL_ENV_DELAY: usize = 33;
pub(crate) const VOL_ENV_ATTACK: usize = 34;
pub(crate) const VOL_ENV_HOLD: usize = 35;
pub(crate) const VOL_ENV_DECAY: usize = 36;
pub(crate) const VOL_ENV_SUSTAIN: usize = 37;
pub(crate) const VOL_ENV_RELEASE: usize = 38;
pub(crate) const KEY_TO_VOL_ENV_HOLD: usize = 39;
pub(crate) const KEY_TO_VOL_ENV_DECAY: usize = 40;
pub(crate) const INSTRUMENT: usize = 41;
pub(crate) const KEY_RANGE: usize = 43;
pub(crate) const VEL_RANGE: usize = 44;
pub(crate) const START_LOOP_ADDR_COARSE: usize = 45;
pub(crate) const KEYNUM: usize = 46;
pub(crate) const VELOCITY: usize = 47;
pub(crate) const ATTENUATION: usize = 48;
pub(crate) const END_LOOP_ADDR_COARSE: usize = 50;
pub(crate) const COARSE_TUNE: usize = 51;
pub(crate) const FINE_TUNE: usize = 52;
pub(crate) const SAMPLE_ID: usize = 53;
pub(crate) const SAMPLE_MODES: usize = 54;
pub(crate) const SCALE_TUNE: usize = 56;
pub(crate) const EXCLUSIVE_CLASS: usize = 57;
pub(crate) const OVERRIDE_ROOT_KEY: usize = 58;

/// Generators whose preset-zone value is added to the instrument value.
///
/// Offsets, sample identity, ranges, and root key are instrument-only.
/// SoundFont 2.01 section 8.1.2.
pub(crate) fn preset_adds(generator: u8) -> bool {
    !matches!(
        generator as usize,
        START_ADDR_OFFSET
            | END_ADDR_OFFSET
            | START_LOOP_ADDR_OFFSET
            | END_LOOP_ADDR_OFFSET
            | START_ADDR_COARSE
            | END_ADDR_COARSE
            | INSTRUMENT
            | KEY_RANGE
            | VEL_RANGE
            | START_LOOP_ADDR_COARSE
            | KEYNUM
            | VELOCITY
            | END_LOOP_ADDR_COARSE
            | SAMPLE_ID
            | SAMPLE_MODES
            | EXCLUSIVE_CLASS
            | OVERRIDE_ROOT_KEY
    )
}

pub(crate) fn defaults() -> [f32; GEN_COUNT] {
    let mut values = [0.0; GEN_COUNT];
    values[FILTER_FC] = 13500.0;
    for index in [
        MOD_LFO_DELAY,
        VIB_LFO_DELAY,
        MOD_ENV_DELAY,
        MOD_ENV_ATTACK,
        MOD_ENV_HOLD,
        MOD_ENV_DECAY,
        MOD_ENV_RELEASE,
        VOL_ENV_DELAY,
        VOL_ENV_ATTACK,
        VOL_ENV_HOLD,
        VOL_ENV_DECAY,
        VOL_ENV_RELEASE,
    ] {
        values[index] = -12000.0;
    }
    values[KEYNUM] = -1.0;
    values[VELOCITY] = -1.0;
    values[SCALE_TUNE] = 100.0;
    values[OVERRIDE_ROOT_KEY] = -1.0;
    values
}

/// Apply an explicitly set instrument generator, replacing the previous value.
pub(crate) fn apply_absolute(values: &mut [f32; GEN_COUNT], generator: u8, amount: f32) {
    if (generator as usize) < GEN_COUNT {
        values[generator as usize] = amount;
    }
}

/// Add a preset-zone generator offset when the generator is allowed to sum.
pub(crate) fn apply_preset(values: &mut [f32; GEN_COUNT], generator: u8, amount: f32) {
    if preset_adds(generator) {
        values[generator as usize] += amount;
    }
}
