//! Render one WAV per SoundFont generator and compare it with a saved file.
//!
//! Latest renders are written to `target/synth-wav/`. The committed copies live
//! in `tests/reference/`. Set `UPDATE_WAV_REFERENCES=1` to replace those copies
//! after an intentional synth change.

use std::fs;
use std::path::PathBuf;

use crate::gen::{
    ATTENUATION, COARSE_TUNE, FILTER_FC, FINE_TUNE, PAN, SCALE_TUNE, VIB_LFO_TO_PITCH,
};
use crate::sf2::{encode_font, FontRecipe};
use crate::synth::{BankSelect, Settings, Synth};
use crate::voice::Interpolation;

const SAMPLE_RATE: u32 = 44_100;
const STEADY_FRAMES: usize = 11_025;

struct Case {
    name: &'static str,
    /// Instrument generators written into the SoundFont, as `(index, amount)`.
    gens: &'static [(u8, i16)],
    release_tc: i16,
    looped: bool,
    key: u8,
    vel: u8,
    frames: usize,
    note_off_at: Option<usize>,
    pitch_bend: u16,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "baseline",
            gens: &[],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "pan_left",
            gens: &[(PAN as u8, -500)],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "pan_right",
            gens: &[(PAN as u8, 500)],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "coarse_tune_octave",
            gens: &[(COARSE_TUNE as u8, 12)],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "fine_tune_50",
            gens: &[(FINE_TUNE as u8, 50)],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "attenuation_20db",
            // 200 centibels is 20 dB.
            gens: &[(ATTENUATION as u8, 200)],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "filter_cutoff_a4",
            // 6900 cents is about 440 Hz, on top of the 441 Hz sine.
            gens: &[(FILTER_FC as u8, 6900)],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "vibrato",
            gens: &[(VIB_LFO_TO_PITCH as u8, 150)],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "scale_tune_half",
            // Key 72 is three semitones above the root. Half scale tuning is 150 cents.
            gens: &[(SCALE_TUNE as u8, 50)],
            release_tc: -12_000,
            looped: false,
            key: 72,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "velocity_soft",
            gens: &[],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 40,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 8192,
        },
        Case {
            name: "pitch_bend_up",
            gens: &[],
            release_tc: -12_000,
            looped: false,
            key: 69,
            vel: 100,
            frames: STEADY_FRAMES,
            note_off_at: None,
            pitch_bend: 16_383,
        },
        Case {
            name: "release_tail",
            // 0 timecents is one second to fall 100 dB.
            gens: &[],
            release_tc: 0,
            looped: false,
            key: 69,
            vel: 100,
            frames: 22_050,
            note_off_at: Some(5_512),
            pitch_bend: 8192,
        },
        Case {
            name: "looped_sine",
            gens: &[],
            release_tc: -12_000,
            looped: true,
            key: 69,
            vel: 100,
            frames: 13_230,
            note_off_at: None,
            pitch_bend: 8192,
        },
    ]
}

fn render_case(case: &Case) -> Vec<f32> {
    let mut recipe = if case.looped {
        // Twenty cycles of 441 Hz. The loop is seamless only when playback stays at the root.
        FontRecipe::sine(2_000.0 / SAMPLE_RATE as f32, 441.0)
    } else {
        FontRecipe::sine(1.0, 441.0)
    };
    recipe.looped = case.looped;
    recipe.release_tc = case.release_tc;
    recipe.extra_gens = case.gens.to_vec();

    let mut synth = synth();
    synth.load_soundfont(&encode_font(&recipe)).unwrap();
    prepare_channel(&mut synth, case.pitch_bend);
    synth.note_on(0, case.key, case.vel).unwrap();
    render_with_optional_release(&mut synth, case.key, case.frames, case.note_off_at)
}

fn render_vintage() -> Vec<f32> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("vendor/fluidsynth/sf2/VintageDreamsWaves-v2.sf2");
    let mut synth = synth();
    synth.load_soundfont_file(path).unwrap();
    prepare_channel(&mut synth, 8192);
    let started = synth.note_on(0, 60, 100).unwrap();
    assert!(started >= 1, "Vintage Dreams program 0 produced no voices");
    render_with_optional_release(&mut synth, 60, STEADY_FRAMES, None)
}

fn synth() -> Synth {
    Synth::new(Settings {
        sample_rate: SAMPLE_RATE as f32,
        gain: 0.5,
        polyphony: 8,
        channels: 16,
        bank_select: BankSelect::Gs,
        interpolation: Interpolation::Linear,
        reverb: false,
        chorus: false,
        limiter: false,
        ..Settings::default()
    })
}

fn prepare_channel(synth: &mut Synth, pitch_bend: u16) {
    synth.control_change(0, 7, 127).unwrap();
    synth.control_change(0, 11, 127).unwrap();
    synth.pitch_bend(0, pitch_bend).unwrap();
}

