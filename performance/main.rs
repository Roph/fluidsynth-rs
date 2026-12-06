//! Measure SoundFont decode time and stereo render time.
//!
//! ```text
//! cargo run --release --bin performance -- font.sf2 song.mid
//! cargo run --release --bin performance -- font.sf2 midis/
//! cargo run --release --bin performance -- --builtin --seconds 2
//! ```
//!
//! `read` is the file load. `decode` is [`Synth::load_soundfont`] (the parser,
//! PCM conversion, and SF3 Vorbis decode). `schedule` is [`Synth::load_midi`].
//! `render` is the [`Synth::render`] loop. Audio is discarded, so the render
//! time is the synthesizer rather than a WAV write.
//!
//! The realtime factor is audio duration divided by wall time. The core
//! percentage is the inverse of that factor.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use fluidsynth_rs::{builtin_sine_font, Interpolation, Settings, Synth};

const USAGE: &str = "\
Measure SoundFont decode time and stereo render time.

Usage:
  cargo run --release --bin performance -- <soundfont> [midi-file-or-dir]
  cargo run --release --bin performance -- --builtin [--seconds N]

The SoundFont is read and decoded once. Each MIDI file is scheduled and
rendered until the last event plus a release tail. Samples are discarded,
so the render time does not include writing audio to disk.

With no MIDI path, channel 0 holds C4, E4, and G4 for --seconds, then releases.

  --block <frames>        Frames per Synth::render call (default 64)
  --tail <seconds>        Extra render after the last event (default 8)
  --seconds <seconds>     Chord length when no MIDI is given (default 10)
  --max-audio <seconds>   Stop each render after this much audio
  --polyphony <voices>    Voice limit (default 256)
  --sample-rate <hz>      Output rate (default 44100)
  --interpolation <mode>  none, linear, point4, or sinc7 (default point4)
  --no-reverb             Disable reverb
  --no-chorus             Disable chorus
  --no-limiter            Disable the output limiter
  --repeat <n>            Render each song this many times (default 1)
  --builtin               Use the built-in sine SoundFont
  --help                  Show this help

realtime is audio duration / wall time. The core figure is 100 / realtime,
the share of one core that pace would use.
";

struct Options {
    font: Option<PathBuf>,
    midi: Option<PathBuf>,
    block_frames: usize,
    tail_secs: f64,
    hold_secs: f64,
    max_audio_secs: Option<f64>,
    polyphony: usize,
    sample_rate: f32,
    interpolation: Interpolation,
    reverb: bool,
    chorus: bool,
    limiter: bool,
    repeat: usize,
}

enum ArgError {
    Help,
    Message(String),
}

struct RenderStats {
    wall: Duration,
    frames: u64,
    peak_voices: usize,
    sink: u32,
    capped: bool,
}

struct Totals {
    files: usize,
    failed: usize,
    frames: u64,
    wall: Duration,
}

