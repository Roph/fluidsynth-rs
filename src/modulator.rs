//! SoundFont modulators.
//!
//! A modulator maps one or two MIDI sources through a curve and adds the
//! scaled result to a generator. The default set is the one in SoundFont 2.01
//! section 8.4, with the velocity-to-filter secondary source kept positive.
//! That polarity is the behavior FluidSynth ships, and it is what the
//! widely used Kingston piano font was written against.

use crate::conv::{concave, convex};
use crate::gen::GEN_COUNT;

pub(crate) const MAX_MODS: usize = 64;

const CURVE_LINEAR: u16 = 0;
const CURVE_CONCAVE: u16 = 1;
const CURVE_CONVEX: u16 = 2;
const CURVE_SWITCH: u16 = 3;

/// MIDI values a modulator can read while a block is rendered.
pub(crate) struct ModInput<'a> {
    pub cc: &'a [u8; 128],
    pub key: u8,
    pub vel: u8,
    pub key_pressure: u8,
    pub pressure: u8,
    pub pitch_bend: u16,
    pub bend_range_cents: u16,
    pub tune_cents: f32,
    pub soft: bool,
    /// Extra attenuation from CC 2 when breath-to-attenuation is enabled.
    pub breath_cb: f32,
    /// RPN 5 modulation depth in cents. The default vibrato wheel is 50.
    pub mod_depth: f32,
    pub gen_offset: &'a [f32; GEN_COUNT],
    pub scale: &'a [f32; 12],
}

pub(crate) static ZERO_OFFSET: [f32; GEN_COUNT] = [0.0; GEN_COUNT];
pub(crate) static ZERO_SCALE: [f32; 12] = [0.0; 12];

#[derive(Clone, Copy, Debug)]
pub(crate) struct Modulator {
    pub src1: u16,
    pub src2: u16,
    pub dest: u8,
    pub amount: f32,
}

impl Modulator {
    fn identical(&self, other: &Modulator) -> bool {
        self.src1 == other.src1 && self.src2 == other.src2 && self.dest == other.dest
    }

