//! Render one MIDI file per comparison case with FluidSynth and with this crate.
//!
//! The case list is `docs/COMPARE.md`. Output WAVs are written under `target/compare`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use fluidsynth_rs::{builtin_sine_font, Interpolation, Settings, Synth};

const RATE: u32 = 44_100;
const GAIN: f32 = 0.5;

#[test]
fn fluidsynth_and_this_crate_match() {
    let fluidsynth = which("fluidsynth");
    let root = PathBuf::from(env_manifest()).join("target/compare");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let sine = root.join("sine.sf2");
    fs::write(&sine, builtin_sine_font()).unwrap();
    let vintage =
        PathBuf::from(env_manifest()).join("vendor/fluidsynth/sf2/VintageDreamsWaves-v2.sf2");

    let mut rendered = Vec::new();
    let mut failures = Vec::new();
    for case in cases() {
        let font = match case.font {
            Font::Sine => sine.clone(),
            Font::Vintage => vintage.clone(),
        };
        let dir = root.join(case.name);
        fs::create_dir_all(&dir).unwrap();
        let midi_path = dir.join("score.mid");
        fs::write(&midi_path, &case.midi).unwrap();
        let fluid_path = dir.join("fluidsynth.wav");
        let our_path = dir.join("ours.wav");
        render_fluidsynth(&fluidsynth, &font, &midi_path, &fluid_path);
        let ours = render_ours(&fs::read(&font).unwrap(), &case.midi, case.seconds);
        write_f32_wav(&our_path, &ours, RATE);
        let (fluid_rate, fluid) = read_wav(&fluid_path);
        if fluid_rate != RATE {
            failures.push(format!(
                "{}: FluidSynth sample rate {fluid_rate}",
                case.name
            ));
            continue;
        }
        let report = compare(case.name, &ours, &fluid, &case.check);
        println!("{report}");
        if let Some(problem) = report_failure(case.name, &ours, &fluid, &case.check) {
            failures.push(problem);
        }
        rendered.push((case.name, ours, fluid));
    }

    if let Some(problem) = velocity_ratio(&rendered) {
        failures.push(problem);
    }
    if !failures.is_empty() {
        panic!("comparison failures:\n{}", failures.join("\n"));
    }
}

fn velocity_ratio(rendered: &[(&str, Vec<f32>, Vec<f32>)]) -> Option<String> {
    let full = rendered.iter().find(|item| item.0 == "a4_full")?;
    let soft = rendered.iter().find(|item| item.0 == "velocity_soft")?;
    let ours = window_rms(&soft.1, 0.2, 0.7) / window_rms(&full.1, 0.2, 0.7).max(1.0e-8);
    let fluid = window_rms(&soft.2, 0.2, 0.7) / window_rms(&full.2, 0.2, 0.7).max(1.0e-8);
    println!("velocity_soft/a4_full rms ratio ours {ours:.3} fluidsynth {fluid:.3}");
    if (ours - fluid).abs() > 0.08 {
        return Some(format!(
            "velocity ratio differs: ours {ours:.3} fluidsynth {fluid:.3}"
        ));
    }
    None
}

struct Case {
    name: &'static str,
    font: Font,
    midi: Vec<u8>,
    seconds: f32,
    check: Check,
}

enum Font {
    Sine,
    Vintage,
}

enum Check {
    /// Steady pitch, in hertz, measured on the left channel from this time.
    Pitch {
        hz: f32,
        at: f32,
    },
    LeftOnly,
    Silent,
    /// This crate is silent. FluidSynth 2.4.8 ignores the message, so its file may still sound.
    OursSilent,
    /// Quiet after this time. The start of the file may still contain the note.
    SilentAfter {
        at: f32,
    },
    Audible,
    /// Energy must drop once the note-off inside the file has been reached.
    NoteOff {
        off_at: f32,
    },
    /// The sustain window stays loud, and the window after the pedal lifts does not.
    SustainHold {
        hold_at: f32,
        release_at: f32,
    },
}

