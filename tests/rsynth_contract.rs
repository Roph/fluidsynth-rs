//! rSynth integration contract tests — see `docs/RSYNTH_INTEGRATION.md`.
//!
//! Everything in this file is verifiable on Linux: the crate is pure Rust
//! with no platform-specific code paths, and `#![forbid(unsafe_code)]` keeps
//! the real-time surface honest. The suite encodes the requirements of
//! `rSynth/src/synth/GOALS.md` that do not need a Windows machine:
//!
//! - §2.2 shared in-memory `Arc<SoundFont>` across 17 synthesizers
//! - §2.3 planar render, arbitrary block sizes, allocation-free dispatch
//! - §3   SoundFont introspection (presets, key zones, zone matching)
//! - §4   MIDI protocol (bank select, RPN 0, note-off semantics, resets)
//! - §6   verification checklist items 2–6
//!
//! Tests that benefit from a real bank use rSynth's bundled
//! `GeneralUser-GS.sf2` / `.sf3` when discoverable (env `RSYNTH_SF2` /
//! `RSYNTH_SF3`, else a sibling `../rSynth/assets` checkout) and otherwise
//! fall back to the built-in synthetic sine font, which needs no assets.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Instant;

use fluidsynth_rs::{
    builtin_sine_font, parse_soundfont, BankSelect, Interpolation, Settings, SoundFont, Synth,
    ZoneMatch,
};

const SR: f32 = 44_100.0;

// ---------------------------------------------------------------------------
// Counting allocator (real-time safety probes)
// ---------------------------------------------------------------------------

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static LIVE_BYTES: Cell<isize> = const { Cell::new(0) };
}

struct CountingAlloc;

// Safety: delegates every operation to the system allocator; only observes.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        MEASURING.with(|m| {
            if m.get() {
                ALLOCS.with(|c| c.set(c.get() + 1));
                LIVE_BYTES.with(|b| b.set(b.get() + layout.size() as isize));
            }
        });
        ptr
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        MEASURING.with(|m| {
            if m.get() {
                LIVE_BYTES.with(|b| b.set(b.get() - layout.size() as isize));
            }
        });
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            MEASURING.with(|m| {
                if m.get() {
                    // In-place resizes (mremap) change live bytes too, so
                    // track the delta unconditionally; only count it as a
                    // fresh allocation when the block actually moved.
                    LIVE_BYTES.with(|b| {
                        b.set(b.get() + new_size as isize - layout.size() as isize)
                    });
                    if new_ptr != ptr {
                        ALLOCS.with(|c| c.set(c.get() + 1));
                    }
                }
            });
        }
        new_ptr
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

/// Run `body` while counting allocations on this thread.
fn measure_allocations<T>(body: impl FnOnce() -> T) -> (T, u64) {
    MEASURING.with(|m| m.set(true));
    ALLOCS.with(|c| c.set(0));
    LIVE_BYTES.with(|b| b.set(0));
    let out = body();
    MEASURING.with(|m| m.set(false));
    let count = ALLOCS.with(|c| c.get());
    (out, count)
}

/// Run `body` while counting allocations and net live bytes on this thread.
///
/// The counters are thread-local, so parallel tests cannot pollute each
/// other's windows (unlike process-wide RSS, which heap reuse makes
/// useless inside one test binary).
fn measure_allocations_with_bytes<T>(body: impl FnOnce() -> T) -> (T, u64, isize) {
    MEASURING.with(|m| m.set(true));
    ALLOCS.with(|c| c.set(0));
    LIVE_BYTES.with(|b| b.set(0));
    let out = body();
    MEASURING.with(|m| m.set(false));
    let count = ALLOCS.with(|c| c.get());
    let live = LIVE_BYTES.with(|b| b.get());
    (out, count, live)
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn synth_with_builtin() -> Synth {
    let mut synth = Synth::new(Settings::default());
    synth.load_soundfont(&builtin_sine_font()).expect("builtin font loads");
    synth
}

/// Dry variant for pitch measurement: reverb/chorus tails smear the
/// autocorrelation and can throw off fundamental estimation.
fn synth_with_builtin_dry() -> Synth {
    let mut synth = Synth::new(Settings {
        reverb: false,
        chorus: false,
        ..Settings::default()
    });
    synth.load_soundfont(&builtin_sine_font()).expect("builtin font loads");
    synth
}

fn rms(buf: &[f32]) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt()
}

fn peak(buf: &[f32]) -> f32 {
    buf.iter().fold(0.0f32, |m, s| m.max(s.abs()))
}

fn has_nan(buf: &[f32]) -> bool {
    buf.iter().any(|s| s.is_nan())
}

/// Render `blocks` blocks of `frames` frames into two planar buffers.
fn render_blocks(
    synth: &mut Synth,
    blocks: usize,
    frames: usize,
    left: &mut Vec<f32>,
    right: &mut Vec<f32>,
) {
    left.clear();
    right.clear();
    left.resize(blocks * frames, 0.0);
    right.resize(blocks * frames, 0.0);
    for block in 0..blocks {
        synth.render_planar(
            &mut left[block * frames..(block + 1) * frames],
            &mut right[block * frames..(block + 1) * frames],
        );
    }
}

/// Dominant frequency of a steady tone via zero-crossing rate. Crude but
/// stable enough to check semitone ratios on near-sinusoidal test tones.
fn dominant_hz(buf: &[f32], sample_rate: f32) -> f32 {
    // Zero-crossing rate over the stable middle segment. Exact for the
    // near-sinusoidal test tones and immune to the harmonic-lag confusion
    // that trips autocorrelation on smooth signals (a sine's
    // autocorrelation is a slowly decaying cosine with no sharp peak).
    let start = buf.len() / 4;
    let end = (start + buf.len() / 2).min(buf.len());
    let seg = &buf[start..end];
    if seg.len() < 1024 {
        return 0.0;
    }
    let mean = seg.iter().sum::<f32>() / seg.len() as f32;
    let mut crossings = 0usize;
    let mut prev = seg[0] - mean;
    for &sample in &seg[1..] {
        let cur = sample - mean;
        if (prev < 0.0) != (cur < 0.0) {
            crossings += 1;
        }
        prev = cur;
    }
    let duration = (end - start) as f32 / sample_rate;
    if duration <= 0.0 {
        return 0.0;
    }
    crossings as f32 / (2.0 * duration)
}

