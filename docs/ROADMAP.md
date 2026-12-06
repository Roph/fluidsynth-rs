# Roadmap

This is the feature map against FluidSynth 2.6.3. The synthesizer rows are implemented and covered by tests. The last section is intentionally not part of this crate.

## SoundFont playback

| Feature | Status |
| --- | --- |
| SoundFont 2 presets, zones, generators, modulators | Done |
| 16-bit `smpl` and 24-bit `sm24` | Done |
| SF3 Vorbis samples, one stream per sample | Done |
| DLS Level 1 / 2 PCM, articulator curves, and LFO or envelope connections | Done |
| Stereo linked samples | Done |
| ROM samples skipped | Done |
| Unload a loaded bank | Done |
| AHDSR, convex attack, two LFOs, low-pass and high-pass | Done |
| Linear, 4-point, and 7-point interpolation, plus nearest | Done |
| Loop, loop-until-release, exclusive class | Done |
| Voice-steal fade | Done |
| Default SoundFont modulators, 64 per voice | Done |

## Effects

| Feature | Status |
| --- | --- |
| Freeverb reverb, room and plate, with room, damp, width, and level | Done |
| Chorus with voices, level, speed, depth, and sine or triangle | Done |
| Output limiter | Done |

## MIDI

| Feature | Status |
| --- | --- |
| Channel voice messages, including key pressure | Done |
| Running status via `handle_bytes` | Done |
| Sustain, sostenuto, soft pedal | Done |
| All-sound-off, all-notes-off, reset-all-controllers | Done |
| Bank select GM / GS / XG / MMA, drum channel 9 | Done |
| RPN 0, 1, 2, and 5 (bend range, fine, coarse, modulation depth) | Done |
| GS CC 71–75 on new and sounding notes, CC 8 balance, optional CC 2 breath | Done |
| GS scale tuning and Scala `.scl` import | Done |
| GM master volume system exclusive | Done |
| NRPN data entry into generators | Done |
| Mono mode, legato, portamento | Done |
| GM, GS, and XG reset | Done |
| Standard MIDI file player, including system exclusive and SMPTE timing | Done |
| Sample-accurate `schedule` on the render clock | Done |

## Out of scope

Host integration stays outside this crate. The sound differences that remain are listed in [DIFFERENCES.md](DIFFERENCES.md).

- A C ABI or a drop-in `libfluidsynth.so`
- The interactive shell, the TCP command server, and LADSPA
- Operating-system audio and MIDI drivers. Call `render` from the host callback and feed MIDI with `handle_bytes`
- Bit-exact PCM
- The other reverb engines (Dattorro, FDN, Lexicon-style, Signalsmith). This crate ships Freeverb and a shorter plate tank
- Multi-core voice rendering. SIMD inside the existing render thread is planned in [SIMD.md](SIMD.md), with the scalar build kept as the default and as the wasm baseline.
- DLS connections that use the volume envelope as a source into pitch or the filter
- A shared sample cache or memory-mapped banks