fn cases() -> Vec<Case> {
    let tail = 2.0;
    vec![
        Case {
            name: "a4_full",
            font: Font::Sine,
            midi: note_score(&[(0, 0x90, 69, 127)], tail),
            seconds: tail,
            check: Check::Pitch { hz: 441.0, at: 0.2 },
        },
        Case {
            name: "c4",
            font: Font::Sine,
            midi: note_score(&[(0, 0x90, 60, 100)], tail),
            seconds: tail,
            check: Check::Pitch {
                hz: 441.0 * 2.0_f32.powf(-9.0 / 12.0),
                at: 0.2,
            },
        },
        Case {
            name: "velocity_soft",
            font: Font::Sine,
            midi: note_score(&[(0, 0x90, 69, 40)], tail),
            seconds: tail,
            check: Check::Pitch { hz: 441.0, at: 0.2 },
        },
        Case {
            name: "pan_left",
            font: Font::Sine,
            midi: with_setup(
                &[(0, vec![0xB0, 10, 0]), (0, vec![0x90, 69, 127])],
                secs(2.0),
            ),
            seconds: tail,
            check: Check::LeftOnly,
        },
        Case {
            name: "pitch_bend",
            font: Font::Sine,
            midi: with_setup(
                &[(0, vec![0xE0, 0x7F, 0x7F]), (0, vec![0x90, 69, 127])],
                secs(2.0),
            ),
            seconds: tail,
            check: Check::Pitch {
                hz: 441.0 * 2.0_f32.powf(2.0 / 12.0),
                at: 0.2,
            },
        },
        Case {
            name: "note_off",
            font: Font::Sine,
            midi: note_score(&[(0, 0x90, 69, 127), (secs(0.5), 0x80, 69, 0)], tail),
            seconds: tail,
            check: Check::NoteOff { off_at: 0.5 },
        },
        Case {
            name: "sustain",
            font: Font::Sine,
            midi: with_setup(
                &[
                    (0, vec![0xB0, 64, 127]),
                    (0, vec![0x90, 69, 127]),
                    (secs(0.5), vec![0x80, 69, 0]),
                    (secs(1.0), vec![0xB0, 64, 0]),
                ],
                secs(tail),
            ),
            seconds: tail,
            check: Check::SustainHold {
                hold_at: 0.7,
                release_at: 1.8,
            },
        },
        Case {
            name: "all_sound_off",
            font: Font::Sine,
            midi: with_setup(
                &[(0, vec![0x90, 69, 127]), (secs(0.3), vec![0xB0, 120, 0])],
                secs(1.0),
            ),
            seconds: 1.0,
            check: Check::SilentAfter { at: 0.4 },
        },
        Case {
            name: "expression_zero",
            font: Font::Sine,
            midi: with_setup(
                &[(0, vec![0xB0, 11, 0]), (0, vec![0x90, 69, 127])],
                secs(1.0),
            ),
            seconds: 1.0,
            check: Check::Silent,
        },
        Case {
            name: "tempo_change",
            font: Font::Sine,
            midi: tempo_score(),
            seconds: 1.0,
            check: Check::NoteOff { off_at: 0.25 },
        },
        Case {
            name: "chord",
            font: Font::Sine,
            midi: note_score(
                &[(0, 0x90, 60, 100), (0, 0x90, 64, 100), (0, 0x90, 67, 100)],
                tail,
            ),
            seconds: tail,
            check: Check::Audible,
        },
        Case {
            name: "running_status",
            font: Font::Sine,
            midi: running_status_score(),
            seconds: tail,
            check: Check::Audible,
        },
        Case {
            name: "master_volume",
            font: Font::Sine,
            midi: with_setup(
                &[
                    (0, vec![0xF0, 0x7F, 0x7F, 0x04, 0x01, 0x00, 0x00, 0xF7]),
                    (0, vec![0x90, 69, 127]),
                ],
                secs(0.5),
            ),
            seconds: 0.5,
            check: Check::OursSilent,
        },
        Case {
            name: "drum_channel",
            font: Font::Vintage,
            midi: with_channel_setup(9, &[(0, vec![0x99, 71, 110])], secs(0.6)),
            seconds: 0.6,
            check: Check::Audible,
        },
        Case {
            name: "program_change",
            font: Font::Vintage,
            midi: with_channel_setup(
                0,
                &[(0, vec![0xC0, 2]), (0, vec![0x90, 60, 100])],
                secs(0.8),
            ),
            seconds: 0.8,
            check: Check::Audible,
        },
    ]
}

fn note_score(notes: &[(u32, u8, u8, u8)], seconds: f32) -> Vec<u8> {
    let events = notes
        .iter()
        .map(|(tick, status, key, vel)| (*tick, vec![*status, *key, *vel]))
        .collect::<Vec<_>>();
    with_setup(&events, secs(seconds))
}

