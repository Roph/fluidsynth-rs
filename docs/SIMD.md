# SIMD

How this crate can use SIMD, and how the wasm build stays a normal scalar module. This is a plan. No SIMD code is in the tree yet. `src/lib.rs` still has `#![forbid(unsafe_code)]`, and `std::simd` (`portable_simd`, issue 86656) is unstable on rustc 1.99.1.

The numbers below that come from a machine are copied from [wasm_integration.md](wasm_integration.md). Ranges marked as estimates are expectations to check with `performance`, not measured speedups.

## Decisions

1. **The scalar voice loop stays the default and the reference.** Golden WAVs in `tests/reference/` are produced without a SIMD flag. A SIMD build is allowed to differ by a small absolute error, and it is tested against the scalar render of the same revision.

2. **The first kernel width is four `f32` lanes.** That matches SSE2 (the x86_64 baseline), NEON (the aarch64 baseline), and WebAssembly SIMD128. AVX2 (`f32x8`) is a later native-only step. The algorithm is written once at width 4 so the wasm kernel is the same math as the native one.

3. **WASM SIMD is a second compilation, selected by the page.** A `wasm32-unknown-unknown` module cannot ask at runtime whether SIMD128 is present. The default wasm build stays free of `v128`. An optional build passes `-C target-feature=+simd128` and `--features simd`. The page loads that file only after `WebAssembly.validate` accepts a module that contains a `v128` instruction. `wasm_demo` continues to ship the scalar module.

4. **The Cargo feature is not enough on wasm, and it must be harmless without the target feature.** `simd` enables the kernels. On wasm they compile only when `target_feature = "simd128"` is also set. `cargo check --target wasm32-unknown-unknown --lib` and the same command with `--features simd` both succeed with no `RUSTFLAGS`. The scalar fallback is what runs.

5. **`#![forbid(unsafe_code)]` stays through the width-4 work.** Explicit SIMD comes from a dependency with a safe API (`wide` is the candidate), or from loops LLVM can autovectorize. `core::arch` and an AVX2 function marked `#[target_feature]` need `unsafe` at the call site. That shows up only if width 4 has already paid for itself and width 8 is the next measurement. The unsafe stays in one dispatch module.

6. **One voice, four frames.** Voices stay an array of structs. The inner loop grows a straight run of frames for the voice that is already running. Rendering four voices in one register (struct-of-arrays) waits until the horizontal kernel is measured and still short of the goal. Loop wrap, note end, glide, and steal fades happen on different frames per voice, so a vertical kernel spends its time on masks.

7. **PCM stays `i16` for SoundFont 2.** A General MIDI bank is already the large allocation ([wasm_integration.md](wasm_integration.md) lists FluidR3 at 141 MiB of `smpl`). Widening the bank to `f32` doubles that and does not belong in a browser build. The kernel converts a few samples at the read. SF3 is already `Vec<f32>`. The `sm24` path (one extra byte per sample, assembled in `SoundFont::sample_at`) stays scalar until the 16-bit and float kernels exist.

8. **Do not copy FluidSynth's DSP sources.** Their shape is the useful part: `fluid_rvoice_dsp_interpolate_*` fills a dry buffer of `FLUID_BUFSIZE` (64) frames for one voice, with the phase increment held for that buffer, and the filter runs on the buffer afterwards. This crate reimplements that split in Rust. The vendor tree stays unlinked and untranslated, as in [RISKS.md](RISKS.md).

9. **No relaxed-simd, no `target-cpu=native` in the crate, no extra threads.** WebAssembly relaxed SIMD (`f32x4.relaxed_madd`) rounds differently across browsers. The library does not set `target-cpu`, because that changes codegen for every caller, including the scalar build. Multi-core voice rendering stays out of scope in [ROADMAP.md](ROADMAP.md). SIMD here is inside the one thread that already owns `Synth`.

## Where the time goes

`Synth::render` zeros the interleaved buffer, walks active voices in `render_span`, then runs reverb, chorus, and the limiter. MIDI events split the block into shorter spans, down to one frame.

Each active voice, in `Voice::render`, does this for every frame:

