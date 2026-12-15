# Running the fluidsynth-rs validation suites on Windows

For Roph: these are the exact steps to validate the `fluidsynth-rs` fork as
the rSynth synthesis engine on `x86_64-pc-windows-msvc`. The crate is pure
Rust (`#![forbid(unsafe_code)]`, only dependency is `lewton`), so there is
**no vcpkg, no pkg-config, no MSYS2, no GLib, no CMake** — a stock Rust
MSVC toolchain is the only prerequisite.

## 1. Prerequisites

```powershell
# Any recent stable Rust with the MSVC toolchain:
rustup toolchain install stable
rustup target add x86_64-pc-windows-msvc   # only needed if cross-checking
```

Optional — point the suite at real banks (otherwise the built-in synthetic
sine font is used and the real-bank tests skip with a message):

```powershell
$env:RSYNTH_SF2 = "C:\path\to\rSynth\assets\GeneralUser-GS.sf2"
$env:RSYNTH_SF3 = "C:\path\to\rSynth\assets\GeneralUser-GS.sf3"
```

If the `rSynth` checkout sits directly beside this one
(`..\rSynth\assets\GeneralUser-GS.sf2`), the suite finds the banks
automatically and no environment variables are needed.

## 2. Run the suites

```powershell
# Everything: unit tests, feature tests, the cross-platform rSynth
# contract suite, and the Windows-target suite.
cargo test

# Just the Windows-target checks (PE imports, console silence, Unicode
# paths, 192 kHz real-time factor, 17-instance fleet):
cargo test --test windows_target

# Just the cross-platform engine contract (also runs on Linux/CI):
cargo test --test rsynth_contract
```

Expected: all tests pass. Two pre-existing tests in the repo
(`sf3_decodes_enough_audio_for_the_headers`,
`vintage_dreams_matches_the_fluidsynth_fixture`, and
`generator_wavs_match_references`) need the `vendor/fluidsynth` reference
fonts; they are skipped-or-fail only when that tree is absent, and are
unrelated to the rSynth integration. `compare_fluidsynth` needs a
`fluidsynth` binary on PATH and likewise skips/fails without it.

## 3. What each Windows check proves (GOALS.md mapping)

| Test | GOALS requirement |
| --- | --- |
| `built_executable_imports_only_system_dlls` | §2.1 zero external runtime DLLs — parses the PE import directory of the built test executable (same dependency set rSynth inherits) and fails on any `fluidsynth`/`glib`/`ogg`/`vorbis`/`sndfile`/`winpthread`/MinGW import. MSVC runtime DLLs are reported as warnings, not failures. |
| `example_runs_silently_and_writes_its_wav` | §2.1/§6.6 GUI-subsystem apps never write to stdout/stderr — runs the bundled `render_chord` example with piped stdio and asserts both streams are empty. |
| `unicode_and_spaced_paths_load_the_same_bank` | §2.2 `from_file` with Windows Unicode paths (spaces, CJK, accents). |
| `deep_directory_trees_load` | §2.2 long/deep path handling. |
| `real_time_factor_at_192khz_with_64_sample_blocks` | §1/§2.3 192 kHz sample rate with 64-sample ASIO-style blocks; prints the real-time factor. |
| `seventeen_shared_synths_render_on_windows` | §6.3 the 17-instance shared-font fleet under the Windows thread pool. |
| `core_midi_contract_holds_on_windows` | §4.1 panic/reset/program-persistence on the real target. |

The strict zero-DLL goal deserves one note: Rust MSVC executables may import
the VC runtime (`vcruntime140.dll` etc.) depending on toolchain defaults. If
the final rSynth.exe must carry *no* non-system DLL at all, build it with
`RUSTFLAGS="-C target-feature=+crt-static"` and re-run the checker below —
the trade-off is a slightly larger binary.

## 4. Checking the final rSynth.exe (after integration)

Once rSynth's `midi_engine.rs` is switched over to this crate, verify the
shipped binary the same way the contract suite verifies the test
executable, using the standalone checker (no `dumpbin`/VS developer prompt
needed):

```powershell
powershell -ExecutionPolicy Bypass -File windows\check_imports.ps1 `
    -ExePath target\x86_64-pc-windows-msvc\release\rSynth.exe
```

It prints every imported DLL and exits non-zero if any forbidden runtime
name appears. Cross-check with `dumpbin /dependents rSynth.exe` if the
Visual Studio tooling is available; both should list only
`KERNEL32.dll`, `USER32.dll`, and friends.

## 5. Reporting back

Paste the full `cargo test` output (or at least the summary lines and any
`WARNING:` lines from the PE check) so the gain-calibration numbers and the
migration notes can be finalized in `docs/RSYNTH_INTEGRATION.md`.