fn with_setup(events: &[(u32, Vec<u8>)], end_tick: u32) -> Vec<u8> {
    let mut all = vec![
        (0, vec![0xB0, 7, 127]),
        (0, vec![0xB0, 11, 127]),
        (0, vec![0xB0, 10, 64]),
        (0, vec![0xB0, 91, 0]),
        (0, vec![0xB0, 93, 0]),
        (0, vec![0xC0, 0]),
    ];
    all.extend(events.iter().cloned());
    encode_smf(&all, end_tick, None)
}

fn with_channel_setup(channel: u8, events: &[(u32, Vec<u8>)], end_tick: u32) -> Vec<u8> {
    let status = 0xB0 | channel;
    let mut all = vec![
        (0, vec![status, 7, 127]),
        (0, vec![status, 11, 127]),
        (0, vec![status, 10, 64]),
        (0, vec![status, 91, 0]),
        (0, vec![status, 93, 0]),
        (0, vec![0xC0 | channel, 0]),
    ];
    all.extend(events.iter().cloned());
    encode_smf(&all, end_tick, None)
}

fn tempo_score() -> Vec<u8> {
    // 240 bpm: 480 ticks last 0.25 s, so the note-off is at 0.25 s.
    let events = vec![
        (0, vec![0xB0, 7, 127]),
        (0, vec![0xB0, 11, 127]),
        (0, vec![0x90, 69, 127]),
        (480, vec![0x80, 69, 0]),
    ];
    encode_smf(&events, secs(1.0), Some((0, 250_000)))
}

fn running_status_score() -> Vec<u8> {
    let mut track = Vec::new();
    for (cc, value) in [(7, 127), (11, 127), (10, 64), (91, 0), (93, 0)] {
        push_raw(&mut track, &[0x00, 0xB0, cc, value]);
    }
    push_raw(&mut track, &[0x00, 0xC0, 0x00]);
    push_raw(&mut track, &[0x00, 0x90, 60, 100]);
    push_raw(&mut track, &[0x00, 64, 100]);
    let end = secs(2.0);
    push_vlq(&mut track, end);
    push_raw(&mut track, &[0xFF, 0x2F, 0x00]);
    wrap_track(&track)
}

fn encode_smf(events: &[(u32, Vec<u8>)], end_tick: u32, tempo: Option<(u32, u32)>) -> Vec<u8> {
    let mut ordered = events.to_vec();
    ordered.sort_by_key(|event| event.0);
    let mut track = Vec::new();
    let mut last = 0u32;
    if let Some((tick, us)) = tempo {
        push_vlq(&mut track, tick);
        track.push(0xFF);
        track.push(0x51);
        track.push(0x03);
        track.push((us >> 16) as u8);
        track.push((us >> 8) as u8);
        track.push(us as u8);
        last = tick;
    }
    for (tick, message) in &ordered {
        push_vlq(&mut track, tick.saturating_sub(last));
        if message.first() == Some(&0xF0) {
            track.push(0xF0);
            let mut payload = message[1..].to_vec();
            if payload.last() != Some(&0xF7) {
                payload.push(0xF7);
            }
            push_vlq(&mut track, payload.len() as u32);
            track.extend_from_slice(&payload);
        } else {
            track.extend_from_slice(message);
        }
        last = *tick;
    }
    push_vlq(&mut track, end_tick.saturating_sub(last));
    track.extend_from_slice(&[0xFF, 0x2F, 0x00]);
    wrap_track(&track)
}

fn wrap_track(track: &[u8]) -> Vec<u8> {
    let mut file = Vec::new();
    file.extend_from_slice(b"MThd");
    file.extend_from_slice(&6u32.to_be_bytes());
    file.extend_from_slice(&0u16.to_be_bytes());
    file.extend_from_slice(&1u16.to_be_bytes());
    file.extend_from_slice(&480u16.to_be_bytes());
    file.extend_from_slice(b"MTrk");
    file.extend_from_slice(&(track.len() as u32).to_be_bytes());
    file.extend_from_slice(track);
    file
}

fn push_raw(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(bytes);
}

fn push_vlq(out: &mut Vec<u8>, value: u32) {
    let mut buffer = [0u8; 4];
    let mut index = 3;
    buffer[index] = (value & 0x7f) as u8;
    let mut rest = value >> 7;
    while rest > 0 {
        index -= 1;
        buffer[index] = (rest & 0x7f) as u8 | 0x80;
        rest >>= 7;
    }
    out.extend_from_slice(&buffer[index..]);
}

fn secs(seconds: f32) -> u32 {
    (seconds * 2.0 * 480.0).round() as u32
}

