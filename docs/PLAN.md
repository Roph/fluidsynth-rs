# Implementation plan

The goal is a Rust SoundFont synthesizer that can play the same banks and MIDI channel messages FluidSynth plays, with an idiomatic Rust API rather than a C-compatible ABI. Work is ordered so each phase leaves `cargo test` green and does not depend on a private copy of FluidSynth internals.

Reference tree: `vendor/fluidsynth`, FluidSynth 2.6.3, commit `358eee517847807e81826f54d0f6d4dc63179e57`.

The feature map is in [ROADMAP.md](ROADMAP.md). What still differs from FluidSynth is in [DIFFERENCES.md](DIFFERENCES.md).

## Phase 1 — SoundFont voice (done)

The crate can load an `sfbk` file, apply zones and default modulators, and render stereo frames.

- Settings, error type, and the public `Synth` API
- Generator table (indices 0 through 58) and centibel / timecent / cents conversions
- SoundFont 2 parser for `INFO`, `sdta/smpl`, and `pdta`
- Default modulator set from SoundFont 2.01 section 8.4
- Channel state: note on/off, CC, program change, pitch bend, RPN 0, sustain, all-notes-off, all-sound-off
- Voice: linear sample playback, loop modes, AHDSR, two LFOs, low-pass, pan, exclusive class, polyphony
- Tests for pitch, velocity, pan, key range, drum bank, pitch bend, and the sustain pedal
- `examples/render_chord.rs` writes a WAV file

## Phase 2 — Effects and playback quality (done)

- Freeverb reverb and a chorus, fed by the reverb and chorus send generators
- Output limiter
- 4-point interpolation, with linear, nearest, and 7-point sinc selectable
- Short fade when a voice is stolen

## Phase 3 — MIDI file and scheduler (done)

- Standard MIDI file reader for type 0 and type 1
- `Synth::schedule` places channel messages on the render clock

## Phase 4 — Real-time output

The library call is `Synth::render`. Hosts that need a device callback wrap `Synth` in a mutex and call `render` from the audio thread. JACK, ALSA, CoreAudio, and WASAPI drivers are not part of this crate.

## Phase 5 — More sample formats (done)

- 24-bit `sm24` merged into each sample
- SF3 Vorbis, decoded per sample at load time
- DLS PCM wave pools, regions, absolute articulators, and linear MIDI-source connections

## Phase 6 — Parity against FluidSynth

- Render the same MIDI file and SoundFont with FluidSynth and with this crate
- Compare RMS, onset time, and pitch, not sample-identical PCM
- Record every intentional difference in `docs/RISKS.md`

## Explicit non-goals

- A stable C ABI and a drop-in `libfluidsynth.so`
- LADSPA, the interactive shell, and the network server in `src/bindings/`
- Bit-exact output. The algorithm follows the SoundFont specification and General MIDI, and it will keep diverging wherever FluidSynth has chosen a compatibility quirk. Those quirks should be copied only when a real font depends on them, and the choice should be written down

## Suggested order of the next change

Phase 6 is the remaining measurement work: render one MIDI file through FluidSynth and through this crate, then record RMS, onset, and pitch in `docs/RISKS.md`.
