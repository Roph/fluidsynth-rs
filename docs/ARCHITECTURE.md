# Architecture

`fluidsynth-rs` is organized as the same pipeline FluidSynth uses, with Rust modules instead of the C split between `synth/`, `rvoice/`, `sfloader/`, and `midi/`.

```text
MIDI message
    │
    ▼
Channel  ── bank, program, CC, pitch bend, RPN
    │
    ▼
Preset search (last loaded SoundFont wins, unless the channel is pinned)
    │
    ▼
Matching preset zones × matching instrument zones
    │
    ▼
Voice: sample oscillator, two envelopes, two LFOs, low-pass
    │
    ▼
Interleaved stereo f32 mix, scaled by Settings::gain
```

## Module map

| FluidSynth directory | Lines (C/headers) | Rust module | Role in this crate |
| --- | ---: | --- | --- |
| `src/synth/` | 16,041 | `synth.rs`, `voice.rs`, `channel.rs` | Note lifecycle, channel state, voice allocation |
| `src/sfloader/` | 7,141 | `sf2.rs` | `sfbk` parser and the in-memory bank |
| `src/rvoice/` | 4,754 | `voice.rs` | Envelopes, LFOs, filter, sample playback |
| `src/midi/` | 5,521 | `Synth::handle_midi` | Channel voice messages only |
| `src/utils/` | 8,539 | `conv.rs`, `error.rs`, `gen.rs` | Centibels, timecents, generator defaults |
| `src/drivers/` | 11,804 | example WAV writer | No audio device drivers yet |
| `src/bindings/` | 7,776 | — | No shell, LADSPA, or C ABI yet |
| `src/*.c` (top level) | 1,917 | `lib.rs` | Crate entry point |

Counts are `wc -l` on `vendor/fluidsynth/src` `*.c` and `*.h` at commit `358eee51` (FluidSynth 2.6.3). The total is 63,493 lines. Generated sources under `src/gentables/` are C++ and are not in that total.

## Note-on

1. Resolve the channel's bank and program. Melodic bank comes from the selected bank style (GS uses CC 0). Channel 9 stays on bank 128 unless `program_select` sets another bank.
2. Search SoundFonts from the most recently loaded back to the first, or only the font pinned on the channel.
3. Keep preset zones whose key and velocity ranges contain the note, then instrument zones the same way. A zone with no `instrument` or `sampleID` generator is the global zone: its generators apply to the later zones.
4. Build the generator vector from SoundFont defaults, then absolute instrument generators, then additive preset generators. Preset zones cannot replace sample offsets, sample id, sample mode, root key, exclusive class, or forced key and velocity.
5. Install the ten default modulators, then instrument modulators, then preset modulators. A later modulator with the same sources and destination replaces the earlier one.
6. Fix sample addresses and both envelopes from that note-on state. Each render block re-evaluates modulators so volume, pan, and pitch bend move with the channel.

## Rendering

Each active voice, for every frame:

- Advance the volume and modulation envelopes. A finished volume envelope ends the voice.
- Advance both LFOs. Delay and frequency come from timecents and absolute cents (`8.176 Hz` at 0 cents).
- Read the current sample with linear interpolation. Loop mode 1 wraps for the whole note. Mode 3 wraps until release, then plays to the end.
- Pitch ratio is the sample rate correction times `2^(cents/1200)`. Cents include key scaling, coarse and fine tune, sample pitch correction, pitch bend (through the fine-tune modulator), both LFOs, and the modulation envelope.
- A biquad low-pass runs when the cutoff is below 18 kHz. The default cutoff (13,500 cents, about 20 kHz) stays open at normal sample rates.
- Pan is constant-power from -500 (left) to 500 (right). Attenuation is in centibels, converted with `10^(-cB/200)`.

The mix is multiplied by `Settings.gain` (default `0.2`, matching FluidSynth) and written as interleaved stereo. The frame loop is scalar. [SIMD.md](SIMD.md) describes a later split of that loop into short straight runs so a width-4 kernel can run on native SSE2 or NEON and on an optional wasm SIMD128 build.

## Threads and allocation

`Synth` has no internal lock. Call it from one thread, or wrap it in a mutex. Loading a SoundFont allocates. `note_on` copies modulators into a fixed 48-slot list on a voice that was created with the synth, so starting a note does not allocate. A SoundFont with more than 48 non-identical modulators on one zone keeps the first 48.

Voice stealing prefers a voice that is already releasing, then the quietest voice. The stolen voice is cut on the next overwrite, which can click. A short fade belongs with the effects work.
