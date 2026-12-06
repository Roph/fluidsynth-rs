# Playing MIDI in the browser

`fluidsynth-rs` can run inside a browser page. The library target builds for `wasm32-unknown-unknown`, takes a SoundFont and a MIDI file as bytes, and writes interleaved stereo `f32` frames. The page plays those frames with Web Audio.

[`wasm_demo`](../wasm_demo) is that page: a `cdylib` wraps [`Synth`](../src/synth.rs), a worker renders blocks, and the main thread plays them. This note is the map of how that page is put together. The piano-roll times come from [`midi_note_spans`](../src/midi.rs), which uses the same scheduler as [`Synth::load_midi`](../src/synth.rs).

`cargo check --target wasm32-unknown-unknown --lib` succeeds with rustc 1.99.1. The same sources also link as a release `cdylib` for that target. `lewton`, which decodes SF3 Vorbis, links with them. The crate forbids `unsafe` and does not link FluidSynth. `vendor/fluidsynth` stays out of the wasm module.

## What already fits

The browser path is the same one `examples/render_midi.rs` uses, with `fetch` or a file input in place of the disk:

| Step | Method | Browser note |
| --- | --- | --- |
| Create the engine at the context rate | `Synth::new` | Pass `audioContext.sampleRate`. The constructor may ignore a requested rate, so read the value back. |
| Load the bank from memory | `Synth::load_soundfont` | SF2, SF3, and DLS PCM. Returns a font id. |
| Queue a Standard MIDI file | `Synth::load_midi` | Events are stamped on the render clock, including system-exclusive and SMPTE timing. |
| Pull the next block | `Synth::render` | Replaces the buffer with left, right, left, right. The length must be even. |
| Know when the score ends | `Synth::scheduled_until` | Last queued frame. Notes can still be releasing after it. |
| Know when the tail is silent | `Synth::active_voices` | Stop after the last event once this returns 0. |
| Play another file on the same bank | `Synth::restart` | Clears voices, channels, and the queue. The SoundFont stays loaded. |

`note_on` does not allocate. `load_soundfont`, `load_midi`, and the first `render` of a new block size do. Load the bank and the score before the audio callback starts, and render one block of the callback size so the reverb and chorus send buffers grow outside the callback.

`Synth` has no lock. Keep it in one worker. [`docs/ARCHITECTURE.md`](ARCHITECTURE.md) describes the same single-owner rule for native audio.

A page that only wants one preset, with no MIDI file, can call `program_select` and then `note_on`. `builtin_sine_font` is enough to prove the wasm instance renders before a real bank is fetched. A MIDI file already contains program changes, so a file player leaves the channels unpinned. The default bank style is GS, and channel 9 is drum bank 128.

`SoundFont::name`, `preset_count`, and `presets` can fill a program list. The iterator borrows the font, so the wasm wrapper copies the names out into a JavaScript array.

## What the page has to supply

`load_soundfont_file` calls `std::fs::read`. That function is present on `wasm32-unknown-unknown` and fails at runtime, because the target has no filesystem. The library path never reads a path except that one method. Tests and both examples do, and they are not part of `--lib`.

There is no audio driver and no `wasm-bindgen` dependency. An `rlib` cannot be instantiated from JavaScript. The browser needs a separate crate:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
fluidsynth-rs = { path = ".." }
wasm-bindgen = "0.2"

[profile.release]
lto = "fat"
codegen-units = 1
opt-level = 3
panic = "abort"
```

Keep `wasm-bindgen` in that wrapper. The synthesizer crate then stays free of JavaScript types for native callers.

`u64` clocks become JavaScript bigints through wasm-bindgen. A `number` is exact for these clocks: one day at 48 kHz is about `4.1e9`, and JavaScript integers are exact through `2^53`. `Error` formats through `Display` into a string the page can show.

The wrapper in `wasm_demo` follows this shape:

```rust
#[wasm_bindgen]
pub struct WasmSynth {
    inner: Synth,
}

#[wasm_bindgen]
impl WasmSynth {
    #[wasm_bindgen(constructor)]
    pub fn new(sample_rate: f32) -> WasmSynth {
        WasmSynth {
            inner: Synth::new(Settings {
                sample_rate,
                ..Settings::default()
            }),
        }
    }