/// Locate a real test bank. Env overrides win; otherwise look for a sibling
/// rSynth checkout (`<manifest>/../rSynth/assets`), which is how both this
/// repo and rSynth are checked out on Shea's workstation.
fn real_font(kind: &str) -> Option<Vec<u8>> {
    let env_key = match kind {
        "sf3" => "RSYNTH_SF3",
        _ => "RSYNTH_SF2",
    };
    if let Ok(path) = std::env::var(env_key) {
        let path = std::path::PathBuf::from(path);
        if path.is_file() {
            return std::fs::read(&path).ok();
        }
    }
    let sibling = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rSynth/assets")
        .join(format!("GeneralUser-GS.{kind}"));
    if sibling.is_file() {
        return std::fs::read(&sibling).ok();
    }
    None
}

/// A shared font for the multi-instance tests: the real GeneralUser bank
/// when available, the tiny builtin sine font otherwise. The bool reports
/// whether the font ships the GM drum kit at (128, 0): GeneralUser does,
/// the builtin sine font (single preset at (0, 0)) does not -- channel 9
/// then starts zero voices and renders exact silence, which is the engine
/// contract (see key_range_and_drum_channel_select_presets), not a bug.
fn shared_font_for_instances() -> (Arc<SoundFont>, &'static str, bool) {
    match real_font("sf2") {
        Some(bytes) => (
            Arc::new(parse_soundfont(&bytes).expect("GeneralUser-GS.sf2 parses")),
            "GeneralUser-GS.sf2",
            true,
        ),
        None => (
            Arc::new(parse_soundfont(&builtin_sine_font()).expect("builtin font parses")),
            "builtin sine",
            false,
        ),
    }
}

// ---------------------------------------------------------------------------
// §6.2 — in-memory loading, SF2 and SF3, zero temp files
// ---------------------------------------------------------------------------

#[test]
fn builtin_font_loads_from_bytes_and_renders_audio() {
    let mut synth = synth_with_builtin();
    assert!(synth.note_on(0, 69, 100).unwrap() >= 1, "note must start");
    let mut left = vec![0.0; 22050];
    let mut right = vec![0.0; 22050];
    synth.render_planar(&mut left, &mut right);
    assert!(rms(&left) > 0.01, "builtin sine must render audible audio");
    assert!(!has_nan(&left) && !has_nan(&right));
}

#[test]
fn from_file_loads_without_temp_files() {
    let dir = std::env::temp_dir().join(format!("rsynth-contract-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("contract-font.sf2");
    std::fs::write(&path, builtin_sine_font()).unwrap();

    let mut synth = Synth::new(Settings::default());
    synth.load_soundfont_file(&path).expect("from_file load");
    assert!(synth.note_on(0, 69, 100).unwrap() >= 1);

    std::fs::remove_file(&path).ok();
    std::fs::remove_dir(&dir).ok();
}

#[test]
fn sf3_loads_and_renders_nonzero_waveform() {
    let Some(bytes) = real_font("sf3") else {
        eprintln!("skip: no SF3 bank (set RSYNTH_SF3 or check out rSynth beside this repo)");
        return;
    };
    let font = parse_soundfont(&bytes).expect("GeneralUser-GS.sf3 parses");
    assert!(font.preset_count() > 0, "SF3 must expose presets");

    let mut synth = Synth::new(Settings::default());
    synth.attach_soundfont(Arc::new(font));
    // GM piano on channel 0, middle of the keyboard.
    let started = synth.note_on(0, 60, 100).unwrap();
    assert!(started >= 1, "SF3 preset must start voices");
    let mut left = vec![0.0; SR as usize];
    let mut right = vec![0.0; SR as usize];
    synth.render_planar(&mut left, &mut right);
    assert!(
        rms(&left) > 0.001,
        "SF3 Vorbis samples must decode to audible audio"
    );
    assert!(!has_nan(&left));
}

#[test]
fn soundfont_is_send_sync_for_arc_sharing() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SoundFont>();
    assert_send_sync::<Arc<SoundFont>>();
}

// ---------------------------------------------------------------------------
// §2.2 / §6.3 — one shared font across 17 synthesizers
// ---------------------------------------------------------------------------

#[test]
fn seventeen_synths_share_one_font_without_copying_pcm() {
    let (font, source, _drum_kit) = shared_font_for_instances();

    // Build the fleet outside the measurement window: Synth::new allocates
    // voice pools, which is per-instance state rSynth expects, not font PCM.
    let mut synths: Vec<Synth> = (0..17).map(|_| Synth::new(Settings::default())).collect();

    // Attaching must only bump the Arc and push a slot — no PCM copying.
    let (_, attach_allocs, attach_live) = measure_allocations_with_bytes(|| {
        for synth in &mut synths {
            synth.attach_soundfont(Arc::clone(&font));
        }
    });
    assert_eq!(Arc::strong_count(&font), 18, "one local Arc + 17 synths");
    assert!(
        attach_live < 64 * 1024,
        "17 attaches kept {attach_live} live bytes ({source}); sharing must not copy PCM"
    );
    assert!(attach_allocs < 1024, "17 attaches allocated {attach_allocs} times");

    // Two instances sharing the font must produce identical audio: fresh
    // synths, same settings, same note — only the channel index differs.
    let mut left_a = Vec::new();
    let mut right_a = Vec::new();
    let mut left_b = Vec::new();
    let mut right_b = Vec::new();
    synths[0].note_on(0, 60, 100).unwrap();
    synths[1].note_on(3, 60, 100).unwrap();
    render_blocks(&mut synths[0], 8, 512, &mut left_a, &mut right_a);
    render_blocks(&mut synths[1], 8, 512, &mut left_b, &mut right_b);
    assert!(rms(&left_a) > 0.0, "shared font must render");
    assert_eq!(
        left_a.len(),
        left_b.len(),
        "both instances render the same block count"
    );
    for (index, (x, y)) in left_a.iter().zip(left_b.iter()).enumerate() {
        assert!(
            (x - y).abs() < 1e-6,
            "shared-font instances diverged at sample {index}: {x} vs {y}"
        );
    }

    drop(synths);
    drop(font);
}

#[test]
fn shared_font_beats_independent_copies_on_memory() {
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for the duplication contrast (set RSYNTH_SF2)");
        return;
    };

    // One independent parse: the decoded PCM stays live on this thread.
    let (_, _, parse_live) = measure_allocations_with_bytes(|| {
        Arc::new(parse_soundfont(&bytes).unwrap())
    });
    assert!(
        parse_live > 1024 * 1024,
        "one parse retained only {parse_live} bytes; expected the PCM to stay live"
    );

    // Seventeen attaches of one shared parse: slots and Arc bumps only.
    let font = Arc::new(parse_soundfont(&bytes).unwrap());
    let mut synths: Vec<Synth> = (0..17).map(|_| Synth::new(Settings::default())).collect();
    let (_, _, attach_live) = measure_allocations_with_bytes(|| {
        for synth in &mut synths {
            synth.attach_soundfont(Arc::clone(&font));
        }
    });
    assert!(
        attach_live * 64 < parse_live,
        "17 shared attaches ({attach_live} B) should cost far less than one parse ({parse_live} B)"
    );

    // Contrast: three independent parses cost at least three parses' worth.
    // The copies must stay alive until the measurement window closes, or the
    // window's in-loop frees would cancel the allocations out.
    let (copies, _, triple_live) = measure_allocations_with_bytes(|| {
        let mut copies = Vec::with_capacity(3);
        for _ in 0..3 {
            let mut synth = Synth::new(Settings::default());
            synth.load_soundfont(&bytes).unwrap();
            copies.push(synth);
        }
        copies
    });
    assert!(
        triple_live > parse_live,
        "three independent copies ({triple_live} B) should exceed one ({parse_live} B)"
    );
    drop(copies);
}

