//! Unit conversions from the SoundFont 2 specification.
//!
//! Timecents, absolute cents, and centibels are the units stored in SoundFont
//! generators. The shapes of the concave and convex curves follow the figures
//! in SoundFont 2.01 section 8.2: a 960 centibel peak, which is the same
//! normalization FluidSynth uses for its default modulators.

/// Convert centibels of attenuation into a linear amplitude.
///
/// `0` centibels is unity gain. Positive values are quieter. Negative values
/// boost the signal. `200` centibels is 20 dB, which is a linear gain of `0.1`.
pub(crate) fn cb_to_amp(cb: f32) -> f32 {
    if cb >= 1440.0 {
        return 0.0;
    }
    10f32.powf(cb / -200.0)
}

/// Convert a timecent duration into seconds. `-12000` is about one millisecond.
pub(crate) fn timecents_to_seconds(timecents: f32) -> f32 {
    let tc = timecents.clamp(-12000.0, 8000.0);
    2f32.powf(tc / 1200.0)
}

/// Absolute cents to Hertz, with 6900 cents at 440 Hz (A4).
pub(crate) fn cents_to_hz(cents: f32) -> f32 {
    8.175_799 * 2f32.powf(cents / 1200.0)
}

/// Pitch offset in cents to a playback-rate ratio. `1200` cents is one octave.
pub(crate) fn cents_to_ratio(cents: f32) -> f32 {
    2f32.powf(cents / 1200.0)
}

/// Positive unipolar concave curve. Input and output are both in `0..=1`.
pub(crate) fn concave(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let idx = x * 127.0;
    let rest = (127.0 - idx) / 127.0;
    if rest <= 0.0 {
        return 1.0;
    }
    ((-400.0 / 960.0) * rest.log10()).clamp(0.0, 1.0)
}

/// Positive unipolar convex curve. Input and output are both in `0..=1`.
pub(crate) fn convex(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    (1.0 + (400.0 / 960.0) * x.log10()).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centibels_match_decibels() {
        assert!((cb_to_amp(0.0) - 1.0).abs() < 1e-6);
        assert!((cb_to_amp(200.0) - 0.1).abs() < 1e-6);
        assert_eq!(cb_to_amp(1440.0), 0.0);
    }

    #[test]
    fn timecents_and_pitch_cents() {
        let one_ms = timecents_to_seconds(-12000.0);
        assert!((one_ms - 2f32.powi(-10)).abs() < 1e-6);
        assert!((timecents_to_seconds(0.0) - 1.0).abs() < 1e-6);
        assert!((cents_to_ratio(1200.0) - 2.0).abs() < 1e-5);
        let a4 = cents_to_hz(6900.0);
        assert!((a4 - 440.0).abs() < 0.05, "A4 was {a4}");
    }

    #[test]
    fn concave_endpoints_and_mid_velocity() {
        assert_eq!(concave(0.0), 0.0);
        assert_eq!(concave(1.0), 1.0);
        let mid = concave(1.0 - 64.0 / 127.0);
        assert!(
            (0.08..0.20).contains(&mid),
            "mid-velocity concave was {mid}"
        );
    }
}
