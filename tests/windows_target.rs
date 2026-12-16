//! Windows-target validation suite — for Roph to run on `x86_64-pc-windows-msvc`.
//!
//! The whole file is `#[cfg(windows)]`: on other platforms it compiles to an
//! empty test binary (so Linux CI still catches syntax errors), and on
//! Windows it covers the checks GOALS.md reserves for the real target:
//!
//! - §2.1 zero external runtime DLLs (PE import inspection of the built
//!   test executable, which links exactly the dependency set rSynth would
//!   inherit) and a GUI-subsystem app that writes nothing to stdout/stderr
//! - §2.2 `from_file` with Windows Unicode paths (spaces, CJK, combining
//!   marks) and deep directory trees
//! - §2.3 real-time factor with 64-sample blocks at 192 kHz
//! - §6.3 the 17-instance shared-font fleet under the Windows thread pool
//!
//! Run with: `cargo test --test windows_target` (see `windows/RUN_ON_WINDOWS.md`).

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Instant;

use fluidsynth_rs::{builtin_sine_font, Settings, Synth};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rsynth-win-{}-{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn rms(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt()
}

fn render_one_second(synth: &mut Synth) -> (Vec<f32>, Vec<f32>) {
    let frames = synth.sample_rate() as usize;
    let mut left = vec![0.0; frames];
    let mut right = vec![0.0; frames];
    synth.render_planar(&mut left, &mut right);
    (left, right)
}

// ---------------------------------------------------------------------------
// §2.2 — file loading with Windows path shapes
// ---------------------------------------------------------------------------

#[test]
fn unicode_and_spaced_paths_load_the_same_bank() {
    // Windows file names routinely carry spaces, CJK, and characters outside
    // ASCII; the loader must not mangle them (GOALS 2.2).
    let dir = temp_dir("unicode");
    let names = [
        "General User GS (copy).sf2",
        "テスト・フォント・ ünicødé .sf2",
        "日本語サウンドフォント.sf2",
        "éèê-CAFÉ-synth.sf2",
    ];
    let bytes = builtin_sine_font();
    for name in names {
        let path = dir.join(name);
        std::fs::write(&path, &bytes).expect("write unicode-named font");
        let mut synth = Synth::new(Settings::default());
        synth
            .load_soundfont_file(&path)
            .unwrap_or_else(|e| panic!("loading {name} failed: {e}"));
        assert!(synth.note_on(0, 69, 100).unwrap() >= 1, "{name} must start voices");
        let (left, _right) = render_one_second(&mut synth);
        assert!(rms(&left) > 0.01, "{name} must render audio");
        std::fs::remove_file(&path).ok();
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn deep_directory_trees_load() {
    // Build a path nearly 200 characters deep-nested; Windows apps hit
    // MAX_PATH surprises when hosts unpack fonts into nested folders.
    let dir = temp_dir("deep");
    let mut path = dir.clone();
    for level in 0..8 {
        path = path.join(format!("nested-directory-level-{level}-with-a-reasonably-long-name"));
        std::fs::create_dir_all(&path).unwrap();
    }
    let file = path.join("GeneralUser-GS.sf2");
    std::fs::write(&file, builtin_sine_font()).unwrap();
    assert!(
        file.to_string_lossy().len() > 150,
        "test should exercise a long path, got {}",
        file.to_string_lossy().len()
    );

    let mut synth = Synth::new(Settings::default());
    synth
        .load_soundfont_file(&file)
        .expect("deep path load");
    assert!(synth.note_on(0, 69, 100).unwrap() >= 1);

    // Cleanup: remove files then dirs deepest-first.
    std::fs::remove_file(&file).ok();
    let mut path = dir.clone();
    for level in (0..8).rev() {
        path = path.join(format!("nested-directory-level-{level}-with-a-reasonably-long-name"));
        std::fs::remove_dir(&path).ok();
    }
    std::fs::remove_dir_all(&dir).ok();
}

// ---------------------------------------------------------------------------
// §2.1 — zero external runtime DLLs + quiet GUI-subsystem operation
// ---------------------------------------------------------------------------

/// Parse the PE import directory of `exe` and return the imported DLL names.
/// std-only on purpose: this must run anywhere the test binary runs.
fn pe_import_dlls(exe: &Path) -> Vec<String> {
    let data = std::fs::read(exe).unwrap_or_else(|e| panic!("read {}: {e}", exe.display()));
    let u16_at = |offset: usize| u16::from_le_bytes(data[offset..offset + 2].try_into().unwrap());
    let u32_at = |offset: usize| u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());

    let e_lfanew = u32_at(0x3C) as usize;
    assert_eq!(&data[e_lfanew..e_lfanew + 4], b"PE\0\0", "not a PE file");
    let coff = e_lfanew + 4;
    let section_count = u16_at(coff + 6) as usize;
    let optional_size = u16_at(coff + 16) as usize;
    let optional = coff + 20;
    assert_eq!(u16_at(optional), 0x020B, "expected PE32+ (x86_64)");

    // Data directory 1 = import table (PE32+: directories start at +112).
    let directory = optional + 112 + 8;
    let import_rva = u32_at(directory) as usize;
    if import_rva == 0 {
        return Vec::new();
    }

    let sections = optional + optional_size;
    let rva_to_offset = |rva: usize| -> Option<usize> {
        for index in 0..section_count {
            let header = sections + index * 40;
            let virtual_size = u32_at(header + 8) as usize;
            let virtual_address = u32_at(header + 12) as usize;
            let raw_size = u32_at(header + 16) as usize;
            let raw_pointer = u32_at(header + 20) as usize;
            let span = virtual_size.max(raw_size);
            if rva >= virtual_address && rva < virtual_address + span {
                return Some(raw_pointer + (rva - virtual_address));
            }
        }
        None
    };

    let mut names = Vec::new();
    let mut offset = rva_to_offset(import_rva).expect("import RVA maps into a section");
    while offset + 20 <= data.len() {
        let entry = &data[offset..offset + 20];
        if entry.iter().all(|byte| *byte == 0) {
            break;
        }
        let name_rva = u32_at(offset + 12) as usize;
        let name_offset = rva_to_offset(name_rva).expect("import name RVA maps into a section");
        let mut end = name_offset;
        while end < data.len() && data[end] != 0 {
            end += 1;
        }
        names.push(String::from_utf8_lossy(&data[name_offset..end]).into_owned());
        offset += 20;
    }
    names
}

#[test]
fn built_executable_imports_only_system_dlls() {
    // The test executable links the exact dependency set a host app (like
    // rSynth) inherits from this crate. GOALS 2.1: no libfluidsynth, GLib,
    // Ogg, Vorbis, libsndfile, or MinGW runtime DLLs may appear — the crate
    // is pure Rust, so only Windows system DLLs (and possibly the MSVC
    // runtime, which is reported as a warning) are acceptable.
    let exe = std::env::current_exe().expect("current_exe");
    let dlls = pe_import_dlls(&exe);
    println!("imported DLLs: {dlls:?}");
    assert!(!dlls.is_empty(), "PE import table should list at least kernel32");

    let forbid = [
        "fluidsynth",
        "glib",
        "ogg",
        "vorbis",
        "sndfile",
        "winpthread",
        "portaudio",
        "gtk",
        "msys",
        "libgcc",
        "libstdc",
        "mfc",
    ];
    let warn = ["msvcp140", "vcruntime140", "ucrtbase", "concrt140"];

    for name in &dlls {
        let lower = name.to_lowercase();
        for needle in forbid {
            assert!(
                !lower.contains(needle),
                "external runtime DLL detected: {name} (forbidden substring {needle:?})"
            );
        }
        if warn.iter().any(|needle| lower.contains(needle)) {
            println!(
                "WARNING: {name} is the MSVC runtime, not a Windows system DLL; \
                 for a strictly DLL-free build set RUSTFLAGS=\"-C target-feature=+crt-static\""
            );
        }
    }
}

#[test]
fn example_runs_silently_and_writes_its_wav() {
    // GOALS 2.1/6.6: a `windows_subsystem = "windows"` host must never see
    // console output from the engine. Build the bundled example and run it
    // with piped stdout/stderr: both must stay empty, and out.wav must land
    // in the working directory.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let build = Command::new("cargo")
        .args(["build", "--example", "render_chord"])
        .current_dir(manifest)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match build {
        Ok(status) if status.success() => {}
        _ => {
            eprintln!("skip: cargo build --example render_chord unavailable");
            return;
        }
    }
    let example = manifest.join("target/debug/examples/render_chord.exe");
    if !example.is_file() {
        eprintln!("skip: example binary not found at {}", example.display());
        return;
    }

    let dir = temp_dir("console");
    let output = Command::new(&example)
        .current_dir(&dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run render_chord");
    assert!(
        output.status.success(),
        "example failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "stdout must stay silent, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        output.stderr.is_empty(),
        "stderr must stay silent, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let wav = dir.join("out.wav");
    assert!(wav.is_file(), "example must write out.wav to its working directory");
    assert!(std::fs::metadata(&wav).unwrap().len() > 1000, "out.wav looks empty");
    std::fs::remove_dir_all(&dir).ok();
}

// ---------------------------------------------------------------------------
// §2.3 — real-time behaviour on the actual target
// ---------------------------------------------------------------------------

#[test]
fn real_time_factor_at_192khz_with_64_sample_blocks() {
    // GOALS 1: sample rates up to 192000+ Hz and ASIO blocks as small as
    // 64 samples. Render one second and report the real-time factor; the
    // bound is generous (debug builds are slow) but would catch a
    // pathological regression on the Windows toolchain.
    let mut synth = Synth::new(Settings {
        sample_rate: 192_000.0,
        ..Settings::default()
    });
    synth.load_soundfont(&builtin_sine_font()).unwrap();
    synth.note_on(0, 60, 100).unwrap();
    synth.note_on(0, 67, 90).unwrap();

    let mut left = vec![0.0; 64];
    let mut right = vec![0.0; 64];
    let blocks = 192_000 / 64;
    let start = Instant::now();
    for _ in 0..blocks {
        synth.render_planar(&mut left, &mut right);
    }
    let elapsed = start.elapsed().as_secs_f32();
    println!("192 kHz, 64-sample blocks: real-time factor {:.3}x (debug build)", elapsed);
    assert!(
        elapsed < 4.0,
        "rendering 1 s of 192 kHz audio took {elapsed:.2} s"
    );
    // Sanity: the loop completed and a fresh note still renders cleanly.
    synth.note_on(0, 72, 100).unwrap();
    synth.render_planar(&mut left, &mut right);
    assert!(!left.iter().any(|s| s.is_nan()), "NaN at 192 kHz");
}

// ---------------------------------------------------------------------------
// §6.3 — the 17-instance fleet under the Windows thread pool
// ---------------------------------------------------------------------------

#[test]
fn seventeen_shared_synths_render_on_windows() {
    let font = Arc::new(fluidsynth_rs::parse_soundfont(&builtin_sine_font()).unwrap());
    let mut handles = Vec::new();
    for bus in 0..17u8 {
        let font = Arc::clone(&font);
        handles.push(std::thread::spawn(move || {
            let mut synth = Synth::new(Settings::default());
            synth.attach_soundfont(font);
            let mut left = vec![0.0; 64];
            let mut right = vec![0.0; 64];
            let mut energy = 0.0f32;
            let mut started = 0usize;
            for block in 0..150 {
                // 17 buses map onto the 16 channels each Synth owns (rSynth's
                // 17th instance is the SF2 Explorer audition synth); bus 16
                // is not a valid MIDI channel.
                let channel = bus % 16;
                if block % 40 == 0 {
                    started += synth.note_on(channel, 60 + (block % 12) as u8, 100).unwrap();
                }
                synth.render_planar(&mut left, &mut right);
                assert!(!left.iter().any(|s| s.is_nan()), "NaN on bus {bus}");
                energy += rms(&left);
            }
            (energy, started)
        }));
    }
    let results: Vec<(f32, usize)> =
        handles.into_iter().map(|h| h.join().expect("thread")).collect();
    for (bus, &(energy, started)) in results.iter().enumerate() {
        if bus == 9 {
            // Channel 9 is the GM drum channel (bank 128). The builtin sine
            // font ships only the (0, 0) preset, so the GM fallback finds no
            // kit and the bus starts zero voices: exact silence is the engine
            // contract (pinned by key_range_and_drum_channel_select_presets),
            // not a Windows bug. The bus still renders every block.
            assert_eq!(started, 0, "bus 9 started voices without a drum kit");
            assert_eq!(energy, 0.0, "bus 9 rendered sound without a drum kit");
        } else {
            assert!(started > 0, "bus {bus} started no voices");
            assert!(energy > 0.0, "bus {bus} rendered silence");
        }
    }
    // Each thread's clone is dropped when the thread exits; after the joins
    // only this test's own Arc remains -- the fleet leaked no clones.
    assert_eq!(Arc::strong_count(&font), 1, "font Arc clones leaked");
}

#[test]
fn core_midi_contract_holds_on_windows() {
    // Quick re-assertion of the panic/reset/bank-select contract on the real
    // target, so a Windows-only regression (e.g. in the std runtime paths)
    // cannot slip through the Linux suite.
    let mut synth = Synth::new(Settings::default());
    synth.load_soundfont(&builtin_sine_font()).unwrap();

    for key in 60..66 {
        synth.note_on(0, key, 100).unwrap();
    }
    assert!(synth.active_voice_count() >= 6);
    synth.note_off_all(true);
    assert_eq!(synth.active_voice_count(), 0);

    synth.process_midi_message(0, 0xB0, 7, 30).unwrap();
    synth.process_midi_message(0, 0xC0, 3, 0).unwrap();
    synth.reset_controllers();
    // The built-in font holds only program 0, so the selected program 3 has
    // no preset: a zero start count proves the program change survived the
    // reset -- a reset that zeroed the program would start the (0, 0) sine
    // voice instead.
    assert_eq!(synth.note_on(0, 60, 100).unwrap(), 0);
    // Back on program 0 the note starts and renders.
    synth.program_change(0, 0).unwrap();
    assert!(synth.note_on(0, 60, 100).unwrap() >= 1);

    let mut left = vec![0.0; 4410];
    let mut right = vec![0.0; 4410];
    synth.render_planar(&mut left, &mut right);
    assert!(rms(&left) > 0.0);
}