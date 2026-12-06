//! Playback features that sit on top of SoundFont rendering.

use fluidsynth_rs::{
    builtin_sine_font, ChorusParams, FilterMode, Interpolation, ReverbModel, ReverbParams,
    Settings, Synth,
};

fn synth() -> Synth {
    let mut synth = Synth::new(Settings {
        gain: 0.5,
        polyphony: 8,
        reverb: false,
        chorus: false,
        limiter: false,
        ..Settings::default()
    });
    let id = synth.load_soundfont(&builtin_sine_font()).unwrap();
    synth.program_select(0, id, 0, 0).unwrap();
    synth.control_change(0, 7, 127).unwrap();
    synth.control_change(0, 11, 127).unwrap();
    synth
}

fn rms(buffer: &[f32]) -> f32 {
    let frames = buffer.len() / 2;
    if frames == 0 {
        return 0.0;
    }
    let sum: f32 = buffer.iter().map(|sample| sample * sample).sum();
    (sum / frames as f32).sqrt()
}

fn goertzel(buffer: &[f32], frequency: f32) -> f32 {
    let mut real = 0.0f32;
    let mut imag = 0.0f32;
    let step = std::f32::consts::TAU * frequency / 44_100.0;
    for (index, frame) in buffer.as_chunks::<2>().0.iter().enumerate() {
        let mono = 0.5 * (frame[0] + frame[1]);
        let angle = step * index as f32;
        real += mono * angle.cos();
        imag -= mono * angle.sin();
    }
    real.hypot(imag)
}

#[test]
fn reverb_continues_after_the_note_is_cut() {
    let mut dry = synth();
    let mut wet = synth();
    wet.set_reverb(true);
    wet.control_change(0, 91, 127).unwrap();
    dry.note_on(0, 69, 120).unwrap();
    wet.note_on(0, 69, 120).unwrap();
    let mut warm = vec![0.0; 8_000];
    dry.render(&mut warm);
    wet.render(&mut warm);
    dry.control_change(0, 120, 0).unwrap();
    wet.control_change(0, 120, 0).unwrap();
    let mut tail_dry = vec![0.0; 8_000];
    let mut tail_wet = vec![0.0; 8_000];
    dry.render(&mut tail_dry);
    wet.render(&mut tail_wet);
    assert!(rms(&tail_wet) > rms(&tail_dry) * 4.0 + 1.0e-4);
}

#[test]
fn chorus_changes_the_sustained_tone() {
    let mut dry = synth();
    let mut wet = synth();
    wet.set_chorus(true);
    wet.control_change(0, 93, 127).unwrap();
    dry.note_on(0, 69, 120).unwrap();
    wet.note_on(0, 69, 120).unwrap();
    let mut left = vec![0.0; 16_000];
    let mut right = vec![0.0; 16_000];
    dry.render(&mut left);
    wet.render(&mut right);
    assert_ne!(left, right);
}

#[test]
fn limiter_keeps_a_loud_mix_inside_full_scale() {
    let mut open = synth();
    open.set_gain(8.0);
    open.set_limiter(false);
    open.note_on(0, 69, 127).unwrap();
    let mut hot = vec![0.0; 8_000];
    open.render(&mut hot);
    let mut limited = synth();
    limited.set_gain(8.0);
    limited.set_limiter(true);
    limited.note_on(0, 69, 127).unwrap();
    let mut cool = vec![0.0; 8_000];
    limited.render(&mut cool);
    let peak = cool
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0f32, f32::max);
    assert!(hot.iter().any(|sample| sample.abs() > 1.0));
    assert!(peak <= 1.0, "limited peak {peak}");
}

#[test]
fn four_point_interpolation_differs_on_a_transposed_note() {
    let mut linear = synth();
    linear.set_interpolation(Interpolation::Linear);
    let mut cubic = synth();
    cubic.set_interpolation(Interpolation::Point4);
    linear.note_on(0, 60, 110).unwrap();
    cubic.note_on(0, 60, 110).unwrap();
    let mut a = vec![0.0; 4_000];
    let mut b = vec![0.0; 4_000];
    linear.render(&mut a);
    cubic.render(&mut b);
    assert_ne!(a, b);
}