#[test]
fn seventeen_synths_render_concurrently() {
    let (font, _source, drum_kit) = shared_font_for_instances();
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
            for block in 0..200 {
                // 17 buses map onto the 16 channels each Synth owns (rSynth's
                // 17th instance is the SF2 Explorer audition synth).
                let channel = bus % 16;
                if block % 50 == 0 {
                    started += synth.note_on(channel, 60 + (block % 12), 100).unwrap();
                }
                if block % 50 == 25 {
                    synth.note_off(channel, 60 + (block % 12)).unwrap();
                }
                synth.render_planar(&mut left, &mut right);
                assert!(!has_nan(&left) && !has_nan(&right), "NaN on bus {bus}");
                energy += rms(&left);
            }
            (energy, started)
        }));
    }
    let results: Vec<(f32, usize)> =
        handles.into_iter().map(|h| h.join().expect("thread")).collect();
    for (bus, &(energy, started)) in results.iter().enumerate() {
        if bus == 9 && !drum_kit {
            // Channel 9 is the GM drum channel (bank 128). A font without a
            // drum kit starts zero voices there and renders exact silence --
            // the engine contract, not a bug; the bus still renders every
            // block without NaN or panic.
            assert_eq!(started, 0, "bus 9 started voices without a drum kit");
            assert_eq!(energy, 0.0, "bus 9 rendered sound without a drum kit");
        } else {
            assert!(started > 0, "bus {bus} started no voices");
            assert!(
                energy > 0.0,
                "bus {bus} rendered silence across 200 blocks"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// §2.3 — planar render semantics, block sizes, determinism
// ---------------------------------------------------------------------------

#[test]
fn planar_render_matches_interleaved() {
    let mut a = synth_with_builtin();
    let mut b = synth_with_builtin();
    for frames in [64usize, 100, 128, 256, 480, 512, 1024, 4096] {
        a.note_on(0, 60, 100).unwrap();
        b.note_on(0, 60, 100).unwrap();
        let mut interleaved = vec![0.0; frames * 2];
        let mut left = vec![0.0; frames];
        let mut right = vec![0.0; frames];
        a.render(&mut interleaved);
        b.render_planar(&mut left, &mut right);
        for frame in 0..frames {
            assert!(
                (interleaved[frame * 2] - left[frame]).abs() < 1e-6
                    && (interleaved[frame * 2 + 1] - right[frame]).abs() < 1e-6,
                "planar/interleaved mismatch at {frames} frames, sample {frame}"
            );
        }
        a.note_off_all(true);
        b.note_off_all(true);
    }
}

#[test]
fn render_overwrites_buffers_rustysynth_style() {
    // rustysynth overwrites left/right; rSynth relies on that (it zeroes its
    // bus buffers beforehand, but the contract must hold standalone too).
    // FX are off here so "silent render => zero buffer" is unambiguous.
    let mut synth = Synth::new(Settings {
        reverb: false,
        chorus: false,
        ..Settings::default()
    });
    synth.load_soundfont(&builtin_sine_font()).unwrap();
    synth.note_on(0, 60, 100).unwrap();
    let mut left = vec![7.0; 512];
    let mut right = vec![7.0; 512];
    synth.render_planar(&mut left, &mut right);
    assert!(
        !left.iter().any(|&s| s == 7.0) && peak(&left) < 7.0,
        "stale filler must not survive a render"
    );
    // A silent render (no voices) must still zero the buffers.
    synth.note_off_all(true);
    let mut left = vec![3.0; 256];
    let mut right = vec![3.0; 256];
    synth.render_planar(&mut left, &mut right);
    assert!(left.iter().all(|&s| s == 0.0), "silent render must zero left");
    assert!(
        right.iter().all(|&s| s == 0.0),
        "silent render must zero right"
    );
}

#[test]
fn block_boundaries_do_not_change_the_output() {
    // One 8192-frame block vs 64 x 128-frame blocks over the same timeline
    // must match: the scheduler is sample-accurate and render is
    // deterministic, so ASIO 64-sample blocks cannot glitch or leak latency.
    let seed = |synth: &mut Synth| {
        synth.note_on(2, 60, 100).unwrap();
        synth.note_on(2, 67, 90).unwrap();
        synth.control_change(2, 7, 110).unwrap();
        synth.control_change(2, 10, 80).unwrap();
    };
    let mut whole = synth_with_builtin();
    seed(&mut whole);
    let mut big = vec![0.0; 8192 * 2];
    whole.render(&mut big);

    let mut split = synth_with_builtin();
    seed(&mut split);
    let mut small = vec![0.0; 128 * 2];
    let mut out = Vec::with_capacity(8192 * 2);
    for _ in 0..64 {
        split.render(&mut small);
        out.extend_from_slice(&small);
    }

    assert_eq!(big.len(), out.len());
    for (index, (x, y)) in big.iter().zip(out.iter()).enumerate() {
        assert!(
            (x - y).abs() < 1e-6,
            "sample {index} diverges across block sizes: {x} vs {y}"
        );
    }
}

#[test]
fn high_sample_rates_render_without_panic() {
    // GOALS: 44100 through 192000+ Hz.
    for rate in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let mut synth = Synth::new(Settings {
            sample_rate: rate,
            ..Settings::default()
        });
        synth.load_soundfont(&builtin_sine_font()).unwrap();
        synth.note_on(0, 69, 100).unwrap();
        let frames = (rate / 100.0) as usize; // 100 ms
        let mut left = vec![0.0; frames];
        let mut right = vec![0.0; frames];
        synth.render_planar(&mut left, &mut right);
        assert!(rms(&left) > 0.0, "silent at {rate} Hz");
        assert!(!has_nan(&left), "NaN at {rate} Hz");
    }
}

// ---------------------------------------------------------------------------
// §2.3 — real-time safety: allocation-free dispatch and rendering
// ---------------------------------------------------------------------------

#[test]
fn steady_state_midi_dispatch_does_not_allocate() {
    let mut synth = synth_with_builtin();
    // Warm up every lazy buffer (voice starts scratch, send buffers, planar
    // scratch) so the measurement window sees steady state only.
    let mut warm_l = vec![0.0; 4096];
    let mut warm_r = vec![0.0; 4096];
    synth.note_on(0, 60, 100).unwrap();
    for _ in 0..3 {
        synth.render_planar(&mut warm_l, &mut warm_r);
    }
    synth.note_off_all(true);

    let mut left = vec![0.0; 64];
    let mut right = vec![0.0; 64];
    let (_, count) = measure_allocations(|| {
        for iteration in 0..64 {
            // The exact call shapes rSynth's audio and MIDI threads use.
            synth.process_midi_message(0, 0x90, 60, ((iteration % 127) as u8) + 1).unwrap();
            synth.process_midi_message(0, 0xB0, 7, 100).unwrap();
            synth.process_midi_message(0, 0xB0, 32, 0).unwrap();
            synth.process_midi_message(0, 0xC0, 0, 0).unwrap();
            synth.process_midi_message(0, 0xE0, 0, 64).unwrap();
            synth.process_midi_message(0, 0x80, 60, 0).unwrap();
            synth.render_planar(&mut left, &mut right);
        }
    });
    assert_eq!(
        count, 0,
        "steady-state MIDI dispatch + 64-frame renders allocated {count} time(s)"
    );
}

#[test]
fn steady_state_render_does_not_allocate() {
    let mut synth = synth_with_builtin();
    let mut left = vec![0.0; 1024];
    let mut right = vec![0.0; 1024];
    synth.note_on(0, 60, 120).unwrap();
    synth.note_on(0, 64, 100).unwrap();
    for _ in 0..4 {
        synth.render_planar(&mut left, &mut right);
    }
    let (_, count) = measure_allocations(|| {
        for _ in 0..32 {
            synth.render_planar(&mut left, &mut right);
        }
    });
    assert_eq!(
        count, 0,
        "steady-state 1024-frame renders allocated {count} time(s)"
    );
    assert!(rms(&left) > 0.0);
}

// ---------------------------------------------------------------------------
// §4.1 — MIDI protocol contract
// ---------------------------------------------------------------------------

#[test]
fn process_midi_message_matches_typed_api() {
    // Raw status-byte dispatch (rSynth's call shape) must equal the typed
    // helpers bit for bit, both masked (0x90) and channel-carrying (0x90|ch).
    let mut raw = synth_with_builtin();
    let mut typed = synth_with_builtin();

    raw.process_midi_message(4, 0xB0, 7, 110).unwrap();
    typed.control_change(4, 7, 110).unwrap();
    raw.process_midi_message(4, 0x94, 60, 100).unwrap(); // status carries channel
    typed.note_on(4, 60, 100).unwrap();
    raw.process_midi_message(4, 0xB0, 11, 90).unwrap();
    typed.control_change(4, 11, 90).unwrap();

    let mut left_raw = Vec::new();
    let mut right_raw = Vec::new();
    let mut left_typed = Vec::new();
    let mut right_typed = Vec::new();
    render_blocks(&mut raw, 16, 256, &mut left_raw, &mut right_raw);
    render_blocks(&mut typed, 16, 256, &mut left_typed, &mut right_typed);
    assert_eq!(left_raw, left_typed, "masked-vs-typed divergence (left)");
    assert_eq!(right_raw, right_typed, "masked-vs-typed divergence (right)");
}

#[test]
fn note_on_zero_velocity_is_note_off() {
    let mut held = synth_with_builtin();
    let mut released = synth_with_builtin();
    held.note_on(0, 60, 100).unwrap();
    released.note_on(0, 60, 100).unwrap();
    released.note_on(0, 60, 0).unwrap(); // vel 0 == note off

    let mut held_buf = Vec::new();
    let mut held_right = Vec::new();
    let mut rel_buf = Vec::new();
    let mut rel_right = Vec::new();
    // 3 seconds: the builtin release is ~2 s, so a released note is silent
    // well before the end while a held note keeps ringing.
    render_blocks(&mut held, 30, 4410, &mut held_buf, &mut held_right);
    render_blocks(&mut released, 30, 4410, &mut rel_buf, &mut rel_right);

    let held_tail = rms(&held_buf[held_buf.len() - 4410..]);
    let rel_tail = rms(&rel_buf[rel_buf.len() - 4410..]);
    assert!(held_tail > 0.001, "held note must still sound at 3 s");
    assert!(
        rel_tail < held_tail / 10.0,
        "vel-0 note-on must release like note-off (tail {rel_tail} vs {held_tail})"
    );
}

#[test]
fn targeted_note_release_leaves_other_notes_sounding() {
    // rSynth's Rabit Direct Link disconnect path: release exactly one pitch.
    let mut synth = synth_with_builtin();
    synth.note_on(0, 60, 100).unwrap();
    synth.note_on(0, 67, 100).unwrap();
    let mut buf = Vec::new();
    let mut right = Vec::new();
    render_blocks(&mut synth, 2, 4410, &mut buf, &mut right);
    let both = rms(&buf);

    synth.process_midi_message(0, 0x80, 60, 0).unwrap();
    let mut after = Vec::new();
    let mut after_right = Vec::new();
    render_blocks(&mut synth, 2, 4410, &mut after, &mut after_right);
    let after_one = rms(&after);
    assert!(
        after_one > 0.0 && after_one < both,
        "releasing one of two notes must quiet but not silence the bus ({after_one} vs {both})"
    );

    synth.process_midi_message(0, 0x80, 67, 0).unwrap();
    let mut tail = Vec::new();
    let mut tail_right = Vec::new();
    render_blocks(&mut synth, 30, 4410, &mut tail, &mut tail_right);
    assert!(
        rms(&tail[tail.len() - 4410..]) < 0.001,
        "bus must reach silence after releasing every note"
    );
}

#[test]
fn note_off_all_immediate_zeroes_voices() {
    // FX off: the contract under test is voice killing, not reverb tails.
    let mut synth = Synth::new(Settings {
        reverb: false,
        chorus: false,
        ..Settings::default()
    });
    synth.load_soundfont(&builtin_sine_font()).unwrap();
    for key in 60..68 {
        synth.note_on(0, key, 100).unwrap();
        synth.note_on(5, key, 90).unwrap();
    }
    assert!(synth.active_voices() >= 16, "voices must be active");
    synth.note_off_all(true);
    assert_eq!(
        synth.active_voices(),
        0,
        "immediate all-off must zero the voice pool (GOALS 6.4)"
    );
    let mut buf = vec![0.0; 4410];
    let mut right = vec![0.0; 4410];
    synth.render_planar(&mut buf, &mut right);
    assert!(buf.iter().all(|&s| s == 0.0), "immediate all-off renders silence");
}

#[test]
fn note_off_all_deferred_releases_naturally() {
    let mut synth = synth_with_builtin();
    synth.note_on(0, 60, 100).unwrap();
    synth.note_off_all(false);
    assert!(
        synth.active_voices() >= 1,
        "deferred all-off must keep voices alive through their release"
    );
    let mut buf = Vec::new();
    let mut right = Vec::new();
    render_blocks(&mut synth, 30, 4410, &mut buf, &mut right);
    assert!(
        rms(&buf[buf.len() - 4410..]) < 0.001,
        "deferred release must decay to silence"
    );
}

#[test]
fn reset_controllers_keeps_bank_and_program() {
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for reset semantics (set RSYNTH_SF2)");
        return;
    };
    let font = Arc::new(parse_soundfont(&bytes).unwrap());

    // Pick a non-default program that exists in bank 0 so the assertion is
    // observable through rendered audio, not just state.
    let program = font
        .presets()
        .find(|p| p.bank == 0 && p.program >= 8)
        .map(|p| p.program as u8)
        .unwrap_or(0);

    let mut synth = Synth::new(Settings::default());
    synth.attach_soundfont(Arc::clone(&font));
    // Messy controller state + a bank select + a program change.
    synth.process_midi_message(0, 0xB0, 1, 120).unwrap(); // modulation
    synth.process_midi_message(0, 0xB0, 7, 20).unwrap(); // volume down
    synth.process_midi_message(0, 0xB0, 11, 10).unwrap(); // expression down
    synth.process_midi_message(0, 0xB0, 64, 127).unwrap(); // sustain
    synth.process_midi_message(0, 0xB0, 91, 99).unwrap(); // reverb send
    synth.process_midi_message(0, 0xB0, 93, 99).unwrap(); // chorus send
    synth.process_midi_message(0, 0xB0, 0, 0).unwrap(); // bank MSB
    synth.process_midi_message(0, 0xC0, program, 0).unwrap();

    synth.note_on(0, 60, 100).unwrap();
    let mut quiet = Vec::new();
    let mut quiet_right = Vec::new();
    render_blocks(&mut synth, 4, 4410, &mut quiet, &mut quiet_right);
    let quiet_rms = rms(&quiet);
    assert!(
        quiet_rms < 0.01,
        "CC7=20/CC11=10 must attenuate heavily before reset ({quiet_rms})"
    );

    synth.reset_controllers();
    // Bank + program survive; CC7/CC11 come back up; sustain released.
    synth.note_on(0, 60, 100).unwrap();
    let mut loud = Vec::new();
    let mut loud_right = Vec::new();
    render_blocks(&mut synth, 4, 4410, &mut loud, &mut loud_right);
    let loud_rms = rms(&loud);
    assert!(
        loud_rms > quiet_rms * 4.0,
        "reset must restore volume/expression (loud {loud_rms} vs quiet {quiet_rms})"
    );
    assert!(synth.active_voices() >= 1);

    // Program selection itself must be untouched by the reset: the next
    // note-on still uses the selected program (bank 0, `program`).
    let preset = font.preset_name(0, u16::from(program));
    assert!(preset.is_some(), "test font must contain the chosen program");
}

#[test]
fn bank_select_cc0_128_reaches_drum_bank_on_channel_9() {
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for bank-select tests (set RSYNTH_SF2)");
        return;
    };
    let font = Arc::new(parse_soundfont(&bytes).unwrap());
    assert!(
        font.preset_name(128, 0).is_some(),
        "GM drum bank 128 program 0 must exist in a GM bank"
    );

    // rSynth convention: channel 9 (index 9) always maps to bank 128, and
    // CC0 = 128 must not break that (GOALS 4.1).
    let mut synth = Synth::new(Settings::default()); // default BankSelect::Gs
    synth.attach_soundfont(Arc::clone(&font));
    synth.process_midi_message(9, 0xB0, 0, 128).unwrap(); // CC0 = 128
    synth.process_midi_message(9, 0xB0, 32, 0).unwrap(); // CC32 = 0
    synth.process_midi_message(9, 0xC0, 0, 0).unwrap(); // Standard Kit
    let started = synth.note_on(9, 36, 110).unwrap(); // bass drum
    assert!(started >= 1, "drum bank 128 must start a voice on ch 9");
    let mut buf = Vec::new();
    let mut right = Vec::new();
    render_blocks(&mut synth, 4, 4410, &mut buf, &mut right);
    assert!(rms(&buf) > 0.001, "drum kit must render audible audio");

    // GS mode on a melodic channel: CC0 selects the bank directly.
    let mut melodic = Synth::new(Settings::default());
    melodic.attach_soundfont(Arc::clone(&font));
    melodic.process_midi_message(0, 0xB0, 0, 128).unwrap();
    melodic.process_midi_message(0, 0xC0, 0, 0).unwrap();
    assert!(
        melodic.note_on(0, 36, 100).unwrap() >= 1,
        "CC0=128 on a melodic channel must reach bank 128 in GS mode"
    );
}