fn render_fluidsynth(bin: &str, font: &PathBuf, midi: &PathBuf, output: &PathBuf) {
    let status = Command::new(bin)
        .args([
            "-q",
            "-ni",
            "-R",
            "0",
            "-C",
            "0",
            "-g",
            "0.5",
            "-r",
            "44100",
            "-T",
            "wav",
            "-O",
            "float",
            "-o",
            "synth.reverb.active=0",
            "-o",
            "synth.chorus.active=0",
            "-o",
            "player.timing-source=sample",
            "-F",
        ])
        .arg(output)
        .arg(font)
        .arg(midi)
        .status()
        .unwrap_or_else(|err| panic!("failed to run fluidsynth: {err}"));
    assert!(status.success(), "fluidsynth failed for {}", midi.display());
}

fn render_ours(font: &[u8], midi: &[u8], seconds: f32) -> Vec<f32> {
    let mut synth = Synth::new(Settings {
        sample_rate: RATE as f32,
        gain: GAIN,
        interpolation: Interpolation::Point4,
        reverb: false,
        chorus: false,
        limiter: false,
        ..Settings::default()
    });
    synth.load_soundfont(font).unwrap();
    synth.load_midi(midi).unwrap();
    let frames = (seconds * RATE as f32).round() as usize;
    let mut audio = vec![0.0; frames * 2];
    synth.render(&mut audio);
    audio
}

fn compare(name: &str, ours: &[f32], fluid: &[f32], check: &Check) -> String {
    let frames = ours.len().min(fluid.len()) / 2;
    let corr = correlation(&ours[..frames * 2], &fluid[..frames * 2]);
    let (our_hz, fluid_hz) = match check {
        Check::Pitch { at, .. } => (dominant_hz(ours, *at), dominant_hz(fluid, *at)),
        _ => (0.0, 0.0),
    };
    format!(
        "{name}: frames ours {} fluid {} rms {:.4}/{:.4} corr {corr:.3} pitch {our_hz:.2}/{fluid_hz:.2}",
        ours.len() / 2,
        fluid.len() / 2,
        rms(ours),
        rms(fluid),
    )
}

