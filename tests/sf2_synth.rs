//! Load the FluidSynth test SoundFont and check that the synthesizer plays it.
//!
//! `VintageDreamsWaves-v2.sf2` ships in the upstream checkout for this purpose.
//! FluidSynth's own loader test expects 136 presets.

use std::collections::HashSet;
use std::path::PathBuf;

use fluidsynth_rs::{builtin_sine_font, Error, Settings, Synth};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("vendor/fluidsynth/sf2")
        .join(name)
}

fn playing_synth() -> Synth {
    let mut synth = Synth::new(Settings {
        gain: 0.6,
        ..Settings::default()
    });
    synth
        .load_soundfont_file(fixture("VintageDreamsWaves-v2.sf2"))
        .expect("VintageDreamsWaves-v2.sf2");
    synth.control_change(0, 7, 127).unwrap();
    synth.control_change(0, 11, 127).unwrap();
    synth
}

fn rms(buffer: &[f32]) -> f32 {
    let frames = buffer.as_chunks::<2>().0;
    if frames.is_empty() {
        return 0.0;
    }
    let sum: f32 = frames
        .iter()
        .map(|frame| 0.5 * (frame[0] * frame[0] + frame[1] * frame[1]))
        .sum();
    (sum / frames.len() as f32).sqrt()
}

fn assert_finite(buffer: &[f32]) {
    assert!(
        buffer.iter().all(|sample| sample.is_finite()),
        "render produced a non-finite sample"
    );
}

#[test]
fn soundfont_catalog_matches_the_upstream_fixture() {
    let mut synth = Synth::new(Settings::default());
    let id = synth
        .load_soundfont_file(fixture("VintageDreamsWaves-v2.sf2"))
        .unwrap();
    let font = synth.soundfont(id).unwrap();
    assert_eq!(font.preset_count(), 136);
    assert!(!font.name().is_empty());

    let presets: Vec<_> = font.presets().collect();
    assert!(presets
        .iter()
        .any(|preset| preset.name == "FM Bells 1" && preset.bank == 0 && preset.program == 0));
    assert!(presets
        .iter()
        .any(|preset| preset.name == "TR-101 Drumset" && preset.bank == 128));

    let unique: HashSet<_> = presets
        .iter()
        .map(|preset| (preset.bank, preset.program))
        .collect();
    assert_eq!(unique.len(), presets.len());
}

#[test]
fn loaded_preset_renders_a_looped_stereo_note() {
    let mut synth = playing_synth();
    let started = synth.note_on(0, 60, 100).unwrap();
    assert_eq!(started, 2, "FM Bells layers a left zone and a right zone");
    assert_eq!(synth.active_voices(), 2);

    let mut buffer = vec![0.0; 22_050 * 2];
    synth.render(&mut buffer);
    assert_finite(&buffer);
    let level = rms(&buffer);
    assert!(level > 0.01, "held note rms was {level}");
    let left = rms_channel(&buffer, 0);
    let right = rms_channel(&buffer, 1);
    assert!(left > 0.005, "left rms {left}");
    assert!(right > 0.005, "right rms {right}");
    // The bell samples are short loops. A voice that ignores the loop ends
    // within a few milliseconds, so it must still be active after half a second.
    assert_eq!(synth.active_voices(), 2);

    synth.note_off(0, 60).unwrap();
    let mut tail = vec![0.0; 44_100 * 3 * 2];
    synth.render(&mut tail);
    assert_finite(&tail);
    let tail_level = rms(&tail[tail.len() - 8_000..]);
    assert!(
        tail_level < level * 0.05,
        "release tail {tail_level} stayed close to the held level {level}"
    );
}

#[test]
fn drum_bank_on_channel_9_plays_the_mapped_key() {
    let mut synth = playing_synth();
    let started = synth.note_on(9, 71, 110).unwrap();
    assert!(started >= 1, "maracas key produced no voices");
    let mut buffer = vec![0.0; 8_000];
    synth.render(&mut buffer);
    assert_finite(&buffer);
    assert!(rms(&buffer) > 0.005, "drum rms {}", rms(&buffer));
    assert_eq!(synth.note_on(0, 71, 110).unwrap(), 2);
}