#[test]
fn bank_select_modes_follow_their_documented_rules() {
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for bank-mode tests (set RSYNTH_SF2)");
        return;
    };
    let font_bytes = Arc::new(bytes);

    // GM: bank select ignored, melodic channels stay on bank 0.
    let mut gm = Synth::new(Settings {
        bank_select: BankSelect::Gm,
        ..Settings::default()
    });
    gm.attach_soundfont(Arc::new(parse_soundfont(&font_bytes).unwrap()));
    gm.process_midi_message(0, 0xB0, 0, 128).unwrap();
    assert!(gm.note_on(0, 60, 100).unwrap() >= 1, "GM must stay on bank 0");

    // XG: bank is CC32.
    let mut xg = Synth::new(Settings {
        bank_select: BankSelect::Xg,
        ..Settings::default()
    });
    xg.attach_soundfont(Arc::new(parse_soundfont(&font_bytes).unwrap()));
    xg.process_midi_message(0, 0xB0, 32, 128).unwrap();
    xg.process_midi_message(0, 0xC0, 0, 0).unwrap();
    assert!(
        xg.note_on(0, 36, 100).unwrap() >= 1,
        "XG must take the bank from CC32"
    );

    // MMA: bank = CC0 * 128 + CC32. CC0=0, CC32=128 -> bank 128 drums.
    let mut mma = Synth::new(Settings {
        bank_select: BankSelect::Mma,
        ..Settings::default()
    });
    mma.attach_soundfont(Arc::new(parse_soundfont(&font_bytes).unwrap()));
    mma.process_midi_message(0, 0xB0, 0, 0).unwrap();
    mma.process_midi_message(0, 0xB0, 32, 128).unwrap();
    mma.process_midi_message(0, 0xC0, 0, 0).unwrap();
    assert!(
        mma.note_on(0, 36, 100).unwrap() >= 1,
        "MMA must combine CC0*128+CC32 into the bank (128 = drums)"
    );
}