#[test]
fn highpass_removes_the_low_sine() {
    let mut low = synth();
    let mut high = synth();
    high.set_filter_mode(FilterMode::HighPass);
    low.note_on(0, 69, 120).unwrap();
    high.note_on(0, 69, 120).unwrap();
    let mut a = vec![0.0; 8_000];
    let mut b = vec![0.0; 8_000];
    low.render(&mut a);
    high.render(&mut b);
    assert!(rms(&b) < rms(&a) * 0.25, "highpass {}", rms(&b));
}

#[test]
fn fine_tune_raises_the_pitch_by_about_a_semitone() {
    let mut synth = synth();
    synth.control_change(0, 101, 0).unwrap();
    synth.control_change(0, 100, 1).unwrap();
    synth.control_change(0, 6, 127).unwrap();
    synth.control_change(0, 38, 127).unwrap();
    synth.note_on(0, 69, 120).unwrap();
    let mut buffer = vec![0.0; 8_000];
    synth.render(&mut buffer);
    let target = 441.0 * 2.0f32.powf(100.0 / 1200.0);
    let tuned = goertzel(&buffer[2000..], target);
    let original = goertzel(&buffer[2000..], 441.0);
    assert!(tuned > original, "tuned {tuned}, original {original}");
}

#[test]
fn soft_pedal_is_quieter() {
    let mut soft = synth();
    let mut plain = synth();
    soft.control_change(0, 67, 127).unwrap();
    soft.note_on(0, 69, 120).unwrap();
    plain.note_on(0, 69, 120).unwrap();
    let mut a = vec![0.0; 4_000];
    let mut b = vec![0.0; 4_000];
    soft.render(&mut a);
    plain.render(&mut b);
    assert!(
        rms(&a) < rms(&b) * 0.6,
        "soft {}, plain {}",
        rms(&a),
        rms(&b)
    );
}

#[test]
fn portamento_glides_between_two_notes() {
    let mut synth = synth();
    synth.control_change(0, 126, 1).unwrap();
    synth.control_change(0, 65, 127).unwrap();
    synth.control_change(0, 5, 80).unwrap();
    synth.note_on(0, 69, 120).unwrap();
    let mut first = vec![0.0; 4_000];
    synth.render(&mut first);
    synth.note_on(0, 76, 120).unwrap();
    let mut glide = vec![0.0; 4_000];
    synth.render(&mut glide);
    let early = goertzel(&glide[..2000], 441.0);
    let jumped = goertzel(&glide[..2000], 441.0 * 1.5);
    assert!(early > jumped, "early {early}, jumped {jumped}");
}

#[test]
fn scheduled_note_starts_on_its_sample() {
    let mut synth = synth();
    synth.schedule(1_000, &[0x90, 69, 100]);
    let mut before = vec![0.0; 1_000];
    synth.render(&mut before);
    assert_eq!(synth.active_voices(), 0);
    let mut after = vec![0.0; 2_000];
    synth.render(&mut after);
    assert_eq!(synth.active_voices(), 1);
    assert!(rms(&after) > 0.01);
}

#[test]
fn midi_file_note_off_lands_half_a_second_later() {
    let track = [
        0x00, 0x90, 69, 100, 0x60, 0x80, 69, 0, 0x00, 0xff, 0x2f, 0x00,
    ];
    let mut data = Vec::new();
    data.extend_from_slice(b"MThd");
    data.extend_from_slice(&6u32.to_be_bytes());
    data.extend_from_slice(&0u16.to_be_bytes());
    data.extend_from_slice(&1u16.to_be_bytes());
    data.extend_from_slice(&96u16.to_be_bytes());
    data.extend_from_slice(b"MTrk");
    data.extend_from_slice(&(track.len() as u32).to_be_bytes());
    data.extend_from_slice(&track);

    let mut synth = synth();
    assert_eq!(synth.load_midi(&data).unwrap(), 2);
    let mut head = vec![0.0; 2_000];
    synth.render(&mut head);
    assert_eq!(synth.active_voices(), 1);
    let mut rest = vec![0.0; 44_100 * 8];
    synth.render(&mut rest);
    assert!(rms(&rest[..2_000]) > 0.01, "note ended before its MIDI off");
    let end = rms(&rest[rest.len() - 4_000..]);
    assert!(
        end < 1.0e-4 && synth.active_voices() == 0,
        "voices {} end rms {end}",
        synth.active_voices()
    );
}