fn report_failure(name: &str, ours: &[f32], fluid: &[f32], check: &Check) -> Option<String> {
    let frames = ours.len().min(fluid.len()) / 2;
    if frames == 0 {
        return Some(format!("{name}: empty render"));
    }
    match check {
        Check::Pitch { hz, at } => {
            let ours_hz = dominant_hz(ours, *at);
            let fluid_hz = dominant_hz(fluid, *at);
            let mut problems = Vec::new();
            if cents(ours_hz, *hz).abs() > 8.0 {
                problems.push(format!("ours {ours_hz:.2} Hz is far from {hz:.2}"));
            }
            if cents(fluid_hz, *hz).abs() > 8.0 {
                problems.push(format!("fluidsynth {fluid_hz:.2} Hz is far from {hz:.2}"));
            }
            if cents(ours_hz, fluid_hz).abs() > 8.0 {
                problems.push(format!(
                    "pitch split ours {ours_hz:.2} fluidsynth {fluid_hz:.2}"
                ));
            }
            let level =
                window_rms(ours, *at, at + 0.5) / window_rms(fluid, *at, at + 0.5).max(1.0e-8);
            if !(0.75..1.35).contains(&level) {
                problems.push(format!("level ratio {level:.3}"));
            }
            let window = correlation_at(ours, fluid, *at, 0.2);
            if window < 0.9 {
                problems.push(format!("correlation {window:.3}"));
            }
            if problems.is_empty() {
                None
            } else {
                Some(format!("{name}: {}", problems.join("; ")))
            }
        }
        Check::LeftOnly => {
            let our_l = channel_rms(ours, 0);
            let our_r = channel_rms(ours, 1);
            let fluid_l = channel_rms(fluid, 0);
            let fluid_r = channel_rms(fluid, 1);
            if our_r > our_l * 0.08 || fluid_r > fluid_l * 0.08 {
                Some(format!(
                    "{name}: pan leak ours {our_l:.4}/{our_r:.4} fluidsynth {fluid_l:.4}/{fluid_r:.4}"
                ))
            } else {
                None
            }
        }
        Check::Silent => {
            if rms(ours) > 1.0e-3 || rms(fluid) > 1.0e-3 {
                Some(format!(
                    "{name}: not silent ours {:.6} fluidsynth {:.6}",
                    rms(ours),
                    rms(fluid)
                ))
            } else {
                None
            }
        }
        Check::OursSilent => {
            if rms(ours) > 1.0e-3 {
                Some(format!("{name}: ours stayed audible {:.6}", rms(ours)))
            } else {
                None
            }
        }
        Check::SilentAfter { at } => {
            let ours_tail = window_rms(ours, *at, *at + 0.4);
            let fluid_tail = window_rms(fluid, *at, *at + 0.4);
            if ours_tail > 1.0e-3 || fluid_tail > 1.0e-3 {
                Some(format!(
                    "{name}: tail ours {ours_tail:.6} fluidsynth {fluid_tail:.6}"
                ))
            } else {
                None
            }
        }
        Check::Audible => {
            if rms(ours) < 1.0e-4 || rms(fluid) < 1.0e-4 {
                Some(format!(
                    "{name}: silent ours {:.6} fluidsynth {:.6}",
                    rms(ours),
                    rms(fluid)
                ))
            } else if correlation_at(ours, fluid, 0.05, 0.35) < 0.4 {
                Some(format!(
                    "{name}: correlation {:.3}",
                    correlation_at(ours, fluid, 0.05, 0.35)
                ))
            } else {
                None
            }
        }
        Check::NoteOff { off_at } => {
            let off_at = *off_at;
            let before = window_rms(ours, off_at - 0.05, off_at);
            let after = window_rms(ours, off_at + 0.02, off_at + 0.08);
            let fluid_before = window_rms(fluid, off_at - 0.05, off_at);
            let fluid_after = window_rms(fluid, off_at + 0.02, off_at + 0.08);
            if after > before * 0.85 || fluid_after > fluid_before * 0.85 {
                Some(format!(
                    "{name}: note-off did not drop ours {before:.4}->{after:.4} fluidsynth {fluid_before:.4}->{fluid_after:.4}"
                ))
            } else {
                None
            }
        }
        Check::SustainHold {
            hold_at,
            release_at,
        } => {
            let hold = window_rms(ours, *hold_at, hold_at + 0.1);
            let release = window_rms(ours, *release_at, release_at + 0.15);
            let fluid_hold = window_rms(fluid, *hold_at, hold_at + 0.1);
            let fluid_release = window_rms(fluid, *release_at, release_at + 0.15);
            if hold < 0.01
                || fluid_hold < 0.01
                || release > hold * 0.5
                || fluid_release > fluid_hold * 0.5
            {
                Some(format!(
                    "{name}: sustain ours hold {hold:.4} release {release:.4} fluidsynth hold {fluid_hold:.4} release {fluid_release:.4}"
                ))
            } else {
                None
            }
        }
    }
}

fn cents(hz: f32, reference: f32) -> f32 {
    if hz <= 1.0 || reference <= 1.0 {
        return 1.0e6;
    }
    1200.0 * (hz / reference).log2()
}

fn dominant_hz(interleaved: &[f32], at: f32) -> f32 {
    let start = (at * RATE as f32) as usize;
    let end = (start + RATE as usize / 4).min(interleaved.len() / 2);
    if end <= start + 64 {
        return 0.0;
    }
    let mut best_hz = 0.0;
    let mut best = 0.0;
    let mut hz = 80.0;
    while hz < 2000.0 {
        let power = goertzel(interleaved, start, end, hz);
        if power > best {
            best = power;
            best_hz = hz;
        }
        hz += 1.0;
    }
    best_hz
}

fn goertzel(interleaved: &[f32], start: usize, end: usize, frequency: f32) -> f32 {
    let step = std::f32::consts::TAU * frequency / RATE as f32;
    let mut real = 0.0f32;
    let mut imag = 0.0f32;
    for (index, frame) in (start..end).enumerate() {
        let sample = interleaved[frame * 2];
        let angle = step * index as f32;
        real += sample * angle.cos();
        imag -= sample * angle.sin();
    }
    real.hypot(imag)
}

fn correlation(ours: &[f32], fluid: &[f32]) -> f32 {
    correlation_at(ours, fluid, 0.0, 0.5)
}