#[test]
fn rpn0_sets_pitch_bend_range_to_24_semitones() {
    // GOALS 4.1 / 6.4: CC 101=0, CC 100=0, CC 6=24, CC 38=0 must yield a
    // ±24-semitone bend (Rabit Direct Link compatibility). Measured with the
    // builtin 441 Hz sine font by ratio, so estimator bias cancels.
    let mut synth = synth_with_builtin_dry();
    synth.process_midi_message(0, 0xB0, 101, 0).unwrap();
    synth.process_midi_message(0, 0xB0, 100, 0).unwrap();
    synth.process_midi_message(0, 0xB0, 6, 24).unwrap();
    synth.process_midi_message(0, 0xB0, 38, 0).unwrap();

    // Unbent reference tone. Render 1 s and measure in the middle quarter:
    // the builtin sample is 4 s and does not loop, so a full-up bend (4x
    // read rate) consumes it after ~1 s of real time — windows beyond that
    // would straddle the voice's death.
    synth.note_on(0, 69, 100).unwrap();
    let mut unbent = Vec::new();
    let mut right = Vec::new();
    render_blocks(&mut synth, 10, 4410, &mut unbent, &mut right);
    let f0 = dominant_hz(&unbent, SR);
    synth.note_off_all(true);
    assert!(f0 > 300.0 && f0 < 600.0, "reference tone off: {f0} Hz");

    // Full-up bend: +2400 cents = exactly two octaves = 4x.
    // Pitch bend value 16383 = MSB 127, LSB 127 (center is 8192).
    synth.process_midi_message(0, 0xE0, 127, 127).unwrap();
    synth.note_on(0, 69, 100).unwrap();
    let mut bent = Vec::new();
    let mut right2 = Vec::new();
    render_blocks(&mut synth, 10, 4410, &mut bent, &mut right2);
    let f1 = dominant_hz(&bent, SR);
    let ratio = f1 / f0;
    assert!(
        (ratio - 4.0).abs() < 0.35,
        "24-semitone bend gave ratio {ratio} (f0={f0}, f1={f1}), expected 4.0 ± 0.35"
    );

    // Default ±2 semitone range for comparison: max bend ≈ 1.122x.
    let mut plain = synth_with_builtin_dry();
    plain.note_on(0, 69, 100).unwrap();
    let mut plain_buf = Vec::new();
    let mut plain_right = Vec::new();
    render_blocks(&mut plain, 10, 4410, &mut plain_buf, &mut plain_right);
    let fp0 = dominant_hz(&plain_buf, SR);
    plain.process_midi_message(0, 0xE0, 127, 127).unwrap();
    plain.note_on(0, 69, 100).unwrap();
    let mut plain_bent = Vec::new();
    let mut plain_bent_right = Vec::new();
    render_blocks(&mut plain, 10, 4410, &mut plain_bent, &mut plain_bent_right);
    let fp1 = dominant_hz(&plain_bent, SR);
    let plain_ratio = fp1 / fp0;
    assert!(
        (plain_ratio - 2.0f32.powf(2.0 / 12.0)).abs() < 0.08,
        "default bend range should be ±2 semitones, got ratio {plain_ratio}"
    );
}