    pub fn load_soundfont(&mut self, bytes: &[u8]) -> Result<u32, JsValue> { /* ... */ }
    pub fn load_midi(&mut self, bytes: &[u8]) -> Result<usize, JsValue> { /* ... */ }
    pub fn render(&mut self, interleaved: &mut [f32]) { self.inner.render(interleaved); }
    pub fn scheduled_until(&self) -> Option<f64> { /* sample clock, or none */ }
    pub fn active_voices(&self) -> usize { self.inner.active_voices() }
    pub fn restart(&mut self) { self.inner.restart(); }
}
```

Build the demo with `wasm_demo/build.sh` (`cargo build` for `wasm32-unknown-unknown`, then `wasm-bindgen --target web`). Serve `wasm_demo/web` over HTTP. Opening the HTML as a file will not load the module.

[`.github/workflows/pages.yml`](../.github/workflows/pages.yml) runs that build on `main` and publishes `wasm_demo/web` with GitHub Pages, including `fonts/FluidR3_GM.sf2` so the page can offer that bank without an upload. The Pages source in the repository settings has to be GitHub Actions. The published site for this repository is <https://frett27.github.io/fluidsynth-rs/>.

A release `cdylib` of this crate, with fat LTO, `opt-level = 3`, `panic = abort`, and symbols stripped, was 570 KiB when it also embedded `VintageDreamsWaves-v2.sf2` (308 KiB). Gzipped, that file was 352 KiB. `wasm-opt` was not applied. Ship the engine as wasm and fetch the SoundFont beside it. A General MIDI bank is larger than the engine by two orders of magnitude.

## How the page plays a file

Web Audio wants planar channels. `render` writes interleaved stereo. The worklet splits each pair.

File playback can buffer, so the synthesizer should not live in `AudioWorkletProcessor.process`. That callback is 128 frames, which is 2.7 ms at 48 kHz, and a `memory.grow` while a SoundFont is parsing will hitch it. Own the `Synth` in a dedicated worker. Render 1024 or 2048 frames at a time, the same block size as `examples/render_midi.rs`, and post the interleaved block to an `AudioWorklet` that only copies from a ring into the 128-frame outputs.

```text
main thread
    fetch or <input type=file>  ->  ArrayBuffer of the .sf2 and the .mid
    post both to the worker (transfer the buffers)
worker
    WasmSynth::new(sampleRate)
    load_soundfont(sf2)          // allocate here
    load_midi(mid)
    render one block             // grow the send buffers here
    loop: render 1024 frames, post the Float32Array
AudioWorklet
    take 128 interleaved frames from the ring
    write outputs[0][0] and outputs[0][1]
