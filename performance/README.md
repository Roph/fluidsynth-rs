# Performance

Wall-clock measurements for SoundFont decoding and stereo rendering. The tool loads a bank, schedules MIDI, and renders until the notes release. It discards the audio, so the render time is the synthesizer rather than the disk.

Use a release build. Debug builds print a warning and are not representative.

```bash
cargo run --release --bin performance -- --help

# SF3 Vorbis decode, then a short held chord
cargo run --release --bin performance -- \
  vendor/fluidsynth/sf2/VintageDreamsWaves-v2.sf3 --seconds 5

# one MIDI file, or every .mid file under a directory (the bank is decoded once)
cargo run --release --bin performance -- fonts/FluidR3_GM.sf2 data/aria-testset/midi
cargo run --release --bin performance -- fonts/FluidR3_GM.sf2 data/symphonic/beethoven-symphony5
```

`read` is the file load. `decode` is `Synth::load_soundfont` (SoundFont parse, PCM conversion, and SF3 Vorbis decode). `schedule` is `Synth::load_midi`. `render` is the `Synth::render` loop.

The realtime factor is audio duration divided by wall time. `14× realtime` means one second of audio took about 71 ms. The core percentage is the inverse: how much of one core that pace would use.

`--repeat N` renders again from a restarted synth and reports min, median, and max. `--max-audio` stops a long piece early. `--interpolation` and `--no-reverb`, `--no-chorus`, `--no-limiter` isolate the voice renderer from the effects. The block size is the number of frames passed to each `render` call; 64 is the default.