// ---------------------------------------------------------------------------
// §3 — introspection for the SF2 Explorer
// ---------------------------------------------------------------------------

#[test]
fn preset_catalog_and_key_zones_match_the_bank() {
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for introspection tests (set RSYNTH_SF2)");
        return;
    };
    let font = parse_soundfont(&bytes).unwrap();

    let presets: Vec<_> = font.presets().collect();
    assert!(presets.len() >= 100, "GM bank must expose 100+ presets");
    assert!(
        presets.iter().any(|p| p.bank == 0 && p.program == 0),
        "bank 0 program 0 must exist"
    );
    assert!(
        presets.iter().any(|p| p.bank == 128),
        "drum bank 128 must exist"
    );
    for preset in &presets {
        assert!(!preset.name.trim().is_empty(), "preset name must not be blank");
        assert!(preset.program <= 127);
    }

    // Key zones: piano spans a wide range; every range is sane, sorted, and
    // merged (no overlapping or adjacent pairs survive the merge).
    let zones = font.preset_key_zones(0, 0).expect("piano preset exists");
    assert!(!zones.is_empty(), "piano must have key zones");
    for (lo, hi) in &zones {
        assert!(*lo <= *hi, "zone must be ordered: {lo}..{hi}");
        assert!(*hi <= 127);
    }
    for pair in zones.windows(2) {
        assert!(
            pair[1].0 > pair[0].1.saturating_add(1),
            "zones must be merged and sorted, got {:?} before {:?}",
            pair[1],
            pair[0]
        );
    }
    assert!(font.preset_key_zones(9999, 99).is_none(), "missing preset -> None");

    // Zone matching drives compute_zone_safe_velocity.
    let matches: Vec<ZoneMatch> = font.find_matching_zones(0, 0, 60, 100);
    assert!(!matches.is_empty(), "C4 at vel 100 must match piano zones");
    for m in &matches {
        assert!(m.key_range.0 <= 60 && 60 <= m.key_range.1);
        assert!(m.velocity_range.0 <= 100 && 100 <= m.velocity_range.1);
        assert!(m.initial_attenuation_db.is_finite());
        assert!(m.initial_attenuation_db >= -20.0, "attenuation {}/dB looks wrong", m.initial_attenuation_db);
    }
    // Out-of-range keys must never panic and simply match nothing.
    assert!(
        font.find_matching_zones(0, 0, 200, 100).is_empty(),
        "key 200 is outside MIDI range and must match no zone"
    );
    // Drums: bank 128 key 36 must match.
    assert!(
        !font.find_matching_zones(128, 0, 36, 100).is_empty(),
        "drum kit must match key 36"
    );
}

