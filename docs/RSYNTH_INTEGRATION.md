# rSynth integration plan — `fluidsynth-rs` as the rSynth synthesis engine

Status: **Phase A implemented, Phase B landing, Phase C handed to Roph,
Phases D–E pending.** Requirements source: `rSynth/src/synth/GOALS.md`
(Roph). This document maps every GOALS requirement to the current state of
this fork, the work that closes it, and the test that proves it.

---

## 0. Key finding: this fork is pure Rust, not a C wrapper

GOALS.md §2.1 was written around a fork of the *crates.io* `fluidsynth-rs`
(`-sys` bindings around the C FluidSynth, vcpkg/pkg-config/GLib/libogg/
libsndfile, external `libfluidsynth*.dll`). The fork we are working from
(`Roph/fluidsynth-rs`, itself a fork of `frett27/fluidsynth-rs`) is an
**original pure-Rust implementation** of the SoundFont 2.01 model:

- no C sources, no build scripts, no `pkg-config`/vcpkg/MSYS2/GLib;
- the only dependency is `lewton` (pure-Rust Vorbis decoder) — SF3 support
  comes for free;
- `#![forbid(unsafe_code)]` across the crate;
- `cargo build --release --target x86_64-pc-windows-msvc` produces a binary
  whose only imports are Windows system DLLs (verified by
  `tests/windows_target.rs::built_executable_imports_only_system_dlls` and
  `windows/check_imports.ps1`).

**Consequence:** GOALS §2.1's hard constraints (zero external DLLs, zero
build prerequisites, static linking, no console spam) are satisfied *a
fortiori* — there is no C library to link. The remaining GOALS sections map
onto real work, tracked below. **Confirm with Roph** that the pure-Rust
route is the intended fork (the checkout strongly implies yes; the GOALS
text predates it).

What we lose versus C FluidSynth (and accept, per the fork's
`docs/DIFFERENCES.md`): bit-exact PCM parity, the alternate reverb engines,
and a few FluidSynth compatibility quirks. What we gain: the entire
distribution problem disappears, and the crate is already thread-safe by
construction (`Send + Sync`, no globals).

---

## 1. Requirements matrix