#[test]
fn program_change_selects_another_loaded_preset() {
    let mut synth = playing_synth();
    synth.program_change(0, 2).unwrap();
    assert!(synth.note_on(0, 60, 100).unwrap() >= 1);
    let mut buffer = vec![0.0; 8_000];
    synth.render(&mut buffer);
    assert_finite(&buffer);
    assert!(rms(&buffer) > 0.005, "square flute rms {}", rms(&buffer));
}

#[test]
fn later_soundfont_wins_until_a_channel_is_pinned() {
    let mut synth = Synth::new(Settings {
        gain: 0.8,
        ..Settings::default()
    });
    let sine = synth.load_soundfont(&builtin_sine_font()).unwrap();
    synth
        .load_soundfont_file(fixture("VintageDreamsWaves-v2.sf2"))
        .unwrap();
    synth.control_change(0, 7, 127).unwrap();
    assert_eq!(synth.note_on(0, 60, 100).unwrap(), 2);

    synth.program_select(1, sine, 0, 0).unwrap();
    assert_eq!(synth.note_on(1, 69, 100).unwrap(), 1);
    let mut buffer = vec![0.0; 4_000];
    synth.render(&mut buffer);
    assert_finite(&buffer);
}

#[test]
fn all_sound_off_silences_the_loaded_preset() {
    let mut synth = playing_synth();
    synth.set_reverb(false);
    synth.set_chorus(false);
    synth.note_on(0, 60, 100).unwrap();
    let mut onset = vec![0.0; 2_000];
    synth.render(&mut onset);
    synth.control_change(0, 120, 0).unwrap();
    assert_eq!(synth.active_voices(), 0);
    let mut rest = vec![0.0; 2_000];
    synth.render(&mut rest);
    assert!(rms(&rest) < 1.0e-6);
}

#[test]
fn midi_note_on_matches_the_direct_api() {
    let mut synth = playing_synth();
    synth.handle_midi(&[0x90, 60, 100]).unwrap();
    assert_eq!(synth.active_voices(), 2);
    synth.handle_midi(&[0x80, 60, 0]).unwrap();
    assert!(synth.active_voices() <= 2);
}

#[test]
fn compressed_sf3_loads_and_truncated_banks_are_rejected() {
    let mut synth = Synth::new(Settings::default());
    let id = synth
        .load_soundfont_file(fixture("VintageDreamsWaves-v2.sf3"))
        .expect("SF3 Vorbis bank");
    assert!(synth.soundfont(id).unwrap().preset_count() > 0);
    synth.program_select(0, id, 0, 0).unwrap();
    synth.note_on(0, 60, 100).unwrap();
    let mut buffer = vec![0.0; 4_000];
    synth.render(&mut buffer);
    assert!(rms(&buffer) > 1.0e-4, "SF3 note was silent");
    synth.control_change(0, 120, 0).unwrap();

    let bytes = std::fs::read(fixture("VintageDreamsWaves-v2.sf2")).unwrap();
    let truncated = synth.load_soundfont(&bytes[..64]);
    assert!(matches!(truncated, Err(Error::SoundFont(_))));
    assert!(matches!(
        synth.load_soundfont_file(fixture("missing.sf2")),
        Err(Error::Io(_))
    ));
    assert!(matches!(synth.program_select(0, 9, 0, 0), Err(Error::Font)));
}

#[test]
fn unicode_filename_loads_the_same_bank() {
    let mut synth = Synth::new(Settings::default());
    let id = synth
        .load_soundfont_file(fixture("■VintageDreamsWaves-v2■.sf2"))
        .unwrap();
    assert_eq!(synth.soundfont(id).unwrap().preset_count(), 136);
}

#[test]
fn maracas_start_one_voice() {
    let mut synth = Synth::new(Settings {
        gain: 0.5,
        reverb: false,
        chorus: false,
        limiter: false,
        ..Settings::default()
    });
    synth
        .load_soundfont_file(fixture("VintageDreamsWaves-v2.sf2"))
        .unwrap();
    synth.control_change(9, 7, 127).unwrap();
    synth.control_change(9, 11, 127).unwrap();
    let started = synth.note_on(9, 71, 110).unwrap();
    assert_eq!(started, 1, "maracas started {started} voices");
}

fn rms_channel(buffer: &[f32], channel: usize) -> f32 {
    let frames = buffer.as_chunks::<2>().0;
    if frames.is_empty() {
        return 0.0;
    }
    let sum: f32 = frames
        .iter()
        .map(|frame| frame[channel] * frame[channel])
        .sum();
    (sum / frames.len() as f32).sqrt()
}