| Step | Code | SIMD shape |
| --- | --- | --- |
| Modulators, pan, static pitch, send levels | Once per span, before the frame loop | Already block-rate. Leave it scalar. |
| Volume and modulation envelopes | `Envelope::next` | Sustain is a constant. Decay and release are `level *= mul`, a short geometric run. Attack calls `convex` (`log10`) and is a short stage. |
| Two triangle LFOs | `Lfo::next` | An add and a clamp. Cheap next to the oscillator. |
| Pitch ratio | `cents_to_ratio` → `2^(cents/1200)` via `powf` | Called every frame, because the modulation envelope and both LFOs move the pitch. This is a strong candidate for a polynomial `exp2`, four lanes at a time. |
| Sample read | `interpolate` → `SoundFont::sample_at` | Default `Interpolation::Point4` reads four PCM points and evaluates a cubic. Each `sample_at` bounds-checks and converts `i16` (or walks `sm24`). `Sinc7` also calls `sin` seven times. |
| Filter | `Biquad::process` | Direct form I. Output `n` depends on outputs `n-1` and `n-2`. Four frames of one filter do not become four independent lanes. |
| Mix, reverb send, chorus send | Scalar adds into interleaved `f32` | A straight add of a finished block autovectorizes. The current loop does not, because the same loop can end the voice. |

`sample_at` on the default path is four checked loads per voice per frame. At 48 kHz and 32 voices that is about six million checks a second before the cubic arithmetic. The checks are correct. They also keep LLVM from vectorizing `interpolate`.

The published timings (one Intel Core Ultra 7 258V, release, 48 kHz, 4-point, effects on unless noted):

| Case | Where | Peak voices | Realtime |
| --- | --- | ---: | ---: |
| Vintage Dreams, 16 notes | native | 32 | 26× |
| Vintage Dreams, 16 notes | Node wasm | 32 | 8.9× |
| FluidR3 GM, 16 notes | native | 32 | 17× |
| Aegean, Beethoven 5 movement 1, first 30 s | native | 136 | 41× |

Wasm on that chord is about a third of the native realtime factor (8.9× against 26×). Width-4 SIMD cannot close that whole gap: the native machine has wider registers and a stronger out-of-order core, and the wasm run is Node rather than an `AudioWorklet`. A useful wasm result is a higher realtime factor on the same 32-voice chord, with the scalar module still loading on a browser that has no SIMD128.

Effects are mixed into those rows. The performance tool can already drop them (`--no-reverb`, `--no-chorus`, `--no-limiter`) and switch interpolators. The plan starts by publishing that split, because a Freeverb speedup and a voice speedup are different projects. At a handful of voices the eight combs can matter. At the Beethoven peak (136 voices) the voice loop dominates.

## What stays scalar

These depend on the previous sample, or they diverge per voice:

- The biquad. A parallel-IIR trick can emit four outputs of one filter. It changes the operation order and the rounding, and it is more code than the oscillator. The filter stays sample-by-sample. When the cutoff is open and resonance is the default, the scalar path can bypass `process` entirely. `Biquad::set_mode` currently keeps the low-pass enabled at the top of the band so resonance still scales the passband, so a bypass has to preserve that case or it changes the sound.
- The limiter. Gain reacts to the sample it is about to write.
- Chorus. One write head and a moving read head.
- Envelope attack, loop-end edge, voice steal fade, portamento arrival. They run for a few dozen frames and then the voice is in sustain, which is the bulk of a held note.
- `sm24` sample assembly.
- SoundFont parsing, Vorbis decode, and the MIDI scheduler. They are not the realtime loop. `lewton` stays as it is.

Reverb is eight independent combs plus four allpasses, per ear (`fx.rs`). The combs do not share a delay length, so they do not share a read index. Width-4 can still damp and feed back four combs at once, with four scalar loads into a register. Wasm SIMD128 has no gather instruction. That kernel is worth writing after the voice kernel, and only if the phase-0 split shows the tank taking a large share of a low-polyphony block.

## Feature flags and targets

```toml
[features]
default = []
simd = []
```

`default` stays empty. Callers who want the kernels opt in.

| Target | `simd` off | `simd` on, no extra rustflags | `simd` on, with the target feature |
| --- | --- | --- | --- |
| `x86_64` | scalar | SSE2 `f32x4`, always available | same, until an AVX2 kernel exists |
| `aarch64` | scalar | NEON `f32x4`, always available | same |
| `wasm32-unknown-unknown` | scalar | scalar | SIMD128 `f32x4` if built with `-C target-feature=+simd128` |
| `i686` and any target without SSE2, NEON, or SIMD128 | scalar | scalar | scalar |

The cfg that selects a kernel:

```text
all(
    feature = "simd",
    any(
        target_feature = "sse2",
        target_feature = "neon",
        all(target_arch = "wasm32", target_feature = "simd128"),
    ),
)
```

Native build:

```bash
cargo test --features simd
cargo run --release --features simd --bin performance -- fonts/FluidR3_GM.sf2 data/aria-testset/midi
```

Wasm builds, from `wasm_demo` or `--lib`:

