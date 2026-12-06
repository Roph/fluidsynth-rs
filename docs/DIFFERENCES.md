# Differences from FluidSynth 2.6.3

This crate plays SoundFont 2, SF3, and DLS PCM with the same MIDI channel model FluidSynth uses. It is not a sample-for-sample copy of FluidSynth, and it is not a C library. The reference checkout is `vendor/fluidsynth` at commit `358eee51`. That tree is not compiled or translated into this crate.

## Same musical model

- SoundFont 2 zones, generators, and the default modulator set from section 8.4, including the positive velocity switch FluidSynth uses for the filter modulator
- 16-bit `smpl`, 24-bit `sm24`, and SF3 Vorbis decoded one stream per sample
- DLS Level 1 and 2 PCM: absolute articulators, curved MIDI-source connections, and LFO or envelope connections folded into generators
- AHDSR with a convex attack, two triangle LFOs, low-pass and high-pass, looping, exclusive class, and a short fade when a voice is stolen
- Interpolation: none, linear, 4-point cubic (the default), and 7-point windowed sinc
- Freeverb with room, damp, width, and level, plus a shorter plate tank
- Chorus with voice count, level, speed, depth, and a sine or triangle LFO
- A peak limiter on the stereo mix
- Channel messages, running status, sustain, sostenuto, soft pedal, portamento, mono, and legato
- Bank select in GM, GS, XG, and MMA styles. Channel 9 is drum bank 128
- RPN 0, 1, 2, and 5. NRPN data entry into generators
- GS sound controllers CC 71 through 75. CC 8 balance. CC 2 breath-to-attenuation, off unless enabled
- GM, GS, and XG reset, GS scale tuning, Scala `.scl` files, and GM master volume
- Standard MIDI files, including system-exclusive events and SMPTE timing, and sample-accurate scheduling
- Stereo samples linked by the SoundFont left/right sample type

## Sound that still differs

These are intentional. A render of the same font and MIDI will not match FluidSynth PCM.

| Topic | This crate | FluidSynth |
| --- | --- | --- |
| Filter | Cookbook biquad. High-pass is a mode switch | FluidSynth's own filter |
| Reverb | One Freeverb, plus a shorter plate tank | Freeverb, Dattorro, FDN, Lexicon-style, and Signalsmith |
| Chorus | One modulated delay, up to eight phase-offset voices | FluidSynth's chorus, including its own defaults for voice count and speed |
| Limiter | Gain follower that reacts on the sample that would clip | Lookahead limiter |
| Interpolator | 7-point windowed sinc | 7th-order sinc with FluidSynth's kernel |
| Envelopes | Attack is convex. Decay and release fall 100 dB over the generator time | FluidSynth's envelope curves |
| Modulator curves | 960 centibel concave and convex | Same family, not the same tables |
| Modulator cap | 64 per voice | FluidSynth's internal list is larger |
| DLS volume-envelope source | The volume envelope always drives amplitude. A connection that uses it as a source into pitch or the filter is not applied | FluidSynth can route that source |
| Output | Stereo `f32` | More output formats and per-effect buses |

CC 8 defaults to 64 (center). A positive balance attenuates the left channel in centibels, up to 960. CC 2 does nothing until `set_breath_to_attenuation(true)`; then 0 is 960 centibels quieter and 127 is unity. RPN 5 is cents of modulation-wheel depth (`data entry MSB * 100 + LSB`). The default is 50, which is the SoundFont vibrato modulator.

Reverb defaults are room 0.5, damp 0.2, width 1, level 1, which keep the previous fixed tank. Chorus defaults are one sine voice, 0.8 Hz, 4 ms, level 0.6.

## Not part of this library

These FluidSynth programs sit outside a SoundFont engine. This crate is `#![forbid(unsafe_code)]`, so they stay out.

- A C ABI or a drop-in `libfluidsynth.so`
- The interactive shell, the TCP command server, and LADSPA
- Operating-system audio and MIDI drivers. Call `render` from the host and feed MIDI with `handle_bytes`
- Multi-core voice rendering
- A shared sample cache or memory-mapped banks
- Bit-exact PCM

A DLS connection whose source is the volume envelope (EG1) and whose destination is pitch or the filter is not applied. The volume envelope itself still shapes amplitude.
