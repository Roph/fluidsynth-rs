//! Render MIDI with a SoundFont to 16-bit stereo WAV files.
//!
//! One file:
//!
//! ```text
//! cargo run --release --example render_midi -- font.sf2 song.mid out.wav
//! ```
//!
//! A directory of `.mid` files. The SoundFont is loaded once.
//!
//! ```text
//! cargo run --release --example render_midi -- font.sf2 midis/ wavs/
//! ```
//!
//! Rendering continues through the release of the last notes, and stops
//! eight seconds after the last MIDI event if voices are still active.

use std::env;
use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fluidsynth_rs::{Settings, Synth};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let (Some(font_path), Some(source), Some(output)) = (args.next(), args.next(), args.next())
    else {
        usage();
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        usage();
        return ExitCode::from(2);
    }

    let source_path = PathBuf::from(&source);
    let output_path = PathBuf::from(&output);
    let result = if source_path.is_dir() {
        render_dir(&font_path, &source_path, &output_path)
    } else {
        render_one(&font_path, &source_path, &output_path).map(|report| vec![report])
    };
    match result {
        Ok(reports) => {
            for report in reports {
                println!("{report}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn usage() {
    eprintln!(
        "usage: cargo run --example render_midi -- <soundfont.sf2> <song.mid> <out.wav>\n       cargo run --example render_midi -- <soundfont.sf2> <midi-dir> <wav-dir>"
    );
}

fn render_dir(font_path: &str, midi_dir: &Path, wav_dir: &Path) -> Result<Vec<String>, String> {
    let mut midis = Vec::new();
    collect_midis(midi_dir, &mut midis)
        .map_err(|err| format!("could not read {}: {err}", midi_dir.display()))?;
    midis.sort();
    if midis.is_empty() {
        return Err(format!("no .mid files in {}", midi_dir.display()));
    }
    fs::create_dir_all(wav_dir)
        .map_err(|err| format!("could not create {}: {err}", wav_dir.display()))?;

    let mut synth = load_synth(font_path)?;
    let mut reports = Vec::with_capacity(midis.len());
    for midi_path in &midis {
        synth.restart();
        let relative = midi_path.strip_prefix(midi_dir).unwrap_or(midi_path);
        let mut wav_path = wav_dir.join(relative);
        wav_path.set_extension("wav");
        if let Some(parent) = wav_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
        }
        match render_loaded(&mut synth, midi_path, &wav_path) {
            Ok(report) => reports.push(report),
            Err(err) => {
                eprintln!("{err}");
                let _ = fs::remove_file(&wav_path);
                synth.restart();
            }
        }
    }
    Ok(reports)
}

fn render_one(font_path: &str, midi_path: &Path, wav_path: &Path) -> Result<String, String> {
    if let Some(parent) = wav_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("could not create {}: {err}", parent.display()))?;
        }
    }
    let mut synth = load_synth(font_path)?;
    render_loaded(&mut synth, midi_path, wav_path)
}

fn load_synth(font_path: &str) -> Result<Synth, String> {
    let mut synth = Synth::new(Settings::default());
    let id = synth
        .load_soundfont_file(font_path)
        .map_err(|err| format!("could not load {font_path}: {err}"))?;
    let font = synth
        .soundfont(id)
        .ok_or_else(|| format!("could not load {font_path}: font id disappeared"))?;
    println!(
        "loaded {font_path} ({}) with {} presets",
        font.name(),
        font.preset_count()
    );
    Ok(synth)
}

fn render_loaded(synth: &mut Synth, midi_path: &Path, wav_path: &Path) -> Result<String, String> {
    let midi = fs::read(midi_path)
        .map_err(|err| format!("could not read {}: {err}", midi_path.display()))?;
    let messages = synth
        .load_midi(&midi)
        .map_err(|err| format!("could not load {}: {err}", midi_path.display()))?;
    let end = synth.scheduled_until().unwrap_or(0);
    let rate = synth.sample_rate();
    let max_tail = (rate * 8.0) as u64;

    let mut file = File::create(wav_path)
        .map_err(|err| format!("could not create {}: {err}", wav_path.display()))?;
    write_header(&mut file, 0, rate as u32)
        .map_err(|err| format!("could not write {}: {err}", wav_path.display()))?;

    let mut block = vec![0.0f32; 1024 * 2];
    let mut frames = 0u64;
    let mut peak_voices = 0usize;
    let mut next_report = rate as u64 * 10;
    loop {
        if frames > end && synth.active_voices() == 0 {
            break;
        }
        if frames > end.saturating_add(max_tail) {
            break;
        }
        synth.render(&mut block);
        let active = synth.active_voices();
        peak_voices = peak_voices.max(active);
        write_frames(&mut file, &block)
            .map_err(|err| format!("could not write {}: {err}", wav_path.display()))?;
        frames += (block.len() / 2) as u64;
        if frames >= next_report {
            eprintln!(
                "  {}: {:.0}s, {active} voices, peak {peak_voices}",
                midi_path.display(),
                frames as f32 / rate
            );
            next_report += rate as u64 * 10;
        }
    }

    let data_bytes = frames
        .saturating_mul(4)
        .try_into()
        .map_err(|_| format!("{} is too long for a WAV file", wav_path.display()))?;
    file.seek(SeekFrom::Start(0))
        .and_then(|_| write_header(&mut file, data_bytes, rate as u32))
        .map_err(|err| format!("could not finish {}: {err}", wav_path.display()))?;

    Ok(format!(
        "wrote {} ({:.1}s, {messages} MIDI events, peak {peak_voices} voices)",
        wav_path.display(),
        frames as f32 / rate
    ))
}

fn collect_midis(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_midis(&path, out)?;
            continue;
        }
        let is_midi = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mid") || ext.eq_ignore_ascii_case("midi"));
        if is_midi {
            out.push(path);
        }
    }
    Ok(())
}

fn write_header(file: &mut File, data_bytes: u32, sample_rate: u32) -> io::Result<()> {
    file.write_all(b"RIFF")?;
    file.write_all(&(36u32.saturating_add(data_bytes)).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16u32.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&2u16.to_le_bytes())?;
    file.write_all(&sample_rate.to_le_bytes())?;
    file.write_all(&(sample_rate.saturating_mul(4)).to_le_bytes())?;
    file.write_all(&4u16.to_le_bytes())?;
    file.write_all(&16u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&data_bytes.to_le_bytes())?;
    Ok(())
}

fn write_frames(file: &mut File, interleaved: &[f32]) -> io::Result<()> {
    let mut bytes = Vec::with_capacity(interleaved.len() * 2);
    for sample in interleaved {
        let scaled = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        bytes.extend_from_slice(&scaled.to_le_bytes());
    }
    file.write_all(&bytes)
}