```bash
# page default, and the CI check that must keep passing
cargo check --target wasm32-unknown-unknown --lib
cargo check --target wasm32-unknown-unknown --lib --features simd

# optional artifact
RUSTFLAGS="-C target-feature=+simd128" \
  cargo build --target wasm32-unknown-unknown --release --features simd
```

The second artifact is a different `.wasm` file. The worker URL chooses it. There is no `cfg` inside one module that switches on the browser. Enabling `simd128` in `.cargo/config.toml` for every wasm build would make the only module fail to validate on a host without SIMD. The repository does not do that.

`wide` (or a smaller helper with the same safe `f32x4` operations) is the width-4 implementation. Pulling it into the scalar wasm build is wasted code size. The dependency is optional:

```toml
[dependencies]
wide = { version = "0.7", optional = true }

[features]
simd = ["dep:wide"]
```

Gate the `use` on the cfg above, not only on the feature, so a wasm `simd` build without `+simd128` compiles and does not monomorphize the kernels. After the first simd128 `cdylib` link, compare size with the scalar `cdylib`. If the engine grows by more than about 30 KiB uncompressed, shrink the generic surface before going on. The 570 KiB figure in the wasm note included a 308 KiB SoundFont, so the engine itself is the smaller part of that file, and 30 KiB is visible.

Block length at the API stays whatever the host passes (64 in the performance tool, 128 in a worklet, 1024–4096 in `wasm_demo`). The kernel consumes four frames at a time and a scalar tail of 1–3 frames. A MIDI span of one frame never enters the kernel.

## Numerical contract

The scalar path is what `UPDATE_WAV_REFERENCES` records.

A SIMD render of the same MIDI, font, and settings must match that scalar render within an absolute error recorded in the SIMD test. Start the bound at `1.0e-4` per sample for `Interpolation::Point4` with the default filter, and tighten it if the kernels land closer. `Sinc7` gets its own bound once its coefficient table exists, because a table changes the scalar sound too and the golden files move in that same change.

Rules that keep the two paths close:

- Same polynomial for `exp2` and for the cubic, in the same order per lane. A lane is one frame, so four frames do not reduce into each other.
- Fused multiply-add is a shared choice. If the cubic uses `mul_add`, the scalar cubic uses `mul_add` as well, in the revision that updates the golden files. Wasm SIMD128 has no IEEE FMA. Relaxed madd is out, so the kernel uses separate multiply and add when it is built for wasm, and the native width-4 kernel uses the same separate operations.
- `SoundFont::sample_at` conversion stays `i16 as f32 / 32_768.0`.
- Denormal flush is a thread control register on x86 (`MXCSR`) and needs `unsafe`. Wasm has no equivalent. The SIMD flag does not turn flush-to-zero on. A voice that has finished is already removed, which is the current protection against a long denormal tail ([RISKS.md](RISKS.md)).

`cargo test` without `--features simd` remains the CI gate for the sound. `cargo test --features simd` adds the comparison against scalar. It does not rewrite `tests/reference/`.

## Plan

Each phase leaves `cargo test` green and leaves `cargo check --target wasm32-unknown-unknown --lib` green.

### Phase 0 — Split the existing timings

Use `performance` as it stands. Record min/median realtime for one font and one short MIDI, at block sizes 128 and 1024:

- default (4-point, reverb, chorus, limiter)
- `--no-reverb --no-chorus --no-limiter`
- `--interpolation linear` and `--interpolation sinc7`, effects off
- the same four rows under `wasm32` in Node, the way [wasm_integration.md](wasm_integration.md) already times a chord

Write the table into this file when it exists. Phase 3 starts only if the voice-only row is the large one, which is the expected result at 32 voices and up. If a low-voice row is dominated by reverb, phase 4 moves ahead of phase 3 for that profile.

Also sample the voice loop once (`perf` or `samply` on the release `performance` bin) and record whether `powf`, `sample_at`, the cubic, or `Biquad::process` is the hot instruction. That sample decides whether phase 1's `exp2` polynomial is the whole win.

### Phase 1 — Scalar changes that a SIMD port would otherwise hide

These are ordinary Rust, on by default, and they change bits, so they update the golden WAVs on purpose.

- A range-reduced `exp2` for `cents_to_ratio` and for the per-frame `cents_to_hz` inside the filter. Control-rate conversions can keep `powf`. Document the error against `powf` over the cents the voice actually uses (pitch modulation of a few hundred cents, filter cutoff from 1500 to 13500).
- A coefficient table for `Interpolation::Sinc7`, replacing `sinc_window`'s `sin` and `cos` on every tap. Seven taps over a 256-row table is the usual shape. This is also what makes a later SIMD dot product short.
- A single bounds check for a cubic neighborhood, then four unchecked reads, still in safe indexing via a subslice when the phase is away from the loop ends. The loop-end frames stay on `sample_at`.

