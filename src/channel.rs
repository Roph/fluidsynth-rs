//! Per-channel MIDI state.
//!
//! Channel 9 is the General MIDI drum channel and looks up SoundFont bank 128
//! unless a caller selects another bank explicitly. Bank select follows the
//! GS convention used by FluidSynth: bank is the value of CC 0.

use crate::gen::GEN_COUNT;

#[derive(Clone, Debug)]
pub(crate) struct Channel {
    pub drum: bool,
    pub bank: u16,
    pub program: u8,
    /// When set, preset search uses only this SoundFont.
    pub font: Option<u16>,
    pub cc: [u8; 128],
    pub key_pressure: [u8; 128],
    pub pressure: u8,
    pub pitch_bend: u16,
    pub bend_range_cents: u16,
    pub tune_cents: f32,
    pub tune_fine: f32,
    pub tune_coarse: f32,
    pub gen_offset: [f32; GEN_COUNT],
    pub scale: [f32; 12],
    /// RPN 5, cents of modulation-wheel depth. 50 matches the default vibrato modulator.
    pub mod_depth: f32,
    pub mono: bool,
    pub rpn_select: bool,
    stack: [u8; 32],
    stack_len: u8,
}

impl Channel {
    pub(crate) fn new(drum: bool) -> Self {
        let mut cc = [0u8; 128];
        cc[7] = 100;
        cc[8] = 64;
        cc[10] = 64;
        cc[11] = 127;
        cc[71] = 64;
        cc[72] = 64;
        cc[73] = 64;
        cc[74] = 64;
        cc[75] = 64;
        cc[100] = 127;
        cc[101] = 127;
        Self {
            drum,
            bank: if drum { 128 } else { 0 },
            program: 0,
            font: None,
            cc,
            key_pressure: [0; 128],
            pressure: 0,
            pitch_bend: 8192,
            bend_range_cents: 200,
            tune_cents: 0.0,
            tune_fine: 0.0,
            tune_coarse: 0.0,
            gen_offset: [0.0; GEN_COUNT],
            scale: [0.0; 12],
            mod_depth: 50.0,
            mono: false,
            rpn_select: true,
            stack: [0; 32],
            stack_len: 0,
        }
    }

    pub(crate) fn push_key(&mut self, key: u8) {
        self.remove_key(key);
        if (self.stack_len as usize) < self.stack.len() {
            self.stack[usize::from(self.stack_len)] = key;
            self.stack_len += 1;
        }
    }

    pub(crate) fn remove_key(&mut self, key: u8) {
        let mut write = 0;
        for read in 0..usize::from(self.stack_len) {
            if self.stack[read] != key {
                self.stack[write] = self.stack[read];
                write += 1;
            }
        }
        self.stack_len = write as u8;
    }

    pub(crate) fn top_key(&self) -> Option<u8> {
        if self.stack_len == 0 {
            None
        } else {
            Some(self.stack[usize::from(self.stack_len) - 1])
        }
    }
}
