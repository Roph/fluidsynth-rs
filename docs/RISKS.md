# Risks

This rewrite is usable for SoundFont 2 playback. It is not a substitute for FluidSynth yet. The risks below are the ones that change what a caller should trust.

## License boundary

`vendor/fluidsynth` is FluidSynth, LGPL-2.1. This crate is MIT and is not a derivative work created by translating those C files. The vendor tree is there so the module split, default settings, and known compatibility choices can be checked. Do not copy FluidSynth sources into `src/`, and do not link the vendor library into this crate. If a later change needs a FluidSynth behavior that is only specified in their source and not in the SoundFont or MIDI specs, reimplement the behavior and name the reason in this file.

The velocity-to-filter default modulator is one such choice. SoundFont 2.01 describes the secondary velocity source as negative. FluidSynth ships it as a positive switch so fonts written against that behavior (notably Kingston Piano) keep their brightness curve. This crate follows FluidSynth there, because the goal is to play those fonts.

## Not bit-exact

The same note, font, and MIDI stream will not produce the same PCM as FluidSynth. Known differences:

- The default interpolator is 4-point cubic. `Interpolation::Sinc7` is a windowed sinc, not FluidSynth's 7th-order kernel
- A cookbook biquad instead of FluidSynth's filter. High-pass is available as `FilterMode::HighPass`
- Freeverb, with a shorter plate tank. FluidSynth also ships Dattorro, FDN, Lexicon-style, and Signalsmith reverbs
- The limiter is a fast gain follower, not FluidSynth's lookahead limiter
- Attack follows the SoundFont convex curve. Decay and release fall 100 dB over the generator's time
- Modulators use the 960 centibel concave and convex curves
- At most 64 modulators are kept per voice

The full list, including controllers that match and host features that stay out, is in [DIFFERENCES.md](DIFFERENCES.md).

## Real-time use

`note_on` does not allocate. `render` keeps its effect buffers and grows them only when a caller asks for a longer block than any previous block. `load_soundfont` allocates, and SF3 or DLS decoding can take a noticeable amount of time. There is no lock inside `Synth`. A callback that calls `render` while another thread calls `note_on` is a data race. Put the synth behind a mutex, or keep both calls on one thread.

A stolen voice fades out over 64 frames while the new note fades in. The default polyphony is 256.

## Format coverage

SoundFont 2 uses 16-bit `smpl`, extended by `sm24` when that chunk is present. SF3 Vorbis streams are decoded at load. DLS files are accepted when they contain PCM wave-pool data. Absolute articulators and linear connections from velocity, key, pitch bend, and MIDI controllers are applied. LFO and envelope sources, and DLS transform curves, are not. ROM samples (sample type bit 0x8000) are skipped because the file does not contain their audio.

Malformed banks return `Error::SoundFont`. A bank that parses but points a zone at a missing sample skips that zone at note-on instead of failing the whole file.

## MIDI coverage

`handle_midi` accepts one channel message. `handle_bytes` tracks running status and system-exclusive messages for GM, GS, and XG reset, GS scale tuning, and GM master volume. NRPN data entry adds an offset to the selected generator. RPN 0, 1, 2, and 5 set bend range, fine tune, coarse tune, and modulation depth. `load_scala` applies a Scala file to one channel. `load_midi` queues a Standard MIDI file onto the render clock, including system-exclusive messages. SMPTE division is timed in frames. A division of 29 means 29.97 frames per second.

Channel 9 is always the drum channel and does not follow CC 0. A file that puts drums on another channel, or melodic instruments on channel 9, will look up the wrong bank until the caller uses `program_select`.

## Numerical and perceptual risks

- Default gain is 0.2 so a full arrangement has headroom. The limiter is on by default and holds the mix at full scale; turn it off with `Synth::set_limiter` when the host does its own limiting
- A cutoff modulator rebuilds biquad coefficients per sample. That is stable for the Q range we clamp (0.5 to 20) but costs more CPU than a block-rate filter
- Denormals are not flushed. A voice that has finished is removed, which limits how long a tiny release tail can sit in the filter state
- The built-in sine font is a test instrument, not a musical one. It is not evidence that a piano SoundFont is tuned correctly; the pitch, velocity, pan, and bend tests are

## What would make the project unsafe to extend

- Pasting FluidSynth C into comments or Rust as a translation
- Claiming drop-in compatibility before phase 6 has a recorded comparison
- Adding `unsafe` for the audio path. The crate forbids unsafe code. [SIMD.md](SIMD.md) keeps that forbid through the width-4 work and waits for a profile before any kernel. An AVX2 dispatch module is the first place that forbid would be narrowed, and only after width 4 has been measured.
