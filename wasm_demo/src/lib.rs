//! Browser bindings for [`fluidsynth_rs`].
//!
//! The page owns the audio device. This crate loads a SoundFont and a MIDI
//! file, renders interleaved stereo frames, and packs the note list the piano
//! roll draws. Those note frames use the same clock as [`Player::rewind`]
//! followed by rendering.

use fluidsynth_rs::{midi_note_spans, Settings, Synth};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Player {
    synth: Synth,
    sample_rate: f32,
    midi: Vec<u8>,
    events: usize,
    font_label: String,
}

#[wasm_bindgen]
impl Player {
    #[wasm_bindgen(constructor)]
    pub fn new(sample_rate: f32) -> Player {
        let sample_rate = usable_rate(sample_rate);
        Player {
            synth: Synth::new(settings(sample_rate)),
            sample_rate,
            midi: Vec::new(),
            events: 0,
            font_label: String::new(),
        }
    }

    /// Replace the loaded bank. A MIDI file already stored is queued again.
    pub fn load_soundfont(&mut self, bytes: &[u8]) -> Result<String, JsValue> {
        let mut synth = Synth::new(settings(self.sample_rate));
        let id = synth.load_soundfont(bytes).map_err(js_error)?;
        let font = synth
            .soundfont(id)
            .ok_or_else(|| JsValue::from_str("SoundFont did not stay loaded"))?;
        let label = format!("{} ({} presets)", font.name(), font.preset_count());
        if !self.midi.is_empty() {
            synth.load_midi(&self.midi).map_err(js_error)?;
        }
        self.synth = synth;
        self.font_label = label.clone();
        Ok(label)
    }

    /// Store a Standard MIDI file, queue it at sample zero, and return note spans.
    ///
    /// Each note is three `u32` values: start frame, end frame, then
    /// `key | (channel << 8) | (velocity << 16)`.
    pub fn load_midi(&mut self, bytes: &[u8]) -> Result<Vec<u32>, JsValue> {
        self.midi = bytes.to_vec();
        self.requeue()?;
        self.pack_notes()
    }

    pub fn render(&mut self, interleaved: &mut [f32]) {
        self.synth.render(interleaved);
    }

    pub fn rewind(&mut self) -> Result<(), JsValue> {
        if self.midi.is_empty() {
            self.synth.restart();
            self.events = 0;
            return Ok(());
        }
        self.requeue()
    }

    pub fn sample_clock(&self) -> f64 {
        self.synth.sample_clock() as f64
    }

    pub fn score_end(&self) -> f64 {
        self.synth
            .scheduled_until()
            .map(|frame| frame as f64)
            .unwrap_or(0.0)
    }

    pub fn active_voices(&self) -> usize {
        self.synth.active_voices()
    }

    pub fn events(&self) -> usize {
        self.events
    }

    pub fn font_label(&self) -> String {
        self.font_label.clone()
    }
}

impl Player {
    fn requeue(&mut self) -> Result<(), JsValue> {
        self.synth.restart();
        self.events = self.synth.load_midi(&self.midi).map_err(js_error)?;
        Ok(())
    }

    fn pack_notes(&self) -> Result<Vec<u32>, JsValue> {
        let notes = midi_note_spans(&self.midi, self.sample_rate).map_err(js_error)?;
        let mut packed = Vec::with_capacity(notes.len().saturating_mul(3));
        for note in notes {
            packed.push(saturate(note.start_frame));
            packed.push(saturate(note.end_frame));
            packed.push(
                u32::from(note.key)
                    | (u32::from(note.channel) << 8)
                    | (u32::from(note.velocity) << 16),
            );
        }
        Ok(packed)
    }
}

fn settings(sample_rate: f32) -> Settings {
    Settings {
        sample_rate,
        ..Settings::default()
    }
}

fn usable_rate(sample_rate: f32) -> f32 {
    if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
    } else {
        48_000.0
    }
}

fn saturate(frame: u64) -> u32 {
    u32::try_from(frame).unwrap_or(u32::MAX)
}

fn js_error(err: fluidsynth_rs::Error) -> JsValue {
    JsValue::from_str(&err.to_string())
}