| GOALS | Requirement | Status | How it is closed |
| --- | --- | --- | --- |
| §2.1 | Standalone static Windows build, no external DLLs/prereqs | **Done** (pure Rust) | `windows_target.rs` PE import check + `windows/check_imports.ps1` for the final rSynth.exe |
| §2.1 | Silent log handler, no stdout/stderr | **Done** (no logging at all) | `rsynth_contract.rs::library_source_never_writes_to_console` scans `src/` for console macros; `windows_target.rs` asserts the example's piped stdio is empty |
| §2.2 | In-memory `.sf2`/`.sf3` loading, no temp files | **Done** | `load_soundfont(&[u8])`, `load_soundfont_file`, SF3 via lewton; tests `builtin_font_loads_from_bytes_and_renders_audio`, `from_file_loads_without_temp_files`, `sf3_loads_and_renders_nonzero_waveform` |
| §2.2 | `Arc<SoundFont>` shared across 17 synths, zero PCM duplication | **Done (Phase A)** | `Synth::attach_soundfont(Arc<SoundFont>)`; font slot is `Vec<Option<Arc<SoundFont>>>`; `SoundFont: Send + Sync`. Tests: `seventeen_synths_share_one_font_without_copying_pcm`, `shared_font_beats_independent_copies_on_memory`, `soundfont_is_send_sync_for_arc_sharing` |
| §2.2 | `Synth` is `Send` per instance | **Done** | each `Synth` owns voices/channels/effects; only the font is shared. Proven by `seventeen_synths_render_concurrently` (17 threads) |
| §2.3 | Planar `render(&mut [f32], &mut [f32])`, overwrite semantics | **Done (Phase A)** | `Synth::render_planar`; tests `planar_render_matches_interleaved`, `render_overwrites_buffers_rustysynth_style` |
| §2.3 | Zero allocation in render + MIDI dispatch, arbitrary block sizes (64…4096) | **Done (Phase A fix)** | `note_on` used to allocate a `Vec` per call (`collect_starts`); now reuses a per-synth scratch buffer. `render_planar` stages through a pre-sized scratch. Tests: `steady_state_midi_dispatch_does_not_allocate`, `steady_state_render_does_not_allocate` (counting `GlobalAlloc`), `block_boundaries_do_not_change_the_output` |
| §3.1 | Preset catalog (bank/patch/name) | **Done** | `presets()`, `preset_name`; test `preset_catalog_and_key_zones_match_the_bank` |
| §3.2 | Per-preset active key zones | **Done (Phase A)** | `SoundFont::preset_key_zones(bank, program)` — preset∩instrument ranges, sorted+merged |
| §3.3 | Zone/region inspection incl. attenuation | **Done (Phase A)** | `SoundFont::find_matching_zones(bank, program, key, vel) -> Vec<ZoneMatch>` with key/vel ranges, instrument id, sample id, combined initial attenuation (gen 48, dB). *Instrument names are not parsed by the SF2 reader yet* — see Phase E item E3 |
| §3.4 | Preset name lookup with bank-0 fallback | **Done (Phase A)** | `SoundFont::preset_name_with_fallback`; test `preset_name_lookup_falls_back_to_bank_zero` |
| §4.1 | `process_midi_message(channel, status, d1, d2)` incl. `0x90\|ch` forms | **Done (Phase A)** | `Synth::process_midi_message`; command nibble masked, explicit channel wins; test `process_midi_message_matches_typed_api` |
| §4.1 | `note_on` vel 0 = note off; targeted single-note release | **Done** | existing semantics; tests `note_on_zero_velocity_is_note_off`, `targeted_note_release_leaves_other_notes_sounding` |
| §4.1 | `note_off_all(immediate)` | **Done (Phase A)** | `Synth::note_off_all(bool)` + `all_sounds_off`/`all_notes_off`; tests `note_off_all_immediate_zeroes_voices` (voice pool == 0), `note_off_all_deferred_releases_naturally` |
| §4.1 | Bank select: ch9 → bank 128, CC0/CC32, `CC0 = 128` | **Done** | default `BankSelect::Gs` (bank = CC0), channel 9 pinned to bank 128 and ignores bank CCs — CC0/CC32 accept 0..=255 so rSynth's `CC0 = 128` convention works on any channel; tests `bank_select_cc0_128_reaches_drum_bank_on_channel_9`, `bank_select_modes_follow_their_documented_rules` (GM/GS/XG/MMA) |
| §4.1 | Missing presets → GM fallback (rustysynth parity) | **Done (Phase A)** | `locate_preset` falls back to (128, 0) for absent drum banks and (0, program) for absent melodic banks; test `missing_presets_fall_back_to_gm_like_rustysynth` |
| §4.1 | RPN 0 → ±24 semitone bend range | **Done** | RPN 0/1/2/5 handled; test `rpn0_sets_pitch_bend_range_to_24_semitones` measures the 4.0× frequency ratio by zero-crossing rate |
| §4.1 | `reset_controllers` without wiping bank/program | **Done (Phase A)** | `Synth::reset_controllers()` (all channels); per-channel CC 121 path shares the implementation; test `reset_controllers_keeps_bank_and_program` asserts bank+program survive and volume/expression return. Note: CC 91/93 reset to **0**, not rSynth's seeded 40/0 — rSynth re-sends its values after reset (migration note M3) |
| §4.2 | `set_gain` / `set_master_volume` + calibration vs rustysynth | **API done, number pending** | `set_master_volume` alias added (Phase A). The calibration *number* comes from `gain_calibration_vs_rustysynth`, which prints the RMS ratio table (rustysynth at rSynth's `HEADROOM_BOOST = 16.0` vs this crate at several gains); fill the multiplier into `MIGRATING_FROM_RUSTYSYNTH.md` once Roph's Windows run confirms it |
| §4.2 | Reverb/chorus toggles + params | **Done** | `Settings.reverb/chorus`, `set_reverb`/`set_chorus`, `ReverbParams`, `ChorusParams`, `set_reverb_model` |
| §4.2 | Interpolation None/Linear/4th/7th, default FourthOrder | **Done** | `Interpolation::{None, Linear, Point4, Sinc7}`, `Settings` default `Point4`; test `settings_defaults_match_the_rsynth_expectations` |
| §4.2 | ≥256 voices, graceful stealing | **Done** | `Settings.polyphony` default 256; test `polyphony_steals_gracefully_beyond_the_voice_pool` |
| §4.2 | `active_voice_count()` | **Done (Phase A)** | alias of `active_voices()` |
| §4.2 | Low-velocity (1..20) response documentation | **Pending** | Phase E item E2: measure the attenuation curve (the engine adds +80 cb on soft-pedal and clamps to 1440 cb; document where vel 1..20 lands vs rustysynth so rSynth knows whether `compute_zone_safe_velocity` still applies) |
| §6.1 | Static MSVC build + `dumpbin` clean | **Done** | cross-checked with `cargo check --target x86_64-pc-windows-msvc`; PE import check in `windows_target.rs`; `windows/check_imports.ps1` for the final exe. Note: Rust MSVC may import `vcruntime140.dll`; for strictly zero non-system DLLs build rSynth with `-C target-feature=+crt-static` (trade-off: bigger binary) |
| §6.2 | In-memory SF2 + SF3 load tests | **Done** | contract suite (skips real-bank tests gracefully when no font is discoverable) |
| §6.3 | 17-instance shared-memory + concurrency test | **Done** | RSS-delta + strong-count + identical-output tests, plus 17-thread concurrent render (Linux and Windows variants) |
| §6.4 | MIDI & spec verification (bank 128, RPN 0, note_off_all, reset) | **Done** | four dedicated contract tests above |
| §6.5 | Zone/preset metadata parity | **Done** | `preset_catalog_and_key_zones_match_the_bank` |
| §6.6 | Clean teardown, quiet logging | **Done** | `create_and_drop_many_synths_without_leaks_or_noise` (RSS-stable churn) + source scan for console macros |
| §6.7 | Migration notes | **Pending Phase D** | outline below (M1–M6) |

---

## 2. Phase A — adapter API (implemented in this branch)

Everything below is in `src/synth.rs`, `src/sf2.rs`, `src/lib.rs`, kept
`#![forbid(unsafe_code)]` and allocation-safe where GOALS demands it.

1. **Shared fonts** — `Synth` font slots became `Vec<Option<Arc<SoundFont>>>`;
   new `Synth::attach_soundfont(Arc<SoundFont>) -> u32` and
   `Synth::shared_soundfont(id) -> Option<Arc<SoundFont>>`. `parse_soundfont`
   is now exported so hosts parse once and share.
2. **Planar render** — `Synth::render_planar(&mut [f32], &mut [f32])` with
   rustysynth's overwrite semantics. Staged through a pre-sized (4096-frame)
   interleaved scratch; steady-state real-time use does not allocate. A
   future optimization can render planar natively inside `render_span`
   (removes one copy pass; not needed for correctness).
3. **MIDI contract** — `process_midi_message(channel, status, data1, data2)`
   (masked command, explicit channel wins, both `0x90` and `0x90|ch` forms),
   `note_off_all(immediate)`, `all_sounds_off()`, `all_notes_off()`,
   `reset_controllers()` (all channels; bank/program/font preserved),
   `active_voice_count()`, `set_master_volume()`.
4. **Real-time safety fix** — `note_on` allocated a fresh `Vec` of voice
   starts per call (and the crate docs claimed otherwise). Zone collection
   moved to a free `collect_starts` writing into a per-synth reused scratch
   buffer; the counting-allocator tests now enforce the zero-allocation
   contract for dispatch *and* steady-state rendering.
5. **Introspection** — `SoundFont::preset_name`,
   `preset_name_with_fallback` (bank-0 fallback), `preset_key_zones`
   (sorted, merged preset∩instrument key ranges), `find_matching_zones`
   (returns `ZoneMatch { key_range, velocity_range, instrument, sample_id,
   initial_attenuation_db }`), `instrument_count`.
6. **Test affordances** — `FontRecipe`/`encode_font` are public so hosts and
   tests can synthesize small banks in memory; `rustysynth` added as a
   dev-dependency *only* (never linked into the library) for the gain
   calibration parity test.
7. **SF3 stream trimming (bug found by the contract suite)** —
   `GeneralUser-GS.sf3` writes sample-header `end` offsets one byte past the
   true Ogg stream end, and lewton errors on trailing garbage after the EOS
   page instead of stopping cleanly, so the bank failed to load entirely.
   `ogg_stream_end` now walks the page structure and cuts each slice at the
   EOS page before decoding. Any SF3 with sloppy offsets benefits.
8. **Bank-select range + GM fallback (rustysynth parity)** — CC 0 and CC 32
   now accept the full `0..=255` range (all other controllers clamp to the
   MIDI-spec `0..=127`): rSynth's convention of sending `CC0 = 128` to
   select bank 128 was silently becoming bank 127. And `locate_preset` now
   mirrors rustysynth's fallback: a missing drum bank (≥ 128) resolves to
   the GM kit at (128, 0); a missing melodic bank resolves to (0, program).
   Exact matches still win across all fonts before any fallback is tried.

## 3. Phase B — Linux contract suite (`tests/rsynth_contract.rs`)

Runs on any platform; real-bank tests use `GeneralUser-GS.sf2/.sf3` when
discoverable (`RSYNTH_SF2`/`RSYNTH_SF3` env, else sibling
`../rSynth/assets`), else the builtin synthetic font (bank tests then skip
with a message). Covers the §2.2/§2.3/§3/§4/§6 items in the matrix above,
including:

- 17-synth fleet: `Arc::strong_count == 18`, attach-phase allocation budget
  (< 64 KB live for 17 attaches vs ~31 MB for one parse — thread-local
  byte-counting allocator, immune to the heap-reuse noise that makes RSS
  deltas meaningless inside one test process), identical output across
  instances, 17-thread concurrent 64-sample rendering;
- duplication contrast: 1 parse vs 17 attaches vs 3 independent parses
  (allocation bytes, not RSS);
- allocation-free dispatch + render under a counting `GlobalAlloc`;
- block-boundary determinism (one 8192-frame block == 64 × 128-frame blocks,
  sample-exact);
- pitch-bend range measured by zero-crossing rate (±24 semitones → 4.0×
  ratio; default ±2 semitones → 1.122×);
- gain calibration table vs rustysynth at `HEADROOM_BOOST = 16.0`.

The suite has already earned its keep: it caught two real engine bugs that
the fork's own tests missed — the SF3 trailing-garbage decode failure
(§2 item 7) and the `CC0 = 128` clamp (item 8) — plus one rustysynth
compatibility gap (missing-preset fallback, item 8). One suspected engine
bug turned out to be a test artifact: the builtin test font's 4 s sample
does not loop, so a full-up bend (4× read rate) consumes it after ~1 s of
real time; bend measurements must window inside that span (the suite now
renders 1 s and measures the middle quarter). Bend semantics themselves
were verified exact: CC 6 = 2/4/6/12/24 each give precisely +CC6 semitones
at full-up bend, matching rustysynth's `set_pitch_bend` model.

Run: `RSYNTH_SF2=... RSYNTH_SF3=... cargo test --test rsynth_contract`.

## 4. Phase C — Windows suite for Roph (`tests/windows_target.rs`, `windows/`)

`#![cfg(windows)]` (compiles to an empty binary elsewhere, so Linux CI still
type-checks it). Proves on the real target: PE imports are system-DLL-only
(std-only PE parser inside the test), the GUI-subsystem path writes nothing
to stdout/stderr, Unicode/spaced/deep paths load, 192 kHz with 64-sample
blocks keeps a sane real-time factor, the 17-instance fleet survives the
Windows thread pool, and the core MIDI contract holds. `windows/RUN_ON_WINDOWS.md`
has the exact commands; `windows/check_imports.ps1` re-checks the final
rSynth.exe without needing `dumpbin`.

**Windows validation results (Roph's run, 15 December 2026, at `e9177e5`):**
`rsynth_contract` passed 31/31 on `x86_64-pc-windows-msvc`, including the
gain-calibration sanity band and the zero-DLL PE import check — the engine
contract holds on the real target. The `--lib` suite is 35/38 with only the
three documented `vendor/fluidsynth` asset gaps (Risk 4 below). The first
`windows_target` run was 4/7; all three failures were in this branch's
test/example layer, not the engine: bus 16 is not a valid MIDI channel (the
fleet maps 17 buses onto the 16 channels each Synth owns), program 3 has no
preset in the built-in one-preset font (so the reset-persistence assertion
was inverted), and the example printed progress where GOALS 2.1/6.6 require
silence. Fixed in the same commit as this note: `bus % 16` channel mapping,
the inverted assertion replaced by a zero-start proof plus program restore,
and `render_chord` silent by default (`--verbose` opts in). Roph's tree
predates `6d92441` (the gen48 attenuation-unit fix); his re-run picks that
up plus the 32nd contract test.

## 5. Phase D — rSynth integration (on Windows, by Shea/Roph)

Checklist for `rSynth/src/midi_engine.rs` and friends:

1. Swap `use rustysynth::{...}` for `fluidsynth_rs::{...}` (path or git
   dependency on this fork).
2. `SoundFont` construction: `Arc::new(fluidsynth_rs::parse_soundfont(&bytes)?)`
   once per bank; keep the existing `Arc<SoundFont>` /
   `Option<Arc<SoundFont>>` fields — they now point at this crate's type.
   All 16 buses + the audition synth call `Synth::attach_soundfont(Arc::clone(&font))`.
3. `SynthesizerSettings::new(rate)` → `Settings { sample_rate: rate as f32, ..Settings::default() }`
   (defaults already match: 256 poly, GS bank select, Point4 interpolation).
4. Render calls: `synth.render(&mut ch_l, &mut ch_r)` →
   `synth.render_planar(&mut ch_l, &mut ch_r)` — same overwrite semantics.
5. MIDI calls map 1:1 (`process_midi_message`, `note_on`, `note_off`,
   `note_off_all(true)`, `reset_controllers`); note the i32 → u8 casts.
6. **M1 gain**: replace `set_master_volume(HEADROOM_BOOST)` with the
   calibrated `Settings.gain` / `set_gain` from the Phase B calibration
   table (rustysynth baseline = gain 1.0 × 16.0 boost).
7. **M2 bank select**: keep rSynth's `CC0`+`CC32` sends; the crate's default
   `BankSelect::Gs` uses CC0 only, which matches rSynth's bank convention.
   Channel 9 is pinned to bank 128 internally — rSynth's ch9 CC0=128 send is
   harmless. Do **not** switch to XG/MMA.
8. **M3 resets**: after any `reset_controllers()`, re-send rSynth's seed
   values (CC7=127, CC11=127, CC91=40, CC0/CC32 bank, program) — the crate
   resets CC 91/93 to 0 and CC 7 to 100 (MIDI spec defaults), not rSynth's.
9. **M4 velocity protection**: re-check `compute_zone_safe_velocity` against
   the Phase E low-velocity measurement; the crate's attenuation curve may
   make the boost unnecessary at vel 1..20.
10. **M5 limiter**: `Settings.limiter` defaults **on**; rSynth has its own
    per-track limiters. Decide per bus whether to disable the engine limiter
    (`limiter: false`) or keep both (recommended: keep the engine limiter on
    as a safety net, rSynth's as the trim stage — verify no double-limiter
    pumping in the calibration session).
11. Build `rSynth.exe`, run `windows/check_imports.ps1`, listen, and record
    results in `MIGRATING_FROM_RUSTYSYNTH.md` (§6.7).

## 6. Phase E — parity and tuning (after integration smoke)

- **E1** Fill the gain calibration number into the migration doc from the
  `gain_calibration_vs_rustysynth` table (both Linux and Roph's Windows run;
  they should agree within a few percent). Linux numbers, 15 December 2026
  (GeneralUser-GS, key 60 vel 100, CC7/CC11 = 127, program 0): rustysynth
  at rSynth's 16.0 headroom boost → RMS 0.848306; fluidsynth-rs at gain
  1.0 → RMS 0.016691 (ratio 0.0197, equivalent rustysynth boost 0.31).
  **Matching rSynth's current output level needs `Settings.gain` ≈ 51**
  (0.848306 / 0.016691 = 50.8). This supersedes the first same-day
  measurement (gain ≈ 72): the rSynth-parity harness (rSynth's introspection
  layer compiled against both engines, swept over all 287 GeneralUser
  presets × 128 keys × 7 velocities) caught a real divergence — the preset
  global-zone fold *added* the global zone's generators to every zone
  instead of treating them as defaults each zone's own values replace
  (rustysynth's `PresetRegion` fold). GeneralUser's piano global zone
  carries gen48 = 30 plus envelope values every layer restates, so the fork
  rendered the piano 3 dB quieter with summed envelope times. Preset zones
  now fold with `merge_absolute`, the instrument-zone path;
  `attenuation_reports_deci_bel_units` asserts the override-fold values
  (13.0/21.0 dB). Roph's Windows run passed the calibration sanity band
  without capturing the table; re-run with
  `cargo test --test rsynth_contract gain_calibration -- --nocapture` to
  record the Windows side.
- **E2** Document the low-velocity response (vel 1..20) and decide on
  `compute_zone_safe_velocity`.
- **E3** Parse instrument names (`inst` RIFF records) if the SF2 Explorer
  wants them; `ZoneMatch` currently exposes instrument index + sample id.
- **E4** SF3 load-time measurement: lewton decodes per sample at load; with
  one shared `Arc<SoundFont>` the 17-instance fleet pays it once — record
  the number for the rSynth loading screen.
- **E5** Optional: native planar rendering inside `render_span` (removes the
  de-interleave copy) and SIMD per `docs/SIMD.md`.

## 7. Risks and open questions

1. **Fork identity** (blocking, trivial): confirm with Roph that the
   pure-Rust fork is the intended target vs the C-bindings route GOALS §2.1
   describes. Everything above assumes pure Rust.
2. **Not bit-exact with FluidSynth**: intentional per `docs/DIFFERENCES.md`;
   rSynth users comparing against C-FluidSynth renders will hear differences
   on quirky banks. Phase 6 parity work (fork's `docs/PLAN.md`) covers RMS/
   onset/pitch comparison, not sample equality.
3. **VC runtime imports**: if `check_imports.ps1` flags `vcruntime140.dll`
   on the final exe and zero-DLL is a hard requirement, build with
   `-C target-feature=+crt-static`.
4. **Pre-existing suite gaps**: three repo tests need the `vendor/fluidsynth`
   reference fonts and one needs a `fluidsynth` binary on PATH; they fail on
   any checkout without those assets (also true before this branch) and are
   unrelated to the rSynth contract.
5. **Memory ceiling**: one shared GeneralUser decode is ~10² MB RSS; 17
   independent copies would be ~10³ MB. The contract tests enforce the
   shared layout, but rSynth must keep using one `Arc` per bank (custom
   channel fonts = one more decode each, by design).

## 8. Verification checklist → where it lives

| GOALS §6 item | Verified by | Platform |
| --- | --- | --- |
| 1. static build, clean `dumpbin` | `cargo check --target x86_64-pc-windows-msvc`; `windows_target.rs::built_executable_imports_only_system_dlls`; `windows/check_imports.ps1` | Linux (check) + Windows (Roph) |
| 2. in-memory SF2/SF3 load | `rsynth_contract.rs` load/render tests | any |
| 3. 17-instance sharing + concurrency | `seventeen_*` tests (RSS, strong count, identical output, threads) | any (Windows variant in `windows_target.rs`) |
| 4. MIDI/spec verification | `bank_select_*`, `rpn0_*`, `note_off_all_*`, `reset_controllers_*` | any |
| 5. zone/preset parity | `preset_catalog_and_key_zones_match_the_bank`, `preset_name_lookup_falls_back_to_bank_zero` | any |
| 6. teardown + quiet logging | `create_and_drop_many_synths_without_leaks_or_noise`, `library_source_never_writes_to_console`, `example_runs_silently_and_writes_its_wav` | any + Windows |
| 7. migration notes | this doc §5 + `MIGRATING_FROM_RUSTYSYNTH.md` (Phase D output) | Windows |