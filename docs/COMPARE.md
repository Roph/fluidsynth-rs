# Comparison list

Each row is one MIDI file rendered by FluidSynth and by this crate, with the same SoundFont, sample rate, gain, 4-point interpolation, and reverb and chorus turned off. The files land in `target/compare/<name>/fluidsynth.wav` and `target/compare/<name>/ours.wav`. `cargo test --test compare_fluidsynth` renders the list and checks the two files.

The installed renderer is the FluidSynth on `PATH`. This crate is not a sample copy of FluidSynth's filter or effects, so the check is the musical result: pitch, timing, loudness, and stereo placement.

## Synthesizer

| Case | What it checks |
| --- | --- |
| `a4_full` | Key 69, velocity 127, volume 127. Both play 441 Hz at the same level |
| `c4` | Key 60, velocity 100. Both play the same transposed pitch |
| `velocity_soft` | Velocity 40 is quieter than velocity 127 by the same ratio in both |
| `pan_left` | CC 10 = 0. Energy stays in the left channel |
| `pitch_bend` | Bend at full scale. Both rise two semitones |
| `note_off` | Note ends at the same sample, then both enter the release |
| `sustain` | CC 64 holds the note across note-off, then releases when the pedal lifts |
| `all_sound_off` | CC 120 cuts the note in both |
| `expression_zero` | CC 11 = 0. Both go quiet |

## MIDI files

| Case | What it checks |
| --- | --- |
| `tempo_change` | A tempo meta event moves the note-off to the same sample in both |
| `chord` | Three notes in one file. Same pitches and level |
| `running_status` | A track that omits the status byte on the second note. Both play both notes |
| `master_volume` | Master-volume system exclusive at zero. This crate stays silent. FluidSynth 2.4.8 does not apply that message |
| `drum_channel` | Channel 10 of Vintage Dreams. Both make a sound |
| `program_change` | Vintage Dreams program 0 and program 2. Each program matches across the two engines |

Shared settings: 44100 Hz, gain 0.5, 4-point interpolation, reverb off, chorus off, limiter off. The sine cases use the built-in sine SoundFont. The last two use `vendor/fluidsynth/sf2/VintageDreamsWaves-v2.sf2`.

Sine notes match in pitch and in the steady-level window (about 4% on A4). FluidSynth keeps rendering after the file ends, so its WAV is longer. `master_volume` is silent here and still sounds in FluidSynth 2.4.8, which does not apply the universal realtime master-volume message. The Vintage Dreams maracas note is the same hit, about 4 dB louder here; the filter kernels are not the same.