```

`wasm_demo` renders 4096-frame blocks in that worker and schedules each one with an `AudioBufferSourceNode`. The blocks are short enough to start quickly, and the voice loop stays off the main thread. An `AudioWorklet` module still cannot import the wasm-bindgen package in every browser, so the demo does not use one.

The worker follows the example's stop rule. `load_midi` returns the event count and queues from the current sample clock. `scheduled_until` is the last event. Keep rendering until that frame has passed and `active_voices` is 0. If a release is still active eight seconds later, stop anyway, as `render_midi` does. `restart` before the next score so the clock returns to zero without parsing the bank again.

The worklet starts pulling after a few blocks are queued (on the order of 100 ms). That absorbs a slow frame without putting the voice loop on the main thread.

An `AudioContext` must be resumed from a click or a key press. Decode and font parsing belong to the worker that already holds the wasm instance, so the click handler only resumes the context and starts the pump.

Rendering the whole score into one `AudioBuffer` also works. Five minutes of stereo `f32` at 48 kHz is 110 MiB, and nothing is heard until the last frame is done. Movement 1 of the Beethoven file below is 301 seconds of scheduled events, so streaming is the better default.

Live keys and the Web MIDI API can later call `handle_midi` on this same worker. That is a second client of the synth. File playback does not need it. `load_soundfont` still stays off the audio pump.

## Memory

PCM stays in the `SoundFont` for the life of the synth. An SF2 `smpl` chunk is 16-bit, and the synth keeps it as `Vec<i16>`, so the steady cost is about the size of that chunk. `sm24`, when present, is one extra byte per sample. SF3 is decoded with `lewton` during `load_soundfont` into `Vec<f32>`, so the steady cost is the decoded audio, which is larger than the compressed file. Reverb and chorus delay lines are a few hundred kilobytes at 48 kHz.

These are the banks in this checkout:

| File | On disk | `smpl` chunk, kept as PCM |
| --- | ---: | ---: |
| `vendor/fluidsynth/sf2/VintageDreamsWaves-v2.sf2` | 0.3 MiB | 0.2 MiB |
| `fonts/FluidR3_GM.sf2` | 142 MiB | 141 MiB |
| `fonts/AegeanSymphonicOrchestra.sf2` | 194 MiB | 194 MiB |
| `fonts/MuseScore_General.sf2` | 206 MiB | 205 MiB |
| `fonts/SalamanderGrandPiano.sf2` | 1.2 GiB | 1.2 GiB |

wasm-bindgen copies a `Uint8Array` into wasm memory for the duration of `load_soundfont`, and the parser allocates the PCM while that copy is still alive. Peak is roughly the JavaScript buffer plus another copy of the file plus the PCM. Drop the JavaScript buffer after the call returns. The temporary wasm copy ends with the call. Budget about twice the file size inside the wasm heap during the load, and about one copy after it.

`FluidR3_GM`, Aegean, and MuseScore General fit a desktop browser if the wasm memory is allowed to grow past the default. They are a poor fit for a phone. `SalamanderGrandPiano` is about 1.2 GiB of PCM before the temporary copies, which is past what a page should load. A General MIDI bank of a few megabytes is the practical default when the audience is unknown.

Give the wasm memory room to grow into that peak. A fixed maximum near the default 16 MiB fails on the first real bank. Loading in the worker that owns the instance avoids sharing the memory with the worklet, so a `memory.grow` cannot invalidate a buffer the audio thread is reading. Cross-origin isolation and `SharedArrayBuffer` are unnecessary for this layout.

## Speed

Measured on one Intel Core Ultra 7 258V, eight cores, release builds, rustc 1.99.1. The wasm numbers are Node 22, which uses V8, the same compiler family as Chrome. They are not an `AudioWorklet` run, and they are not a phone. The wasm module used fat LTO, `opt-level = 3`, and `panic = abort`. Every case is 48 kHz stereo with the default 4-point interpolator, reverb, chorus, and limiter, except the one row that turns the effects off.

| Case | Where | Block | Peak voices | Realtime |
| --- | --- | ---: | ---: | ---: |
| Built-in sine, 16 notes | native | 128 | 16 | 42× |
| Vintage Dreams, 16 notes | native | 128 | 32 | 26× |
| Vintage Dreams, 16 notes | Node wasm | 128 | 32 | 8.9× |
| Vintage Dreams, 16 notes | Node wasm | 1024 | 32 | 9.2× |
| Vintage Dreams, linear, no reverb or chorus, 8 notes | native | 128 | 16 | 60× |
| FluidR3 GM, 16 notes | native | 128 | 32 | 17× |
| Aegean, 48 notes | native | 128 | 48 | 21× |
| Aegean plus Beethoven 5, movement 1, first 30 s | native | 2048 | 136 | 41× |

The Beethoven file (`data/symphonic/beethoven-symphony5/beethoven-symphony5-1.mid`, 86 KiB) queued 19,814 events and 301 seconds of score. Parsing Aegean after the 194 MiB file was already in memory took 0.07 s on this machine. Parsing FluidR3 the same way took 0.05 s. In the browser, copying the file into wasm dominates that parse.

At 8.9× realtime, 32 voices of Vintage Dreams used about a ninth of a 128-frame quantum in Node. The Beethoven render stayed well above realtime on native with a peak of 136 voices, averaged over the first 30 seconds rather than held at that peak for the whole window. A desktop page can render this score from a worker. A phone, a 256-voice climax, or `Interpolation::Sinc7` still has to be timed on that device. `Interpolation::Linear` with reverb and chorus off is the headroom switch, and it was more than twice as fast as the default on the small font.

The voice loop is scalar. This crate does not use SIMD. [SIMD.md](SIMD.md) is the plan for a width-4 kernel that stays off unless the crate is built with `--features simd`, and for a separate wasm artifact built with `-C target-feature=+simd128`. The default `wasm32-unknown-unknown` module stays free of `v128`.

## Build check

```bash
rustup target add wasm32-unknown-unknown
cargo check --target wasm32-unknown-unknown --lib
```

`--lib` is the target that matters. The examples read files and parse arguments, which is the native player, not the page.

## Out of scope for the wrapper

- Compiling `vendor/fluidsynth`. The wasm module is this crate only, under the MIT license. The vendor tree is LGPL-2.1 and is a reference checkout.
- A WASI or Emscripten filesystem so that `load_soundfont_file` can open a path. Pass bytes.
- Sharing one `Synth` across workers. There is no internal lock, and a borrowed `SoundFont` is not a message.
- Embedding a 100 MiB bank inside the `.wasm`. Fetch it, and cache it with the HTTP cache or the Cache API.
- Claiming the audio matches FluidSynth. The remaining sound differences are in [`DIFFERENCES.md`](DIFFERENCES.md).