fn render_with_optional_release(
    synth: &mut Synth,
    key: u8,
    frames: usize,
    note_off_at: Option<usize>,
) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    if let Some(at) = note_off_at {
        synth.render(&mut out[..at * 2]);
        synth.note_off(0, key).unwrap();
        synth.render(&mut out[at * 2..]);
    } else {
        synth.render(&mut out);
    }
    assert!(
        out.iter().all(|sample| sample.is_finite()),
        "render produced a non-finite sample"
    );
    out
}

fn wav_bytes(interleaved: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(44 + interleaved.len() * 2);
    let data_bytes = interleaved.len() * 2;
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_bytes as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for sample in interleaved {
        let scaled = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        bytes.extend_from_slice(&scaled.to_le_bytes());
    }
    bytes
}

fn rms(buffer: &[f32]) -> f32 {
    let frames = buffer.as_chunks::<2>().0;
    let sum: f32 = frames
        .iter()
        .map(|frame| 0.5 * (frame[0] * frame[0] + frame[1] * frame[1]))
        .sum();
    (sum / frames.len() as f32).sqrt()
}

fn channel_rms(buffer: &[f32], channel: usize) -> f32 {
    let frames = buffer.as_chunks::<2>().0;
    let sum: f32 = frames.iter().map(|frame| frame[channel].powi(2)).sum();
    (sum / frames.len() as f32).sqrt()
}

fn find<'a>(rendered: &'a [(&'static str, Vec<f32>)], name: &str) -> &'a [f32] {
    rendered
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .unwrap_or_else(|| panic!("missing render {name}"))
        .1
        .as_slice()
}

fn manifest_path(folder: &str, name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(folder)
        .join(format!("{name}.wav"))
}

#[test]
fn generator_wavs_match_references() {
    let mut rendered: Vec<(&str, Vec<f32>)> = cases()
        .iter()
        .map(|case| (case.name, render_case(case)))
        .collect();
    rendered.push(("vintage_bells", render_vintage()));

    let baseline = find(&rendered, "baseline");
    let baseline_level = rms(baseline);
    assert!(baseline_level > 0.05, "baseline rms {baseline_level}");

    let left = find(&rendered, "pan_left");
    assert!(channel_rms(left, 1) < channel_rms(left, 0) * 0.05);
    let right = find(&rendered, "pan_right");
    assert!(channel_rms(right, 0) < channel_rms(right, 1) * 0.05);

    let attenuated = rms(find(&rendered, "attenuation_20db"));
    assert!(
        attenuated < baseline_level * 0.25,
        "attenuation rms {attenuated}, baseline {baseline_level}"
    );
    assert!(rms(find(&rendered, "filter_cutoff_a4")) > 0.005);
    assert!(rms(find(&rendered, "velocity_soft")) < baseline_level);
    assert!(rms(find(&rendered, "vintage_bells")) > 0.01);

    let release = find(&rendered, "release_tail");
    let release_split = release.len() / 5;
    assert!(rms(&release[..release_split]) > rms(&release[release.len() - release_split..]) * 4.0);

    let looped = find(&rendered, "looped_sine");
    assert!(
        rms(&looped[looped.len() - looped.len() / 5..]) > 0.02,
        "looped sine died before the end of the file"
    );

    for (index, (name, pcm)) in rendered.iter().enumerate() {
        for (other_name, other) in rendered.iter().skip(index + 1) {
            assert_ne!(
                pcm, other,
                "{name}.wav and {other_name}.wav rendered the same audio"
            );
        }
    }

    let latest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/synth-wav");
    let reference_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/reference");
    fs::create_dir_all(&latest_dir).unwrap();
    let update = std::env::var_os("UPDATE_WAV_REFERENCES").is_some();
    if update {
        fs::create_dir_all(&reference_dir).unwrap();
    }

    for (name, pcm) in &rendered {
        let encoded = wav_bytes(pcm);
        let latest = manifest_path("target/synth-wav", name);
        fs::write(&latest, &encoded).unwrap();
        let reference = manifest_path("tests/reference", name);
        if update {
            fs::write(&reference, &encoded).unwrap();
            continue;
        }
        let expected = fs::read(&reference).unwrap_or_else(|_| {
            panic!(
                "missing reference {}. Listen to {} and rerun with UPDATE_WAV_REFERENCES=1",
                reference.display(),
                latest.display()
            )
        });
        if encoded != expected {
            let at = encoded
                .iter()
                .zip(expected.iter())
                .position(|(got, want)| got != want);
            panic!(
                "{name}.wav differs from the reference at byte {at:?} (rendered {} bytes, reference {} bytes).\n  latest:    {}\n  reference: {}",
                encoded.len(),
                expected.len(),
                latest.display(),
                reference.display()
            );
        }
    }
}