fn main() -> ExitCode {
    match parse_args() {
        Ok(options) => match run(&options) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{err}");
                ExitCode::FAILURE
            }
        },
        Err(ArgError::Help) => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(ArgError::Message(message)) => {
            eprintln!("{message}\n");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run(options: &Options) -> Result<(), String> {
    if cfg!(debug_assertions) {
        eprintln!(
            "warning: unoptimized build; timings are not representative. Use cargo run --release --bin performance"
        );
    }
    emit(&format!(
        "{:<12} {} Hz, {} voices, {}, reverb {}, chorus {}, limiter {}, block {}, tail {}",
        "settings",
        fmt_hz(options.sample_rate),
        options.polyphony,
        interpolation_name(options.interpolation),
        on_off(options.reverb),
        on_off(options.chorus),
        on_off(options.limiter),
        options.block_frames,
        fmt_seconds(options.tail_secs),
    ));
    if let Some(limit) = options.max_audio_secs {
        emit(&format!("{:<12} max audio {}", "limit", fmt_seconds(limit)));
    }

    let mut synth = Synth::new(Settings {
        sample_rate: options.sample_rate,
        polyphony: options.polyphony,
        interpolation: options.interpolation,
        reverb: options.reverb,
        chorus: options.chorus,
        limiter: options.limiter,
        ..Settings::default()
    });
    load_font(&mut synth, options)?;

    let mut block = vec![0.0f32; options.block_frames * 2];
    let mut totals = Totals {
        files: 0,
        failed: 0,
        frames: 0,
        wall: Duration::ZERO,
    };

    match &options.midi {
        Some(path) if path.is_dir() => {
            let mut midis = Vec::new();
            collect_midis(path, &mut midis)
                .map_err(|err| format!("could not read {}: {err}", path.display()))?;
            midis.sort();
            if midis.is_empty() {
                return Err(format!("no .mid files in {}", path.display()));
            }
            for midi_path in &midis {
                emit("");
                match measure_midi(&mut synth, &mut block, options, midi_path, &mut totals) {
                    Ok(()) => {}
                    Err(err) => {
                        eprintln!("{err}");
                        totals.failed += 1;
                        synth.restart();
                    }
                }
            }
            emit("");
            print_totals(&totals, options.sample_rate, options.repeat);
        }
        Some(path) => {
            emit("");
            measure_midi(&mut synth, &mut block, options, path, &mut totals)?;
        }
        None => {
            emit("");
            emit(&format!("{:<12} {}", "midi", "held chord C4 E4 G4"));
            let mut runs = Vec::with_capacity(options.repeat);
            for run in 1..=options.repeat {
                print_run_heading(run, options.repeat);
                synth.restart();
                let stats = render_chord(&mut synth, &mut block, options, "chord")?;
                print_render(&stats, options.sample_rate);
                runs.push(stats);
            }
            print_run_summary(&runs, options.sample_rate);
        }
    }
    Ok(())
}

fn load_font(synth: &mut Synth, options: &Options) -> Result<(), String> {
    match &options.font {
        Some(path) => {
            eprintln!("reading {}", path.display());
            let started = Instant::now();
            let bytes = fs::read(path)
                .map_err(|err| format!("could not read {}: {err}", path.display()))?;
            let read = started.elapsed();
            eprintln!("decoding {}", path.display());
            let started = Instant::now();
            let id = synth
                .load_soundfont(&bytes)
                .map_err(|err| format!("could not decode {}: {err}", path.display()))?;
            let decode = started.elapsed();
            let size = bytes.len() as u64;
            drop(bytes);
            let (name, presets) = font_label(synth, id);
            emit("");
            emit(&format!("{:<12} {}", "soundfont", path.display()));
            emit(&format!(
                "  {:<10} {}   {}   {}",
                "read",
                fmt_elapsed(read),
                fmt_bytes(size),
                fmt_rate(size, read),
            ));
            emit(&format!(
                "  {:<10} {}   {} input   {}",
                "decode",
                fmt_elapsed(decode),
                fmt_bytes(size),
                fmt_rate(size, decode),
            ));
            emit(&format!(
                "  {:<10} {name}, {}",
                "bank",
                count_label(presets, "preset", "presets"),
            ));
        }
        None => {
            let started = Instant::now();
            let bytes = builtin_sine_font();
            let encode = started.elapsed();
            let started = Instant::now();
            let id = synth
                .load_soundfont(&bytes)
                .map_err(|err| format!("could not decode the built-in SoundFont: {err}"))?;
            let decode = started.elapsed();
            let size = bytes.len() as u64;
            let (name, presets) = font_label(synth, id);
            emit("");
            emit(&format!("{:<12} {}", "soundfont", "built-in sine"));
            emit(&format!(
                "  {:<10} {}   {}",
                "encode",
                fmt_elapsed(encode),
                fmt_bytes(size),
            ));
            emit(&format!(
                "  {:<10} {}   {} input   {}",
                "decode",
                fmt_elapsed(decode),
                fmt_bytes(size),
                fmt_rate(size, decode),
            ));
            emit(&format!(
                "  {:<10} {name}, {}",
                "bank",
                count_label(presets, "preset", "presets"),
            ));
        }
    }
    Ok(())
}

fn measure_midi(
    synth: &mut Synth,
    block: &mut [f32],
    options: &Options,
    midi_path: &Path,
    totals: &mut Totals,
) -> Result<(), String> {
    eprintln!("reading {}", midi_path.display());
    let started = Instant::now();
    let bytes = fs::read(midi_path)
        .map_err(|err| format!("could not read {}: {err}", midi_path.display()))?;
    let read = started.elapsed();
    let size = bytes.len() as u64;
    emit(&format!("{:<12} {}", "midi", midi_path.display()));
    emit(&format!(
        "  {:<10} {}   {}",
        "read",
        fmt_elapsed(read),
        fmt_bytes(size),
    ));

    let mut runs = Vec::with_capacity(options.repeat);
    let mut file_frames = 0u64;
    let mut file_wall = Duration::ZERO;
    for run in 1..=options.repeat {
        print_run_heading(run, options.repeat);
        synth.restart();
        let started = Instant::now();
        let events = synth
            .load_midi(&bytes)
            .map_err(|err| format!("could not schedule {}: {err}", midi_path.display()))?;
        let schedule = started.elapsed();
        emit(&format!(
            "  {:<10} {}   {events} events",
            "schedule",
            fmt_elapsed(schedule),
        ));
        eprintln!("rendering {}", midi_path.display());
        let stats = render_scheduled(synth, block, options, &midi_path.display().to_string());
        print_render(&stats, options.sample_rate);
        file_frames += stats.frames;
        file_wall += stats.wall;
        runs.push(stats);
    }
    totals.files += 1;
    totals.frames += file_frames;
    totals.wall += file_wall;
    print_run_summary(&runs, options.sample_rate);
    Ok(())
}

fn render_scheduled(
    synth: &mut Synth,
    block: &mut [f32],
    options: &Options,
    label: &str,
) -> RenderStats {
    let rate = synth.sample_rate();
    let origin = synth.sample_clock();
    let end = synth.scheduled_until().unwrap_or(origin);
    let tail = frames_for(rate, options.tail_secs);
    let limit = options
        .max_audio_secs
        .map(|seconds| frames_for(rate, seconds).max(1));
    let started = Instant::now();
    let mut rendered = 0u64;
    let mut peak = 0usize;
    let mut sink = 0u32;
    let mut next_report = (rate as u64).saturating_mul(10);
    let mut capped = false;
    loop {
        let played = origin + rendered;
        if played > end && synth.active_voices() == 0 {
            break;
        }
        if played > end.saturating_add(tail) {
            break;
        }
        if let Some(limit) = limit {
            if rendered >= limit {
                capped = true;
                break;
            }
        }
        let room = limit.map(|limit| limit - rendered).unwrap_or(u64::MAX);
        let frames = take_frames(options.block_frames, room);
        let voices = pump(synth, block, frames, &mut peak, &mut sink);
        rendered += frames as u64;
        report_progress(
            label,
            rendered,
            rate,
            started,
            voices,
            peak,
            &mut next_report,
        );
    }
    RenderStats {
        wall: started.elapsed(),
        frames: rendered,
        peak_voices: peak,
        sink,
        capped,
    }
}

fn render_chord(
    synth: &mut Synth,
    block: &mut [f32],
    options: &Options,
    label: &str,
) -> Result<RenderStats, String> {
    let rate = synth.sample_rate();
    let hold = frames_for(rate, options.hold_secs).max(1);
    let tail = frames_for(rate, options.tail_secs);
    let limit = options
        .max_audio_secs
        .map(|seconds| frames_for(rate, seconds).max(1));
    let started = Instant::now();
    let mut rendered = 0u64;
    let mut peak = 0usize;
    let mut sink = 0u32;
    let mut next_report = (rate as u64).saturating_mul(10);
    let mut capped = false;

    for key in [60u8, 64, 67] {
        synth
            .note_on(0, key, 100)
            .map_err(|err| format!("could not start the chord: {err}"))?;
    }
    while rendered < hold {
        if let Some(limit) = limit {
            if rendered >= limit {
                capped = true;
                break;
            }
        }
        let room = hold - rendered;
        let room = match limit {
            Some(limit) => room.min(limit - rendered),
            None => room,
        };
        let frames = take_frames(options.block_frames, room);
        let voices = pump(synth, block, frames, &mut peak, &mut sink);
        rendered += frames as u64;
        report_progress(
            label,
            rendered,
            rate,
            started,
            voices,
            peak,
            &mut next_report,
        );
    }
    if !capped {
        for key in [60u8, 64, 67] {
            synth
                .note_off(0, key)
                .map_err(|err| format!("could not release the chord: {err}"))?;
        }
        let release_end = rendered.saturating_add(tail);
        while synth.active_voices() > 0 && rendered < release_end {
            if let Some(limit) = limit {
                if rendered >= limit {
                    capped = true;
                    break;
                }
            }
            let mut room = release_end - rendered;
            if let Some(limit) = limit {
                room = room.min(limit - rendered);
            }
            let frames = take_frames(options.block_frames, room);
            let voices = pump(synth, block, frames, &mut peak, &mut sink);
            rendered += frames as u64;
            report_progress(
                label,
                rendered,
                rate,
                started,
                voices,
                peak,
                &mut next_report,
            );
        }
    }
    Ok(RenderStats {
        wall: started.elapsed(),
        frames: rendered,
        peak_voices: peak,
        sink,
        capped,
    })
}

fn pump(
    synth: &mut Synth,
    block: &mut [f32],
    frames: usize,
    peak: &mut usize,
    sink: &mut u32,
) -> usize {
    let samples = frames * 2;
    let dest = &mut block[..samples];
    synth.render(dest);
    *sink = sink.wrapping_add(dest[0].to_bits());
    *sink = sink.wrapping_add(dest[samples / 2].to_bits());
    *sink = sink.wrapping_add(dest[samples - 1].to_bits());
    std::hint::black_box(dest);
    let voices = synth.active_voices();
    *peak = (*peak).max(voices);
    voices
}

fn report_progress(
    label: &str,
    rendered: u64,
    rate: f32,
    started: Instant,
    voices: usize,
    peak: usize,
    next_report: &mut u64,
) {
    if rendered < *next_report {
        return;
    }
    let audio = rendered as f64 / f64::from(rate);
    let wall = started.elapsed().as_secs_f64();
    let factor = if wall == 0.0 { 0.0 } else { audio / wall };
    eprintln!(
        "  {label}: {:.0}s audio in {wall:.1}s ({factor:.1}×), {voices} voices, peak {peak}",
        audio
    );
    *next_report = rendered.saturating_add((rate as u64).saturating_mul(10));
}

fn print_render(stats: &RenderStats, rate: f32) {
    let audio = stats.frames as f64 / f64::from(rate);
    let mut text = fmt_pace(audio, stats.wall);
    if stats.capped {
        text.push_str(" (stopped at --max-audio)");
    }
    emit(&format!("  {:<10} {text}", "render"));
    emit(&format!(
        "  {:<10} {} frames, peak {} voices, mix {:#010x}",
        "", stats.frames, stats.peak_voices, stats.sink,
    ));
}

fn print_run_heading(run: usize, repeat: usize) {
    if repeat > 1 {
        emit(&format!("  run {run}"));
    }
}

fn print_run_summary(runs: &[RenderStats], rate: f32) {
    if runs.len() < 2 {
        return;
    }
    let mut factors: Vec<f64> = runs.iter().map(|run| realtime(run, rate)).collect();
    let min = factors.iter().copied().fold(f64::INFINITY, f64::min);
    let max = factors.iter().copied().fold(0.0f64, f64::max);
    factors.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let mid = factors.len() / 2;
    let median = if factors.len().is_multiple_of(2) {
        (factors[mid - 1] + factors[mid]) / 2.0
    } else {
        factors[mid]
    };
    emit(&format!(
        "  {:<10} {} runs, realtime min {min:.2}×, median {median:.2}×, max {max:.2}×",
        "summary",
        runs.len(),
    ));
}

fn print_totals(totals: &Totals, rate: f32, repeat: usize) {
    let audio = totals.frames as f64 / f64::from(rate);
    let failed = if totals.failed == 0 {
        String::new()
    } else {
        format!(", {} failed", totals.failed)
    };
    let files = count_label(totals.files, "file", "files");
    let runs = if repeat > 1 {
        format!(" × {repeat} runs")
    } else {
        String::new()
    };
    emit(&format!(
        "{:<12} {files}{runs}{failed}, {}",
        "total",
        fmt_pace(audio, totals.wall),
    ));
}

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

fn font_label(synth: &Synth, id: u32) -> (String, usize) {
    match synth.soundfont(id) {
        Some(font) => (font.name().to_string(), font.preset_count()),
        None => ("unknown".to_string(), 0),
    }
}

fn collect_midis(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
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

fn take_frames(block_frames: usize, remaining: u64) -> usize {
    let room = usize::try_from(remaining).unwrap_or(usize::MAX);
    block_frames.min(room).max(1)
}

fn frames_for(rate: f32, seconds: f64) -> u64 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    let frames = f64::from(rate) * seconds;
    if frames >= u64::MAX as f64 {
        u64::MAX
    } else {
        frames.round() as u64
    }
}

fn realtime(stats: &RenderStats, rate: f32) -> f64 {
    let wall = stats.wall.as_secs_f64();
    if wall == 0.0 {
        return 0.0;
    }
    (stats.frames as f64 / f64::from(rate)) / wall
}

fn fmt_pace(audio_secs: f64, wall: Duration) -> String {
    let wall_secs = wall.as_secs_f64();
    if wall_secs <= 0.0 {
        return format!("{} of audio in 0 s", fmt_seconds(audio_secs));
    }
    let factor = audio_secs / wall_secs;
    let load = 100.0 / factor;
    format!(
        "{} of audio in {} ({factor:.2}× realtime, {load:.1}% of one core)",
        fmt_seconds(audio_secs),
        fmt_elapsed(wall),
    )
}

fn fmt_elapsed(duration: Duration) -> String {
    let seconds = duration.as_secs_f64();
    if seconds < 1.0e-3 {
        format!("{:.1} µs", seconds * 1.0e6)
    } else if seconds < 1.0 {
        format!("{:.2} ms", seconds * 1.0e3)
    } else {
        fmt_seconds(seconds)
    }
}

fn fmt_seconds(seconds: f64) -> String {
    if seconds < 60.0 {
        format!("{seconds:.2} s")
    } else {
        let mins = (seconds / 60.0).floor();
        let rem = seconds - mins * 60.0;
        format!("{mins:.0}m {rem:05.2}s")
    }
}

fn fmt_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let size = bytes as f64;
    if size >= GIB {
        format!("{:.2} GiB", size / GIB)
    } else if size >= MIB {
        format!("{:.1} MiB", size / MIB)
    } else if size >= KIB {
        format!("{:.1} KiB", size / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn fmt_rate(bytes: u64, elapsed: Duration) -> String {
    let secs = elapsed.as_secs_f64();
    if secs <= 0.0 {
        return "n/a".to_string();
    }
    format!("{}/s", fmt_bytes((bytes as f64 / secs) as u64))
}

fn fmt_hz(rate: f32) -> String {
    if rate.fract() == 0.0 {
        format!("{rate:.0}")
    } else {
        format!("{rate}")
    }
}

fn interpolation_name(interpolation: Interpolation) -> &'static str {
    match interpolation {
        Interpolation::None => "none",
        Interpolation::Linear => "linear",
        Interpolation::Point4 => "point4",
        Interpolation::Sinc7 => "sinc7",
    }
}

fn on_off(enabled: bool) -> &'static str {
    if enabled {
        "on"
    } else {
        "off"
    }
}

fn emit(line: &str) {
    let mut stdout = io::stdout();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

fn parse_args() -> Result<Options, ArgError> {
    let mut args = env::args().skip(1);
    let mut font = None;
    let mut midi = None;
    let mut positionals = Vec::new();
    let mut builtin = false;
    let mut block_frames = 64usize;
    let mut tail_secs = 8.0f64;
    let mut hold_secs = 10.0f64;
    let mut max_audio_secs = None;
    let mut polyphony = 256usize;
    let mut sample_rate = 44_100.0f32;
    let mut interpolation = Interpolation::Point4;
    let mut reverb = true;
    let mut chorus = true;
    let mut limiter = true;
    let mut repeat = 1usize;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Err(ArgError::Help),
            "--builtin" => builtin = true,
            "--no-reverb" => reverb = false,
            "--no-chorus" => chorus = false,
            "--no-limiter" => limiter = false,
            "--block" => block_frames = parse_usize(&take_value(&mut args, "--block")?, "--block")?,
            "--tail" => tail_secs = parse_nonneg(&take_value(&mut args, "--tail")?, "--tail")?,
            "--seconds" => {
                hold_secs = parse_positive(&take_value(&mut args, "--seconds")?, "--seconds")?
            }
            "--max-audio" => {
                max_audio_secs = Some(parse_positive(
                    &take_value(&mut args, "--max-audio")?,
                    "--max-audio",
                )?)
            }
            "--polyphony" => {
                polyphony = parse_usize(&take_value(&mut args, "--polyphony")?, "--polyphony")?
            }
            "--sample-rate" => sample_rate = parse_rate(&take_value(&mut args, "--sample-rate")?)?,
            "--interpolation" => {
                interpolation = parse_interpolation(&take_value(&mut args, "--interpolation")?)?
            }
            "--repeat" => repeat = parse_usize(&take_value(&mut args, "--repeat")?, "--repeat")?,
            other if other.starts_with('-') => {
                return Err(ArgError::Message(format!("unknown option {other}")));
            }
            other => positionals.push(other.to_string()),
        }
    }

    if positionals.len() > 2 {
        return Err(ArgError::Message(
            "too many paths; pass a SoundFont and an optional MIDI file or directory".into(),
        ));
    }
    if builtin {
        if positionals.len() == 1 {
            midi = Some(PathBuf::from(&positionals[0]));
        } else if positionals.len() > 1 {
            return Err(ArgError::Message(
                "--builtin takes an optional MIDI path and no SoundFont path".into(),
            ));
        }
    } else {
        match positionals.as_slice() {
            [font_path, midi_path] => {
                font = Some(PathBuf::from(font_path));
                midi = Some(PathBuf::from(midi_path));
            }
            [font_path] => font = Some(PathBuf::from(font_path)),
            _ => {
                return Err(ArgError::Message(
                    "pass a SoundFont path, or --builtin for the sine bank".into(),
                ));
            }
        }
    }

    Ok(Options {
        font,
        midi,
        block_frames,
        tail_secs,
        hold_secs,
        max_audio_secs,
        polyphony,
        sample_rate,
        interpolation,
        reverb,
        chorus,
        limiter,
        repeat,
    })
}

