//! Real-time SoundFont 2 synthesizer.
//!
//! `fluidsynth-rs` follows the same pipeline as [FluidSynth](https://www.fluidsynth.org/):
//! load a SoundFont, accept MIDI channel messages, start one voice per matching
//! instrument zone, and render interleaved stereo frames. The code is an original
//! Rust implementation of the SoundFont 2.01 model and General MIDI channel
//! behavior. It does not wrap or translate the FluidSynth C sources.
//!
//! The upstream tree used while designing this crate is checked out under
//! `vendor/fluidsynth` (FluidSynth 2.6.3, commit `358eee51`). That tree is
//! LGPL-2.1 and is not compiled into this crate.
//!
//! # Scope of this version
//!
//! Implemented: SoundFont 2 and SF3 loading, 24-bit `sm24`, DLS wave banks,
//! preset and instrument zones, the default modulator set, AHDSR envelopes,
//! two LFOs, low-pass and high-pass, linear, 4-point, and 7-point interpolation, looping,
//! exclusive class, sustain and sostenuto, portamento, mono mode, reverb,
//! chorus, a limiter, MIDI files, and a sample-accurate scheduler.
//!
//! Device drivers, a C ABI, LADSPA, and the interactive shell are out of scope.
//! What still differs from FluidSynth is written in `docs/DIFFERENCES.md`.
//!
//! # Threads
//!
//! [`Synth`] is single-threaded. Do not call it from a real-time audio callback
//! and a MIDI thread at the same time without external synchronization.
//! [`Synth::note_on`] and [`Synth::render`] do not allocate once the render
//! buffers have reached their steady size, and [`Synth::render_planar`]
//! produces the non-interleaved `(&mut [f32], &mut [f32])` buffers hosts such
//! as rSynth render per bus.
//!
//! # Sharing one SoundFont across many synths
//!
//! Parse a font once with [`parse_soundfont`](crate::SoundFont) (or
//! [`Synth::load_soundfont`] on a scratch synth), wrap it in an `Arc`, and
//! attach it to every instance with [`Synth::attach_soundfont`]. All synths
//! then share one decoded copy of the sample data; each keeps its own voice,
//! channel, and effect state. See `docs/RSYNTH_INTEGRATION.md` for the
//! rSynth 17-instance layout this supports.

#![forbid(unsafe_code)]

mod channel;
mod conv;
mod dls;
mod error;
mod fx;
mod gen;
mod midi;
mod modulator;
mod sf2;
mod synth;
mod voice;

#[cfg(test)]
mod wav_fixtures;

pub use error::Error;
pub use midi::{midi_note_spans, MidiNote};
pub use sf2::{encode_font, parse_soundfont, FontRecipe, PresetRef, SoundFont, ZoneMatch};
pub use synth::{BankSelect, ChorusParams, FilterMode, ReverbModel, ReverbParams, Settings, Synth};
pub use voice::Interpolation;

/// Build a small in-memory SoundFont with one loop-free sine preset.
///
/// Bank 0, program 0, root key 69 (A4) at 441 Hz. Useful for examples and for
/// trying the engine before pointing it at a real `.sf2` file.
pub fn builtin_sine_font() -> Vec<u8> {
    sf2::encode_font(&sf2::FontRecipe::builtin_sine())
}