fn correlation_at(ours: &[f32], fluid: &[f32], start: f32, seconds: f32) -> f32 {
    let first = ((start.max(0.0) * RATE as f32) as usize).saturating_mul(2);
    let count = ((seconds.max(0.0) * RATE as f32) as usize).saturating_mul(2);
    let ours = ours.get(first..).unwrap_or(&[]);
    let fluid = fluid.get(first..).unwrap_or(&[]);
    let frames = (ours.len().min(fluid.len()) / 2).min(count / 2);
    if frames < 16 {
        return 0.0;
    }
    let mut best = 0.0f32;
    for lag in 0..256 {
        if frames <= lag + 8 {
            break;
        }
        let mut dot = 0.0f64;
        let mut left = 0.0f64;
        let mut right = 0.0f64;
        for frame in 0..frames - lag {
            let a = f64::from(ours[frame * 2]);
            let b = f64::from(fluid[(frame + lag) * 2]);
            dot += a * b;
            left += a * a;
            right += b * b;
        }
        let corr = dot / (left.sqrt() * right.sqrt()).max(1.0e-12);
        best = best.max(corr as f32);
    }
    best
}

fn rms(interleaved: &[f32]) -> f32 {
    if interleaved.is_empty() {
        return 0.0;
    }
    let sum: f32 = interleaved.iter().map(|sample| sample * sample).sum();
    (sum / (interleaved.len() as f32)).sqrt()
}

fn channel_rms(interleaved: &[f32], channel: usize) -> f32 {
    let mut sum = 0.0f32;
    let mut count = 0usize;
    for (index, sample) in interleaved.iter().enumerate() {
        if index % 2 == channel {
            sum += sample * sample;
            count += 1;
        }
    }
    (sum / count.max(1) as f32).sqrt()
}

fn window_rms(interleaved: &[f32], start: f32, end: f32) -> f32 {
    let first = ((start.max(0.0) * RATE as f32) as usize).saturating_mul(2);
    let last = ((end.max(0.0) * RATE as f32) as usize).saturating_mul(2);
    if last <= first || first >= interleaved.len() {
        return 0.0;
    }
    rms(&interleaved[first..last.min(interleaved.len())])
}

fn write_f32_wav(path: &PathBuf, interleaved: &[f32], rate: u32) {
    let mut body = Vec::new();
    body.extend_from_slice(b"RIFF");
    body.extend_from_slice(&((36 + interleaved.len() * 4) as u32).to_le_bytes());
    body.extend_from_slice(b"WAVEfmt ");
    body.extend_from_slice(&16u32.to_le_bytes());
    body.extend_from_slice(&3u16.to_le_bytes());
    body.extend_from_slice(&2u16.to_le_bytes());
    body.extend_from_slice(&rate.to_le_bytes());
    body.extend_from_slice(&(rate * 8).to_le_bytes());
    body.extend_from_slice(&8u16.to_le_bytes());
    body.extend_from_slice(&32u16.to_le_bytes());
    body.extend_from_slice(b"data");
    body.extend_from_slice(&((interleaved.len() * 4) as u32).to_le_bytes());
    for sample in interleaved {
        body.extend_from_slice(&sample.to_le_bytes());
    }
    fs::write(path, body).unwrap();
}

fn read_wav(path: &PathBuf) -> (u32, Vec<f32>) {
    let data = fs::read(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    assert!(
        data.len() > 44 && &data[0..4] == b"RIFF",
        "{}",
        path.display()
    );
    let mut offset = 12;
    let mut rate = 0u32;
    let mut channels = 0u16;
    let mut format = 0u16;
    let mut bits = 0u16;
    let mut pcm = None;
    while offset + 8 <= data.len() {
        let id = &data[offset..offset + 4];
        let size = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let start = offset + 8;
        let end = start + size;
        if end > data.len() {
            break;
        }
        if id == b"fmt " && size >= 16 {
            format = u16::from_le_bytes(data[start..start + 2].try_into().unwrap());
            channels = u16::from_le_bytes(data[start + 2..start + 4].try_into().unwrap());
            rate = u32::from_le_bytes(data[start + 4..start + 8].try_into().unwrap());
            bits = u16::from_le_bytes(data[start + 14..start + 16].try_into().unwrap());
        } else if id == b"data" {
            pcm = Some(&data[start..end]);
        }
        offset = end + (size & 1);
    }
    let pcm = pcm.unwrap_or_else(|| panic!("no data chunk in {}", path.display()));
    assert_eq!(channels, 2, "{}", path.display());
    let samples = if format == 3 && bits == 32 {
        pcm.as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect()
    } else if format == 1 && bits == 16 {
        pcm.as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| i16::from_le_bytes(*chunk) as f32 / 32_768.0)
            .collect()
    } else {
        panic!(
            "unsupported wav format {format} bits {bits} in {}",
            path.display()
        );
    };
    (rate, samples)
}

fn which(name: &str) -> String {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    panic!("{name} is not on PATH");
}

fn env_manifest() -> String {
    env!("CARGO_MANIFEST_DIR").to_string()
}