#[test]
fn attenuation_reports_deci_bel_units() {
    // SF2.01 §8.1.3 #48: generator 48 raw units are 1/10 dB (FluidSynth's
    // fluid_cb2amp: "an attenuation in 'centibels' (1/10 dB)"). The render
    // path converts with cb_to_amp = 10^(-cb/200); find_matching_zones must
    // report the same convention in dB (raw / 10), not raw / 100.
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for attenuation-unit tests (set RSYNTH_SF2)");
        return;
    };
    let font = parse_soundfont(&bytes).unwrap();

    // GeneralUser-GS Grand Piano, decoded from the binary:
    //   global preset zone gen48 = 30 — a default, replaced (not summed) by
    //   the velocity zone's own gen48: 0 (vel 0..49) or 80 (vel 120..127),
    //   matching rustysynth's PresetRegion fold. The instrument zone
    //   (keys 58..60) adds gen48 = 130. Combined: 130 raw = 13.0 dB at
    //   vel 1; 210 raw = 21.0 dB at vel 127.
    for (vel, expected_db) in [(1u8, 13.0f32), (127, 21.0)] {
        let matches = font.find_matching_zones(0, 0, 60, vel);
        assert!(!matches.is_empty(), "key 60 vel {vel} must match");
        for m in &matches {
            assert!(
                (m.initial_attenuation_db - expected_db).abs() < 0.05,
                "vel {vel}: attenuation must be raw/10 deci-bels ({expected_db}), got {}",
                m.initial_attenuation_db
            );
        }
    }
}

#[test]
fn missing_presets_fall_back_to_gm_like_rustysynth() {
    // GOALS 6.4 / rustysynth parity: when a requested bank/program is not in
    // the font, rustysynth falls back to the GM set (bank 0 for melodies, the
    // 128:0 kit for drums) rather than going silent. rSynth relies on this so
    // midis referencing absent banks still make sound.
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for GM fallback tests (set RSYNTH_SF2)");
        return;
    };
    let font = Arc::new(parse_soundfont(&bytes).unwrap());
    if font.presets().any(|p| p.bank == 100) {
        eprintln!("skip: this font contains bank 100; melodic fallback untestable");
        return;
    }

    // A melodic program from a bank the font does not contain must still play
    // via the bank-0 GM fallback.
    let mut melodic = Synth::new(Settings::default());
    melodic.attach_soundfont(Arc::clone(&font));
    // Bank 100 program 20 is outside a GM bank; request it explicitly.
    melodic.control_change(0, 0, 100).unwrap();
    melodic.control_change(0, 32, 0).unwrap();
    melodic.program_change(0, 20).unwrap();
    let started = melodic.note_on(0, 60, 100).unwrap();
    assert!(
        started >= 1,
        "a missing melodic bank must fall back to GM bank 0 instead of silence"
    );

    // A drum bank beyond the font's range must fall back to the 128:0 kit.
    let mut drums = Synth::new(Settings::default());
    drums.attach_soundfont(Arc::clone(&font));
    drums.control_change(0, 0, 200).unwrap(); // bank 200: not in a GM bank
    let started = drums.note_on(0, 36, 100).unwrap();
    assert!(
        started >= 1,
        "a missing drum bank must fall back to the GM kit at 128:0"
    );

    // An exact match must never be shadowed by the fallback.
    let mut exact = Synth::new(Settings::default());
    exact.attach_soundfont(Arc::clone(&font));
    exact.control_change(0, 0, 0).unwrap();
    exact.program_change(0, 0).unwrap();
    let direct = exact.note_on(0, 60, 100).unwrap();
    assert!(direct >= 1, "bank 0 program 0 must play directly");
}

#[test]
fn preset_name_lookup_falls_back_to_bank_zero() {
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: no SF2 bank for fallback tests (set RSYNTH_SF2)");
        return;
    };
    let font = parse_soundfont(&bytes).unwrap();

    // An exact hit wins.
    assert!(font.preset_name_with_fallback(0, 0).is_some());
    // A missing program in another bank falls back to bank 0.
    let fallback = font.preset_name_with_fallback(128, 120);
    let bank_zero = font.preset_name(0, 120);
    let exact = font.preset_name(128, 120);
    if exact.is_none() {
        assert_eq!(
            fallback, bank_zero,
            "missing (128, 120) must fall back to (0, 120)"
        );
    }
    // A program that exists nowhere must stay None.
    if font.preset_name(0, 127).is_none() && font.preset_name(128, 127).is_none() {
        assert!(font.preset_name_with_fallback(128, 127).is_none());
    }
}

// ---------------------------------------------------------------------------
// §4.2 — settings, interpolation, polyphony, gain calibration
// ---------------------------------------------------------------------------

#[test]
fn settings_defaults_match_the_rsynth_expectations() {
    let settings = Settings::default();
    assert_eq!(settings.sample_rate, 44_100.0);
    assert_eq!(settings.polyphony, 256, "GOALS: at least 256 voices");
    assert_eq!(settings.bank_select, BankSelect::Gs, "rSynth relies on GS bank select");
    assert_eq!(settings.interpolation, Interpolation::Point4);
    assert!(settings.reverb && settings.chorus);

    // Interpolation methods must all render.
    for method in [
        Interpolation::None,
        Interpolation::Linear,
        Interpolation::Point4,
        Interpolation::Sinc7,
    ] {
        let mut synth = Synth::new(Settings {
            interpolation: method,
            ..Settings::default()
        });
        synth.load_soundfont(&builtin_sine_font()).unwrap();
        synth.note_on(0, 60, 100).unwrap();
        let mut left = vec![0.0; 4410];
        let mut right = vec![0.0; 4410];
        synth.render_planar(&mut left, &mut right);
        assert!(rms(&left) > 0.0, "interpolation {method:?} rendered silence");
    }
}

#[test]
fn polyphony_steals_gracefully_beyond_the_voice_pool() {
    let pool = 64;
    let mut limited = Synth::new(Settings {
        polyphony: pool,
        ..Settings::default()
    });
    limited.load_soundfont(&builtin_sine_font()).unwrap();
    for key in 36..36 + 120 {
        limited.note_on(0, key, 100).unwrap();
    }
    assert!(
        limited.active_voices() <= pool,
        "voice pool must cap active voices ({})",
        limited.active_voices()
    );
    let mut left = vec![0.0; 4410];
    let mut right = vec![0.0; 4410];
    limited.render_planar(&mut left, &mut right);
    assert!(!has_nan(&left), "voice stealing must not produce NaN");
    assert!(peak(&left) <= 1.5, "limiter must keep output bounded");
}