#[test]
fn gm_reset_and_running_status() {
    let mut synth = synth();
    synth.handle_bytes(&[0x90, 69, 120, 69, 0]).unwrap();
    let mut tail = vec![0.0; 44_100 * 3];
    synth.render(&mut tail);
    assert!(
        rms(&tail[tail.len() - 2_000..]) < 1.0e-3,
        "running-status note-off did not release"
    );
    synth.handle_bytes(&[0x90, 69, 120]).unwrap();
    assert_eq!(synth.active_voices(), 1);
    synth
        .handle_bytes(&[0xf0, 0x7e, 0x7f, 0x09, 0x01, 0xf7])
        .unwrap();
    assert_eq!(synth.active_voices(), 0);
}

#[test]
fn nrpn_filter_darkens_the_tone() {
    let mut open = synth();
    let mut dark = synth();
    dark.control_change(0, 99, 0).unwrap();
    dark.control_change(0, 98, 8).unwrap();
    dark.control_change(0, 6, 0).unwrap();
    open.note_on(0, 69, 120).unwrap();
    dark.note_on(0, 69, 120).unwrap();
    let mut a = vec![0.0; 8_000];
    let mut b = vec![0.0; 8_000];
    open.render(&mut a);
    dark.render(&mut b);
    assert!(
        rms(&b) < rms(&a) * 0.5,
        "dark {}, open {}",
        rms(&b),
        rms(&a)
    );
}

#[test]
fn unload_silences_the_bank() {
    let mut synth = synth();
    let id = 0;
    synth.note_on(0, 69, 100).unwrap();
    assert_eq!(synth.active_voices(), 1);
    synth.unload_soundfont(id).unwrap();
    assert_eq!(synth.active_voices(), 0);
    assert!(synth.soundfont(id).is_none());
    assert!(synth.unload_soundfont(id).is_err());
}

