A minimized fork focusing only on synthesis and raw audio output, with shared sample memory for multiple discrete instances. Intended for use as the [new synth engine behind rSynth](https://github.com/Roph/rSynth/blob/main/src/synth/GOALS.md), due to full SF2 2.01 spec, SF3 and DLS support.

# fluidsynth-rs

A real-time SoundFont 2 synthesizer in Rust. It follows the same pipeline as [FluidSynth](https://www.fluidsynth.org/): load a `.sf2` bank, accept MIDI channel messages, start one voice per matching zone, and render interleaved stereo frames.

This crate is an original implementation of the SoundFont 2.01 model and General MIDI channel behavior. It does not wrap the C library and it is not a line-by-line translation of it. The upstream sources used as the architectural reference are checked out at `vendor/fluidsynth` (FluidSynth 2.6.3, commit `358eee51`, LGPL-2.1). That tree is not compiled into this crate.

**Live demo:** [frett27.github.io/fluidsynth-rs](https://frett27.github.io/fluidsynth-rs/) — load a SoundFont, play a MIDI file, and hear the synthesizer in the browser. The page includes a small piano library, grouped by composer, from [Aria-MIDI](https://github.com/loubbrad/aria-midi) (Louis Bradshaw and Simon Colton, [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/)). Those MIDI files are not covered by the MIT license of this crate.

## What works today

- SoundFont 2 and SF3 loading, including 24-bit `sm24`, stereo linked samples, and DLS PCM banks
- Preset and instrument zones, generators, and the default modulator set
- AHDSR envelopes, two LFOs, low-pass and high-pass, and nearest, linear, 4-point, and 7-point interpolation
- Looping, exclusive class, sustain, sostenuto, soft pedal, portamento, and mono mode
- Reverb (room and plate) and chorus, with level and modulation controls, and an output limiter
- Bank select in GM, GS (the default), XG, and MMA styles. Channel 9 uses drum bank 128
- MIDI files, including system exclusive and SMPTE timing, running status, GM/GS/XG reset, GS and Scala tuning, master volume, and sample-accurate scheduling
- Stereo `f32` rendering and a WAV example

## What this crate does not include

Device drivers, a C ABI, LADSPA, and the FluidSynth shell. The comparison with FluidSynth is in [docs/DIFFERENCES.md](docs/DIFFERENCES.md). The feature map is in [docs/ROADMAP.md](docs/ROADMAP.md). Risks are in [docs/RISKS.md](docs/RISKS.md).

## Browser demo

Try it at [frett27.github.io/fluidsynth-rs](https://frett27.github.io/fluidsynth-rs/). [`wasm_demo`](wasm_demo) plays a MIDI file with a SoundFont in the browser. The page selects Fluid R3 GM by default (`fonts/FluidR3_GM.sf2`, Frank Wen, MIT, stored with Git LFS) and can still open another bank from disk. A piano library grouped by composer is served from [`wasm_demo/web/midi`](wasm_demo/web/midi); `library.json` lists each file the page can download and play. Pushes to `main` that change the synthesizer, the demo, or that bank run [`.github/workflows/pages.yml`](.github/workflows/pages.yml), which builds the wasm module and publishes `wasm_demo/web` to GitHub Pages.

In the repository settings, set Pages → Build and deployment → Source to **GitHub Actions**. The deployment uses the `github-pages` environment.

## Build

```bash
cargo test
cargo run --example render_chord
cargo run --example render_chord -- /path/to/font.sf2 out.wav
cargo run --release --example render_midi -- /path/to/font.sf2 song.mid out.wav
cargo run --release --example render_midi -- /path/to/font.sf2 midis/ wavs/
cargo run --release --bin performance -- /path/to/font.sf2 song.mid
cargo run --release --bin performance -- /path/to/font.sf2 midis/
```

Decode and render timings are described in [performance/README.md](performance/README.md). A plan for SIMD, including a scalar wasm build and an optional SIMD128 build, is in [docs/SIMD.md](docs/SIMD.md).

The example with no arguments writes `out.wav` from the built-in sine preset (bank 0, program 0, root key 69). A real SoundFont plays C4, E4, and G4 on program 0. The built-in release lasts about two seconds, so voices can still be active at the end of the two-second example.

## Comparing renders

`cargo test --lib generator_wavs_match_references` renders one 16-bit stereo WAV for each SoundFont generator setting (pan, tune, attenuation, filter, vibrato, scale tuning, release, loop, velocity, pitch bend) plus a short note from `VintageDreamsWaves-v2.sf2`. Every run writes the latest files to `target/synth-wav/`. The test fails when those files differ from `tests/reference/`.

```bash
# listen to the latest render, or compare it with the saved reference
cmp tests/reference/baseline.wav target/synth-wav/baseline.wav
```

After an intentional synth change, listen to `target/synth-wav/` and replace the references:

```bash
UPDATE_WAV_REFERENCES=1 cargo test --lib generator_wavs_match_references
```

## Library sketch

```rust
use fluidsynth_rs::{Settings, Synth};

let mut synth = Synth::new(Settings::default());
let font = synth.load_soundfont_file("font.sf2")?;
synth.program_select(0, font, 0, 0)?;
synth.note_on(0, 60, 100)?;

let mut buffer = vec![0.0f32; 44100 * 2];
synth.render(&mut buffer);
```

`Synth` is single-threaded. Share it across threads with an external mutex. `note_on` does not allocate; loading a SoundFont does.

## License

The Rust code is MIT. See [LICENSE](LICENSE). `vendor/fluidsynth` stays under the FluidSynth LGPL-2.1 license and is a reference checkout only.