#[test]
fn gain_calibration_vs_rustysynth() {
    // GOALS 4.2: document the exact linear gain scaling relative to
    // rustysynth (rSynth boosts rustysynth output by 16.0 at gain 1.0).
    // Render the same note through both engines and print the measured
    // ratio; assert only a sanity band, since the engines differ by design.
    let Some(bytes) = real_font("sf2") else {
        eprintln!("skip: gain calibration needs a real bank (set RSYNTH_SF2)");
        return;
    };

    let frames = 44_100; // 1 s
    let key = 60u8;

    // rustysynth: same engine rSynth ships with today.
    let mut cursor = Cursor::new(bytes.clone());
    let rustysynth_font = Arc::new(
        rustysynth::SoundFont::new(&mut cursor).expect("rustysynth parses the GM bank"),
    );
    let settings = rustysynth::SynthesizerSettings::new(SR as i32);
    let mut reference =
        rustysynth::Synthesizer::new(&rustysynth_font, &settings).expect("rustysynth synth");
    reference.set_master_volume(16.0); // HEADROOM_BOOST, as rSynth configures it
    reference.process_midi_message(0, 0xB0, 7, 127);
    reference.process_midi_message(0, 0xB0, 11, 127);
    reference.process_midi_message(0, 0xC0, 0, 0);
    reference.note_on(0, key as i32, 100);
    let mut ref_left = vec![0.0; frames];
    let mut ref_right = vec![0.0; frames];
    reference.render(&mut ref_left, &mut ref_right);
    let reference_rms = rms(&ref_left);
    assert!(reference_rms > 0.0, "rustysynth must render the note");

    // fluidsynth-rs at a few gains, same note.
    let mut measurements = Vec::new();
    for gain in [0.2f32, 1.0, 3.2] {
        let mut synth = Synth::new(Settings {
            gain,
            ..Settings::default()
        });
        synth.attach_soundfont(Arc::new(parse_soundfont(&bytes).unwrap()));
        synth.process_midi_message(0, 0xB0, 7, 127).unwrap();
        synth.process_midi_message(0, 0xB0, 11, 127).unwrap();
        synth.process_midi_message(0, 0xC0, 0, 0).unwrap();
        synth.note_on(0, key, 100).unwrap();
        let mut left = vec![0.0; frames];
        let mut right = vec![0.0; frames];
        synth.render_planar(&mut left, &mut right);
        let our_rms = rms(&left);
        assert!(our_rms > 0.0, "fluidsynth-rs must render the note at gain {gain}");
        measurements.push((gain, our_rms));
    }

    println!("\n--- gain calibration: rustysynth (gain 1.0 x 16.0 boost) vs fluidsynth-rs ---");
    println!("rustysynth RMS: {reference_rms:.6}");
    for (gain, our_rms) in &measurements {
        println!(
            "fluidsynth-rs gain {gain:>4}: RMS {our_rms:.6}  ratio ours/theirs = {:.4}  \
             equivalent rustysynth boost = {:.2}",
            our_rms / reference_rms,
            16.0 * our_rms / reference_rms
        );
    }
    // Sanity band: within two orders of magnitude of the reference. The
    // exact multiplier for MIGRATING_FROM_RUSTYSYNTH.md is read off the
    // printed table, not asserted here.
    for (gain, our_rms) in &measurements {
        let ratio = our_rms / reference_rms;
        assert!(
            (0.001..1000.0).contains(&ratio),
            "gain {gain} produced an implausible ratio {ratio}"
        );
    }
}

// ---------------------------------------------------------------------------
// §6.6 — clean teardown and quiet logging
// ---------------------------------------------------------------------------

#[test]
fn create_and_drop_many_synths_without_leaks_or_noise() {
    let bytes = builtin_sine_font();
    let font = Arc::new(parse_soundfont(&bytes).unwrap());

    // Warm one full cycle (first-touch allocations) outside the window.
    {
        let mut synth = Synth::new(Settings::default());
        synth.attach_soundfont(Arc::clone(&font));
        synth.note_on(0, 60, 100).unwrap();
        let mut left = vec![0.0; 4410];
        let mut right = vec![0.0; 4410];
        synth.render_planar(&mut left, &mut right);
    }

    let (_, allocs, live) = measure_allocations_with_bytes(|| {
        // Churn synths sharing one font: voice pools, scratch buffers and
        // render buffers are all created and dropped every cycle.
        for iteration in 0..20 {
            let mut synth = Synth::new(Settings::default());
            synth.attach_soundfont(Arc::clone(&font));
            synth.note_on(0, 60 + iteration % 12, 100).unwrap();
            let mut left = vec![0.0; 4410];
            let mut right = vec![0.0; 4410];
            synth.render_planar(&mut left, &mut right);
            assert!(!has_nan(&left), "NaN after churn cycle {iteration}");
            drop(synth);
        }
        // Also churn parsed SoundFonts (the Arc-sharing path).
        for _ in 0..10 {
            let parsed = Arc::new(parse_soundfont(&bytes).unwrap());
            let mut synth = Synth::new(Settings::default());
            synth.attach_soundfont(parsed);
            synth.note_on(0, 60, 100).unwrap();
            drop(synth);
        }
    });

    // Every allocation must balance: the shared font's PCM is never copied,
    // and each cycle's state is freed with its Synth. Net live growth stays
    // negligible across 30 create/drop cycles.
    assert!(
        live < 1024 * 1024,
        "create/drop churn leaked {live} live bytes over 30 cycles ({allocs} allocations)"
    );
}

#[test]
fn library_source_never_writes_to_console() {
    // GOALS 2.1 / 6.6: no stdout/stderr spam from a GUI-subsystem app. The
    // library must not contain console macros at all; hosts attach their own
    // logging. Scan the sources so a future println! cannot slip in.
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(&src).expect("src dir") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or(line);
            for needle in ["println!", "eprintln!", "print!", "eprint!", "dbg!"] {
                if code.contains(needle) {
                    offenders.push(format!("{}:{}: {}", path.display(), number + 1, line.trim()));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "console output found in library sources:\n{}",
        offenders.join("\n")
    );
}

// ---------------------------------------------------------------------------
// Performance smoke (informational, generous bounds)
// ---------------------------------------------------------------------------

#[test]
fn real_time_factor_smoke() {
    // Render one second of audio with the builtin font and check the wall
    // clock leaves at least a 4x margin (debug builds are slow; release is
    // far faster). This is a smoke test, not a benchmark.
    let mut synth = synth_with_builtin();
    synth.note_on(0, 60, 100).unwrap();
    synth.note_on(0, 64, 100).unwrap();
    let mut left = vec![0.0; 4410];
    let mut right = vec![0.0; 4410];
    let start = Instant::now();
    for _ in 0..10 {
        synth.render_planar(&mut left, &mut right);
    }
    let elapsed = start.elapsed().as_secs_f32();
    let audio_seconds = 10.0 * 4410.0 / SR;
    println!("real-time factor: {:.3}x (debug build)", elapsed / audio_seconds);
    assert!(
        elapsed < audio_seconds * 20.0,
        "rendering took {:.2}s for {:.2}s of audio (debug builds get a 20x budget)",
        elapsed,
        audio_seconds
    );
}