#[test]
fn dls_bank_plays_a_note() {
    let path = format!(
        "{}/vendor/fluidsynth/sf2/VintageDreamsWaves-v2.dls",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut synth = Synth::new(Settings {
        gain: 0.4,
        ..Settings::default()
    });
    let id = synth.load_soundfont_file(path).unwrap();
    assert!(synth.soundfont(id).unwrap().preset_count() > 10);
    synth.program_select(0, id, 0, 0).unwrap();
    assert!(synth.note_on(0, 60, 100).unwrap() > 0);
    let mut buffer = vec![0.0; 8_000];
    synth.render(&mut buffer);
    assert!(rms(&buffer) > 1.0e-4, "DLS note was silent");
}

#[test]
fn seven_point_interpolation_differs_from_four_point() {
    let mut cubic = synth();
    cubic.set_interpolation(Interpolation::Point4);
    let mut sinc = synth();
    sinc.set_interpolation(Interpolation::Sinc7);
    cubic.note_on(0, 60, 110).unwrap();
    sinc.note_on(0, 60, 110).unwrap();
    let mut a = vec![0.0; 4_000];
    let mut b = vec![0.0; 4_000];
    cubic.render(&mut a);
    sinc.render(&mut b);
    assert_ne!(a, b);
}

#[test]
fn dropped_samples_differ_from_linear_when_the_pitch_moves() {
    let mut linear = synth();
    linear.set_interpolation(Interpolation::Linear);
    let mut nearest = synth();
    nearest.set_interpolation(Interpolation::None);
    linear.note_on(0, 60, 110).unwrap();
    nearest.note_on(0, 60, 110).unwrap();
    let mut a = vec![0.0; 4_000];
    let mut b = vec![0.0; 4_000];
    linear.render(&mut a);
    nearest.render(&mut b);
    assert_ne!(a, b);
}

#[test]
fn gs_release_shortens_a_note_that_is_already_sounding() {
    let mut shortened = synth();
    let mut held = synth();
    shortened.note_on(0, 69, 110).unwrap();
    held.note_on(0, 69, 110).unwrap();
    let mut warm = vec![0.0; 2_000];
    shortened.render(&mut warm);
    held.render(&mut warm);
    shortened.control_change(0, 72, 0).unwrap();
    shortened.note_on(0, 69, 0).unwrap();
    held.note_on(0, 69, 0).unwrap();
    let mut early = vec![0.0; 8_000];
    let mut late = vec![0.0; 8_000];
    shortened.render(&mut early);
    held.render(&mut late);
    assert!(
        rms(&early) < rms(&late) * 0.5,
        "short {} long {}",
        rms(&early),
        rms(&late)
    );
}

#[test]
fn midi_file_sysex_sets_master_volume() {
    let mut track = vec![0x00, 0xf0, 0x07, 0x7f, 0x7f, 0x04, 0x01, 0x00, 0x00, 0xf7];
    track.extend_from_slice(&[0x00, 0x90, 60, 100, 0x00, 0xff, 0x2f, 0x00]);
    let mut file = Vec::new();
    file.extend_from_slice(b"MThd");
    file.extend_from_slice(&6u32.to_be_bytes());
    file.extend_from_slice(&0u16.to_be_bytes());
    file.extend_from_slice(&1u16.to_be_bytes());
    file.extend_from_slice(&96u16.to_be_bytes());
    file.extend_from_slice(b"MTrk");
    file.extend_from_slice(&(track.len() as u32).to_be_bytes());
    file.extend_from_slice(&track);
    let mut synth = synth();
    assert!(synth.load_midi(&file).unwrap() >= 2);
    let mut buffer = vec![0.0; 4_000];
    synth.render(&mut buffer);
    assert!(rms(&buffer) < 1.0e-5, "rms {}", rms(&buffer));
}

#[test]
fn dls_switch_transform_quiets_a_high_velocity() {
    let quiet = play_dls(&[(2, 0x0001, 3, 960 * 65536)], 100);
    let open = play_dls(&[(2, 0x0001, 3, 960 * 65536)], 20);
    assert!(
        rms(&open) > rms(&quiet) * 4.0,
        "open {} quiet {}",
        rms(&open),
        rms(&quiet)
    );
}

#[test]
fn dls_lfo_to_pitch_moves_the_tone() {
    let steady = play_dls(&[], 100);
    let moving = play_dls(&[(1, 0x0003, 0, 600 * 65536)], 100);
    assert_ne!(steady, moving);
}

fn play_dls(connections: &[(u16, u16, u16, i32)], velocity: u8) -> Vec<f32> {
    let mut synth = Synth::new(Settings {
        gain: 0.5,
        polyphony: 4,
        reverb: false,
        chorus: false,
        limiter: false,
        ..Settings::default()
    });
    let id = synth.load_soundfont(&connection_dls(connections)).unwrap();
    synth.program_select(0, id, 0, 0).unwrap();
    synth.control_change(0, 7, 127).unwrap();
    synth.control_change(0, 11, 127).unwrap();
    synth.note_on(0, 60, velocity).unwrap();
    let mut buffer = vec![0.0; 8_000];
    synth.render(&mut buffer);
    buffer
}

fn connection_dls(connections: &[(u16, u16, u16, i32)]) -> Vec<u8> {
    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }
    fn list(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut inner = kind.to_vec();
        inner.extend_from_slice(body);
        chunk(b"LIST", &inner)
    }
    let mut pcm = Vec::new();
    for index in 0..256 {
        let sample = ((index as f32 * 0.3).sin() * 12_000.0) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    let fmt = [
        0x01, 0x00, 0x01, 0x00, 0x44, 0xac, 0x00, 0x00, 0x88, 0x58, 0x01, 0x00, 0x02, 0x00, 0x10,
        0x00,
    ];
    let wave = list(
        b"wave",
        &[chunk(b"fmt ", &fmt), chunk(b"data", &pcm)].concat(),
    );
    let mut records = Vec::new();
    for (source, dest, transform, scale) in connections {
        records.extend_from_slice(&source.to_le_bytes());
        records.extend_from_slice(&0u16.to_le_bytes());
        records.extend_from_slice(&dest.to_le_bytes());
        records.extend_from_slice(&transform.to_le_bytes());
        records.extend_from_slice(&scale.to_le_bytes());
    }
    let mut art = Vec::new();
    art.extend_from_slice(&8u32.to_le_bytes());
    art.extend_from_slice(&(connections.len() as u32).to_le_bytes());
    art.extend_from_slice(&records);
    let mut rgnh = Vec::new();
    for value in [0u16, 127, 0, 127, 0, 0] {
        rgnh.extend_from_slice(&value.to_le_bytes());
    }
    let region = list(
        b"rgn ",
        &[
            chunk(b"rgnh", &rgnh),
            chunk(b"wlnk", &[0u8; 12]),
            list(b"lart", &chunk(b"art1", &art)),
        ]
        .concat(),
    );
    let mut insh = Vec::new();
    insh.extend_from_slice(&1u32.to_le_bytes());
    insh.extend_from_slice(&0u32.to_le_bytes());
    insh.extend_from_slice(&0u32.to_le_bytes());
    let instrument = list(
        b"ins ",
        &[chunk(b"insh", &insh), list(b"lrgn", &region)].concat(),
    );
    let body = [list(b"lins", &instrument), list(b"wvpl", &wave)].concat();
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    file.extend_from_slice(b"DLS ");
    file.extend_from_slice(&body);
    file
}

#[test]
fn gs_brightness_darkens_a_new_note() {
    let mut bright = synth();
    let mut dark = synth();
    dark.control_change(0, 74, 0).unwrap();
    bright.note_on(0, 96, 110).unwrap();
    dark.note_on(0, 96, 110).unwrap();
    let mut open = vec![0.0; 4_000];
    let mut closed = vec![0.0; 4_000];
    bright.render(&mut open);
    dark.render(&mut closed);
    assert!(rms(&closed) < rms(&open) * 0.5);
}

#[test]
fn balance_silences_the_right_channel() {
    let mut synth = synth();
    synth.control_change(0, 8, 0).unwrap();
    synth.note_on(0, 69, 110).unwrap();
    let mut buffer = vec![0.0; 4_000];
    synth.render(&mut buffer);
    let left = rms_channel(&buffer, 0);
    let right = rms_channel(&buffer, 1);
    assert!(left > 0.01, "left {left}");
    assert!(right < left * 0.05, "right {right} left {left}");
}

#[test]
fn breath_attenuation_is_opt_in() {
    let mut open = synth();
    open.set_breath_to_attenuation(true);
    open.control_change(0, 2, 127).unwrap();
    let mut closed = synth();
    closed.set_breath_to_attenuation(true);
    closed.control_change(0, 2, 0).unwrap();
    open.note_on(0, 69, 110).unwrap();
    closed.note_on(0, 69, 110).unwrap();
    let mut loud = vec![0.0; 4_000];
    let mut quiet = vec![0.0; 4_000];
    open.render(&mut loud);
    closed.render(&mut quiet);
    assert!(rms(&quiet) < rms(&loud) * 0.05);
}

#[test]
fn rpn_5_zero_removes_modulation_wheel_vibrato() {
    let mut wide = synth();
    wide.control_change(0, 1, 127).unwrap();
    let mut none = synth();
    none.control_change(0, 101, 0).unwrap();
    none.control_change(0, 100, 5).unwrap();
    none.control_change(0, 6, 0).unwrap();
    none.control_change(0, 38, 0).unwrap();
    none.control_change(0, 1, 127).unwrap();
    wide.note_on(0, 69, 110).unwrap();
    none.note_on(0, 69, 110).unwrap();
    let mut a = vec![0.0; 8_000];
    let mut b = vec![0.0; 8_000];
    wide.render(&mut a);
    none.render(&mut b);
    assert_ne!(a, b);
}

#[test]
fn scala_tuning_moves_the_pitch() {
    let mut plain = synth();
    let mut tuned = synth();
    let mut scale = [0.0; 12];
    scale[1] = 100.0;
    tuned.set_scale_tuning(0, &scale).unwrap();
    plain.note_on(0, 61, 110).unwrap();
    tuned.note_on(0, 61, 110).unwrap();
    let mut a = vec![0.0; 8_000];
    let mut b = vec![0.0; 8_000];
    plain.render(&mut a);
    tuned.render(&mut b);
    let base = 441.0 * 2.0_f32.powf(-800.0 / 1_200.0);
    assert!(goertzel(&a, base) > goertzel(&a, base * 2.0_f32.powf(100.0 / 1_200.0)));
    assert!(goertzel(&b, base * 2.0_f32.powf(100.0 / 1_200.0)) > goertzel(&b, base));
}

#[test]
fn master_volume_sysex_silences_the_mix() {
    let mut synth = synth();
    synth
        .handle_midi(&[0xf0, 0x7f, 0x7f, 0x04, 0x01, 0x00, 0x00, 0xf7])
        .unwrap();
    synth.note_on(0, 69, 120).unwrap();
    let mut buffer = vec![0.0; 2_000];
    synth.render(&mut buffer);
    assert!(rms(&buffer) < 1.0e-6);
}

#[test]
fn reverb_room_size_changes_the_tail() {
    let mut small = synth();
    let mut large = synth();
    small.set_reverb(true);
    large.set_reverb(true);
    small.set_reverb_params(ReverbParams {
        room: 0.05,
        ..ReverbParams::default()
    });
    large.set_reverb_params(ReverbParams {
        room: 0.95,
        ..ReverbParams::default()
    });
    small.control_change(0, 91, 127).unwrap();
    large.control_change(0, 91, 127).unwrap();
    small.note_on(0, 69, 120).unwrap();
    large.note_on(0, 69, 120).unwrap();
    let mut warm = vec![0.0; 4_000];
    small.render(&mut warm);
    large.render(&mut warm);
    small.control_change(0, 120, 0).unwrap();
    large.control_change(0, 120, 0).unwrap();
    let mut a = vec![0.0; 12_000];
    let mut b = vec![0.0; 12_000];
    small.render(&mut a);
    large.render(&mut b);
    assert!(
        rms(&b) > rms(&a) * 1.2,
        "large {} small {}",
        rms(&b),
        rms(&a)
    );
}

#[test]
fn plate_reverb_differs_from_the_room() {
    let mut room = synth();
    let mut plate = synth();
    room.set_reverb(true);
    plate.set_reverb(true);
    plate.set_reverb_model(ReverbModel::Plate);
    room.control_change(0, 91, 127).unwrap();
    plate.control_change(0, 91, 127).unwrap();
    room.note_on(0, 69, 120).unwrap();
    plate.note_on(0, 69, 120).unwrap();
    let mut a = vec![0.0; 8_000];
    let mut b = vec![0.0; 8_000];
    room.render(&mut a);
    plate.render(&mut b);
    assert_ne!(a, b);
}

#[test]
fn chorus_speed_changes_the_tone() {
    let mut slow = synth();
    let mut fast = synth();
    slow.set_chorus(true);
    fast.set_chorus(true);
    slow.set_chorus_params(ChorusParams {
        speed_hz: 0.2,
        ..ChorusParams::default()
    });
    fast.set_chorus_params(ChorusParams {
        speed_hz: 4.0,
        ..ChorusParams::default()
    });
    slow.control_change(0, 93, 127).unwrap();
    fast.control_change(0, 93, 127).unwrap();
    slow.note_on(0, 69, 110).unwrap();
    fast.note_on(0, 69, 110).unwrap();
    let mut a = vec![0.0; 16_000];
    let mut b = vec![0.0; 16_000];
    slow.render(&mut a);
    fast.render(&mut b);
    assert_ne!(a, b);
}

#[test]
fn dls_velocity_connection_pans_a_loud_note() {
    let mut synth = Synth::new(Settings {
        gain: 0.5,
        polyphony: 4,
        reverb: false,
        chorus: false,
        limiter: false,
        ..Settings::default()
    });
    let id = synth.load_soundfont(&velocity_pan_dls()).unwrap();
    synth.program_select(0, id, 0, 0).unwrap();
    synth.control_change(0, 7, 127).unwrap();
    synth.control_change(0, 11, 127).unwrap();
    synth.note_on(0, 60, 127).unwrap();
    let mut buffer = vec![0.0; 4_000];
    synth.render(&mut buffer);
    let left = rms_channel(&buffer, 0);
    let right = rms_channel(&buffer, 1);
    assert!(right > left * 3.0, "right {right} left {left}");
}

fn rms_channel(buffer: &[f32], channel: usize) -> f32 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for (index, sample) in buffer.iter().enumerate() {
        if index % 2 == channel {
            sum += sample * sample;
            count += 1;
        }
    }
    (sum / count.max(1) as f32).sqrt()
}