    pub(crate) fn eval(&self, input: &ModInput<'_>) -> (u8, f32) {
        let primary = map_source(self.src1, input);
        let secondary = if self.src2 == 0 {
            1.0
        } else {
            map_source(self.src2, input)
        };
        (self.dest, self.amount * primary * secondary)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ModList {
    items: [Modulator; MAX_MODS],
    len: u8,
}

impl ModList {
    pub(crate) fn defaults() -> Self {
        let mut list = Self {
            items: [Modulator {
                src1: 0,
                src2: 0,
                dest: 0,
                amount: 0.0,
            }; MAX_MODS],
            len: 0,
        };
        // SoundFont 2.01 §8.4. The packed source word is:
        // index in bits 0-6, CC flag in bit 7, negative in bit 8,
        // bipolar in bit 9, curve type in bits 10-15.
        let specs = [
            // Velocity to initial attenuation, concave, negative. Amount 960 cB.
            (pack(2, false, true, false, CURVE_CONCAVE), 0, 48, 960.0),
            // Velocity to filter cutoff. Secondary source is a positive switch,
            // so the depth is inactive below velocity 64.
            (
                pack(2, false, true, false, CURVE_LINEAR),
                pack(2, false, false, false, CURVE_SWITCH),
                8,
                -2400.0,
            ),
            // Channel pressure to vibrato depth, 50 cents.
            (pack(13, false, false, false, CURVE_LINEAR), 0, 6, 50.0),
            // Modulation wheel (CC 1) to vibrato depth, 50 cents.
            (pack(1, true, false, false, CURVE_LINEAR), 0, 6, 50.0),
            // CC 7 volume to attenuation.
            (pack(7, true, true, false, CURVE_CONCAVE), 0, 48, 960.0),
            // CC 10 pan. Bipolar, amount 500 (center is about 0).
            (pack(10, true, false, true, CURVE_LINEAR), 0, 17, 500.0),
            // CC 11 expression to attenuation.
            (pack(11, true, true, false, CURVE_CONCAVE), 0, 48, 960.0),
            // CC 91 reverb send, in tenths of a percent.
            (pack(91, true, false, false, CURVE_LINEAR), 0, 16, 200.0),
            // CC 93 chorus send.
            (pack(93, true, false, false, CURVE_LINEAR), 0, 15, 200.0),
            // Pitch wheel, scaled by pitch-wheel sensitivity, into fine tune.
            // Amount 12700 cents makes a range of N semitones produce N*100 cents.
            (
                pack(14, false, false, true, CURVE_LINEAR),
                pack(16, false, false, false, CURVE_LINEAR),
                52,
                12700.0,
            ),
        ];
        for (src1, src2, dest, amount) in specs {
            list.insert(Modulator {
                src1,
                src2,
                dest,
                amount,
            });
        }
        list
    }

    pub(crate) fn insert(&mut self, modulator: Modulator) {
        if let Some(existing) = self.items[..self.len as usize]
            .iter_mut()
            .find(|item| item.identical(&modulator))
        {
            *existing = modulator;
            return;
        }
        if (self.len as usize) < MAX_MODS {
            self.items[self.len as usize] = modulator;
            self.len += 1;
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Modulator> {
        self.items[..self.len as usize].iter()
    }
}

pub(crate) fn shaped_source(index: u16, cc: bool, bipolar: bool, curve: u16) -> u16 {
    pack(index, cc, false, bipolar, curve)
}

fn pack(index: u16, cc: bool, negative: bool, bipolar: bool, curve: u16) -> u16 {
    let mut word = index & 0x7f;
    if cc {
        word |= 0x80;
    }
    if negative {
        word |= 0x100;
    }
    if bipolar {
        word |= 0x200;
    }
    word |= (curve & 0x3f) << 10;
    word
}

fn map_source(src: u16, input: &ModInput<'_>) -> f32 {
    let mut x = source_unit(src, input);
    if src & 0x100 != 0 {
        x = 1.0 - x;
    }
    let curve = (src >> 10) & 0x3f;
    let shaped = match curve {
        CURVE_CONCAVE => concave(x),
        CURVE_CONVEX => convex(x),
        CURVE_SWITCH => {
            if x >= 0.5 {
                1.0
            } else {
                0.0
            }
        }
        _ => x,
    };
    if src & 0x200 != 0 {
        shaped * 2.0 - 1.0
    } else {
        shaped
    }
}

fn source_unit(src: u16, input: &ModInput<'_>) -> f32 {
    let index = (src & 0x7f) as usize;
    if src & 0x80 != 0 {
        return input.cc[index] as f32 / 127.0;
    }
    match index {
        0 => 0.0,
        2 => input.vel as f32 / 127.0,
        3 => input.key as f32 / 127.0,
        10 => input.key_pressure as f32 / 127.0,
        13 => input.pressure as f32 / 127.0,
        14 => input.pitch_bend as f32 / 16383.0,
        16 => (input.bend_range_cents as f32 / 100.0) / 127.0,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(vel: u8, cc7: u8, bend: u16) -> ModInput<'static> {
        let cc = Box::leak(Box::new({
            let mut cc = [0u8; 128];
            cc[7] = cc7;
            cc[11] = 127;
            cc[10] = 64;
            cc
        }));
        ModInput {
            cc,
            key: 60,
            vel,
            key_pressure: 0,
            pressure: 0,
            pitch_bend: bend,
            bend_range_cents: 200,
            tune_cents: 0.0,
            soft: false,
            breath_cb: 0.0,
            mod_depth: 50.0,
            gen_offset: &ZERO_OFFSET,
            scale: &ZERO_SCALE,
        }
    }

    #[test]
    fn the_modulator_list_keeps_sixty_four() {
        let mut mods = ModList::defaults();
        while usize::from(mods.len) < MAX_MODS {
            let index = mods.len;
            mods.insert(Modulator {
                src1: u16::from(index) + 1,
                src2: 1,
                dest: 40,
                amount: 1.0,
            });
        }
        assert_eq!(usize::from(mods.len), MAX_MODS);
        mods.insert(Modulator {
            src1: 400,
            src2: 1,
            dest: 41,
            amount: 1.0,
        });
        assert_eq!(usize::from(mods.len), MAX_MODS);
    }

    #[test]
    fn full_velocity_and_volume_add_no_attenuation() {
        let mods = ModList::defaults();
        let input = input(127, 127, 8192);
        let mut attenuation = 0.0;
        for modulator in mods.iter() {
            let (dest, amount) = modulator.eval(&input);
            if dest == 48 {
                attenuation += amount;
            }
        }
        assert!(
            attenuation.abs() < 1.0,
            "full velocity and volume attenuated by {attenuation} cB"
        );
    }

    #[test]
    fn pitch_wheel_defaults_to_two_semitones() {
        let mods = ModList::defaults();
        let up = input(127, 127, 16383);
        let mut cents = 0.0;
        for modulator in mods.iter() {
            let (dest, amount) = modulator.eval(&up);
            if dest == 52 {
                cents += amount;
            }
        }
        assert!((cents - 200.0).abs() < 0.5, "bend cents were {cents}");
    }
}
