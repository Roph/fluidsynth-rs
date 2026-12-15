//! Render a short chord to a 16-bit stereo WAV file.
//!
//! ```text
//! cargo run --example render_chord
//! cargo run --example render_chord -- path/to/font.sf2 out.wav
//! cargo run --example render_chord -- --verbose
//! ```
//!
//! With no SoundFont argument the example uses the built-in sine preset.
//! With a SoundFont it plays C4, E4, and G4 on program 0, bank 0.
//! Progress output stays off unless `--verbose` is passed: hosts built with
//! `windows_subsystem = "windows"` must never see stdout/stderr writes
//! (GOALS 2.1/6.6, asserted by `tests/windows_target.rs`).

use std::env;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use fluidsynth_rs::{builtin_sine_font, Settings, Synth};

fn main() {
    // GOALS 2.1/6.6: this example models a GUI-subsystem host and must stay
    // silent on stdout/stderr by default; --verbose opts in.
    let all: Vec<String> = env::args().skip(1).collect();
    let verbose = all.iter().any(|arg| arg == "--verbose");
    let mut args = all.into_iter().filter(|arg| arg != "--verbose");
    let soundfont = args.next();
    let output = args.next().unwrap_or_else(|| "out.wav".to_string());

    let mut synth = Synth::new(Settings {
        gain: 0.4,
        ..Settings::default()
    });
    match soundfont.as_deref() {
        Some(path) => {
            let id = synth
                .load_soundfont_file(path)
                .unwrap_or_else(|err| panic!("could not load {path}: {err}"));
            if verbose {
                let font = synth.soundfont(id).expect("loaded font");
                println!(
                    "loaded {path} ({}) with {} presets",
                    font.name(),
                    font.preset_count()
                );
            }
        }
        None => {
            synth
                .load_soundfont(&builtin_sine_font())
                .expect("built-in font");
            if verbose {
                println!("using the built-in sine SoundFont");
            }
        }
    }

    for key in [60, 64, 67] {
        synth.note_on(0, key, 100).expect("note on");
    }
    let rate = synth.sample_rate() as usize;
    let mut audio = vec![0.0; rate * 2 * 2];
    synth.render(&mut audio[..rate * 2]);
    for key in [60, 64, 67] {
        synth.note_off(0, key).expect("note off");
    }
    synth.render(&mut audio[rate * 2..]);

    let peak = audio
        .iter()
        .map(|sample| sample.abs())
        .fold(0.0f32, f32::max);
    write_wav(Path::new(&output), &audio, synth.sample_rate() as u32).expect("write wav");
    if verbose {
        println!(
            "wrote {output} ({:.1}s, peak {peak:.3}, {} voices still active)",
            audio.len() as f32 / 2.0 / synth.sample_rate(),
            synth.active_voices()
        );
    }
}

fn write_wav(path: &Path, interleaved: &[f32], sample_rate: u32) -> io::Result<()> {
    let mut file = File::create(path)?;
    let data_bytes = interleaved.len() * 2;
    let riff_size = 36 + data_bytes;
    file.write_all(b"RIFF")?;
    file.write_all(&(riff_size as u32).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&2u16.to_le_bytes())?;
    file.write_all(&sample_rate.to_le_bytes())?;
    file.write_all(&(sample_rate * 4).to_le_bytes())?;
    file.write_all(&4u16.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&(data_bytes as u32).to_le_bytes())?;
    for sample in interleaved {
        let scaled = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        file.write_all(&scaled.to_le_bytes())?;
    }
    Ok(())
}