fn velocity_pan_dls() -> Vec<u8> {
    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() % 2 == 1 {
            out.push(0);
        }
        out
    }
    fn list(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut inner = kind.to_vec();
        inner.extend_from_slice(body);
        chunk(b"LIST", &inner)
    }
    let mut pcm = Vec::new();
    for index in 0..128 {
        let sample = ((index as f32 * 0.4).sin() * 12_000.0) as i16;
        pcm.extend_from_slice(&sample.to_le_bytes());
    }
    let fmt = [
        0x01, 0x00, 0x01, 0x00, 0x44, 0xac, 0x00, 0x00, 0x88, 0x58, 0x01, 0x00, 0x02, 0x00, 0x10,
        0x00,
    ];
    let wave = list(
        b"wave",
        &[chunk(b"fmt ", &fmt), chunk(b"data", &pcm)].concat(),
    );
    let mut connection = Vec::new();
    connection.extend_from_slice(&2u16.to_le_bytes());
    connection.extend_from_slice(&0u16.to_le_bytes());
    connection.extend_from_slice(&0x0004u16.to_le_bytes());
    connection.extend_from_slice(&0u16.to_le_bytes());
    connection.extend_from_slice(&(500i32 * 65536).to_le_bytes());
    let mut art = Vec::new();
    art.extend_from_slice(&8u32.to_le_bytes());
    art.extend_from_slice(&1u32.to_le_bytes());
    art.extend_from_slice(&connection);
    let rgnh = {
        let mut body = Vec::new();
        for value in [0u16, 127, 0, 127, 0, 0] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body
    };
    let wlnk = vec![0u8; 12];
    let region = list(
        b"rgn ",
        &[
            chunk(b"rgnh", &rgnh),
            chunk(b"wlnk", &wlnk),
            list(b"lart", &chunk(b"art1", &art)),
        ]
        .concat(),
    );
    let mut insh = Vec::new();
    insh.extend_from_slice(&1u32.to_le_bytes());
    insh.extend_from_slice(&0u32.to_le_bytes());
    insh.extend_from_slice(&0u32.to_le_bytes());
    let instrument = list(
        b"ins ",
        &[chunk(b"insh", &insh), list(b"lrgn", &region)].concat(),
    );
    let body = [list(b"lins", &instrument), list(b"wvpl", &wave)].concat();
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    file.extend_from_slice(b"DLS ");
    file.extend_from_slice(&body);
    file
}