fn take_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, ArgError> {
    args.next()
        .ok_or_else(|| ArgError::Message(format!("{flag} needs a value")))
}

fn parse_usize(text: &str, flag: &str) -> Result<usize, ArgError> {
    let value = text.parse::<usize>().map_err(|_| {
        ArgError::Message(format!(
            "{flag} expects an integer of at least 1, got {text}"
        ))
    })?;
    if value == 0 {
        return Err(ArgError::Message(format!(
            "{flag} expects an integer of at least 1, got {text}"
        )));
    }
    Ok(value)
}

fn parse_positive(text: &str, flag: &str) -> Result<f64, ArgError> {
    let value = parse_f64(text, flag)?;
    if value <= 0.0 {
        return Err(ArgError::Message(format!(
            "{flag} expects a number greater than 0, got {text}"
        )));
    }
    Ok(value)
}

fn parse_nonneg(text: &str, flag: &str) -> Result<f64, ArgError> {
    let value = parse_f64(text, flag)?;
    if value < 0.0 {
        return Err(ArgError::Message(format!(
            "{flag} expects a number of at least 0, got {text}"
        )));
    }
    Ok(value)
}

fn parse_f64(text: &str, flag: &str) -> Result<f64, ArgError> {
    let value = text
        .parse::<f64>()
        .map_err(|_| ArgError::Message(format!("{flag} expects a number, got {text}")))?;
    if !value.is_finite() {
        return Err(ArgError::Message(format!(
            "{flag} expects a finite number, got {text}"
        )));
    }
    Ok(value)
}

fn parse_rate(text: &str) -> Result<f32, ArgError> {
    let value = parse_positive(text, "--sample-rate")?;
    let rate = value as f32;
    if !rate.is_finite() || rate <= 0.0 {
        return Err(ArgError::Message(format!(
            "--sample-rate is out of range: {text}"
        )));
    }
    Ok(rate)
}

fn parse_interpolation(text: &str) -> Result<Interpolation, ArgError> {
    match text {
        "none" => Ok(Interpolation::None),
        "linear" => Ok(Interpolation::Linear),
        "point4" => Ok(Interpolation::Point4),
        "sinc7" => Ok(Interpolation::Sinc7),
        _ => Err(ArgError::Message(format!(
            "--interpolation expects none, linear, point4, or sinc7, got {text}"
        ))),
    }
}