Re-measure. If the target (a phone-class wasm chord, or 256 voices of 4-point) is already above the realtime budget, stop. The rest of the plan is for the case where this phase is not enough.

### Phase 2 — Make a straight run of frames

`Voice::render` today mixes oscillator, filter, and mix in one loop that can `break` when the envelope finishes or the phase passes the end. Split that, without changing the sound beyond phase 1:

1. Work out how many frames this voice can run before a loop wrap, a sample end, an envelope stage change, or the end of the MIDI span. Cap that run at 64 frames so the scratch stays on the stack. `note_on` still allocates nothing.
2. On a sustain run with a static filter (`filter_static` is already computed), write dry oscillator frames into `[f32; 64]`, run the biquad in a second loop, then apply amplitude, pan, and sends in a third loop.
3. Decay and release can fill amplitude for the run as `level * mul^k` before the mix loop. Attack, delay, and hold stay in the current sample loop.
4. The one-frame remainder uses today's loop.

This is the FluidSynth buffer split, sized to the span the scheduler already computed. It is also the loop shape LLVM can autovectorize once `sample_at` is out of it. Autovectorization on wasm still requires the `simd128` target feature. With that feature off, the new loops are scalar and are the wasm default.

Listen to the generator WAVs and refresh the references in this phase if any sample moves.

### Phase 3 — Explicit `f32x4` kernels behind `simd`

Replace the body of the straight run when the cfg matches. The scalar run remains for the tail and for every build that does not match.

| Kernel | Lanes |
| --- | --- |
| `exp2` of the four dynamic pitch offsets | 4 cents in, 4 ratios out |
| Cubic (and linear) interpolation | 4 frames of one channel. Load a short `i16` window, widen, dot with the cubic weights. Left and right of a linked stereo sample are two calls; they share a ratio. |
| Mix into the interleaved bus | 4 stereo frames, or 8 `f32`s of left/right pairs |

The biquad, the sends' scalar multiply, and the envelope stage machine stay as they are. A reasonable expectation for this phase, to be replaced by the phase-0 method, is on the order of 1.3× to 2× on a voice-only 4-point block, and less than that on a full mix with reverb. `Sinc7` should move more, because the table dots are wide and the `sin` calls are already gone. Wasm SIMD128 on the same kernel should land in that same band relative to scalar wasm, not relative to native AVX.

Tests:

- Scalar golden WAVs, feature off.
- With `--features simd`, render a few seconds and compare to a scalar `Synth` sample by sample, under the bound in the numerical contract.
- Both wasm `cargo check` lines from the table above, plus one `cargo build` with `+simd128` so the kernels are type-checked for that target.

### Phase 4 — Reverb combs, same flag

If phase 0 says so: store four comb states so the damp and the feedback multiply are width-4. Delay lines stay separate `Vec<f32>`s, because the lengths differ (1116, 1188, … at the 44.1 kHz tuning). Allpasses are a chain, each output feeding the next, so they stay scalar. Chorus and the limiter stay scalar.

### Phase 5 — Native AVX2, only after width 4 is measured

`is_x86_feature_detected!("avx2")` is safe to call. Entering an AVX2 function is `unsafe`. Add one module that holds that call, and keep the rest of the crate under `forbid(unsafe_code)` by allowing unsafe only in that module. The SSE2 kernel remains the fallback in the same binary, so a CPU without AVX2 still runs phase 3. Wasm does not get a width-8 path.

Skip this phase when the width-4 timings are already inside the budget. A second width is a second rounding path and a second test.

## Checks that define done

- `cargo test` passes with no features, and the reference WAVs still match the scalar engine.
- `cargo test --features simd` passes the absolute-error comparison on x86_64.
- `cargo check --target wasm32-unknown-unknown --lib` passes with and without `--features simd`, with no SIMD rustflags.
- A `+simd128` release build of the `cdylib` validates in Node, and the performance chord is re-timed next to the scalar wasm row.
- The simd128 engine is within about 30 KiB uncompressed of the scalar engine, or the extra size is written down here with a reason.
- `note_on` still does not allocate. The dry scratch is stack memory capped at 64 frames.

## Left alone

- Parsing, SF3 decode, and the MIDI file reader.
- A struct-of-arrays voice bank, unless phase 3 is still short of realtime at the polyphony that matters.
- Converting `smpl` to `f32` to make loads wider.
- Flush-to-zero, relaxed-simd, and `target-cpu=native` as crate defaults.
- Multi-core rendering and a shared `Synth` across workers.
- Linking or translating `vendor/fluidsynth/src/rvoice/`.
