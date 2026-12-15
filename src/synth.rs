//! Synthesizer: SoundFont stack, MIDI channel state, and stereo rendering.

use std::path::Path;
use std::sync::Arc;

use crate::channel::Channel;
use crate::dls;
use crate::error::Error;
use crate::fx::{Chorus, Limiter, Reverb};
use crate::gen::{self, FILTER_FC, SAMPLE_ID};
use crate::midi::{self, MidiParser};
use crate::modulator::{ModInput, ModList};
use crate::sf2::{self, SoundFont};
use crate::voice::{Interpolation, Voice};

/// Low-pass is the SoundFont filter. High-pass uses the same cutoff generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FilterMode {
    #[default]
    LowPass,
    HighPass,
}

/// How CC 0 and CC 32 select a SoundFont bank.
///
/// FluidSynth's default is [`BankSelect::Gs`]. Channel 9 stays on bank 128
/// (the General MIDI drum bank) and does not follow these messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BankSelect {
    /// Ignore bank select. Melodic channels stay on bank 0.
    Gm,
    /// Bank is the CC 0 value.
    #[default]
    Gs,
    /// Bank is the CC 32 value.
    Xg,
    /// Bank is `CC 0 * 128 + CC 32`.
    Mma,
}

/// Construction parameters for [`Synth`].
#[derive(Clone, Debug)]
pub struct Settings {
    /// Output sample rate in Hertz.
    pub sample_rate: f32,
    /// Maximum number of voices sounding at once.
    pub polyphony: usize,
    /// Number of MIDI channels. General MIDI uses 16, with channel 9 as drums.
    pub channels: usize,
    /// Linear gain applied to the mix. FluidSynth's default is `0.2`.
    pub gain: f32,
    /// Bank-select convention.
    pub bank_select: BankSelect,
    /// Sample interpolation. [`Interpolation::Point4`] is the FluidSynth default.
    pub interpolation: Interpolation,
    /// Built-in reverb, fed by the reverb-send generator and CC 91.
    pub reverb: bool,
    /// Built-in chorus, fed by the chorus-send generator and CC 93.
    pub chorus: bool,
    /// Peak limiter on the stereo mix.
    pub limiter: bool,
    /// High-pass instead of the SoundFont low-pass.
    pub filter: FilterMode,
    /// CC 2 adds attenuation, the way a breath controller does when the
    /// FluidSynth setting is turned on. Off by default, so CC 2 is ignored.
    pub breath_to_attenuation: bool,
}

/// Freeverb controls. `room` 0.5, `damp` 0.2, `width` 1, and `level` 1 match
/// the historical fixed tank.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReverbParams {
    pub room: f32,
    pub damp: f32,
    pub width: f32,
    pub level: f32,
}

impl Default for ReverbParams {
    fn default() -> Self {
        Self {
            room: 0.5,
            damp: 0.2,
            width: 1.0,
            level: 1.0,
        }
    }
}

/// Which delay tank the reverb uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ReverbModel {
    /// The standard Freeverb lengths.
    #[default]
    Room,
    /// The same structure with shorter delays.
    Plate,
}

/// Chorus controls. The default is one sine voice at 0.8 Hz and 4 ms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChorusParams {
    pub voices: u8,
    pub level: f32,
    pub speed_hz: f32,
    pub depth_ms: f32,
    pub triangle: bool,
}

impl Default for ChorusParams {
    fn default() -> Self {
        Self {
            voices: 1,
            level: 0.6,
            speed_hz: 0.8,
            depth_ms: 4.0,
            triangle: false,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sample_rate: 44_100.0,
            polyphony: 256,
            channels: 16,
            gain: 0.2,
            bank_select: BankSelect::Gs,
            interpolation: Interpolation::Point4,
            reverb: true,
            chorus: true,
            limiter: true,
            filter: FilterMode::LowPass,
            breath_to_attenuation: false,
        }
    }
}

/// Real-time SoundFont synthesizer.
///
/// Render with [`Synth::render`] into an interleaved stereo buffer. Send notes
/// with [`Synth::note_on`] or raw channel messages with [`Synth::handle_midi`].
struct Queued {
    at: u64,
    message: Vec<u8>,
}

pub struct Synth {
    sample_rate: f32,
    gain: f32,
    bank_select: BankSelect,
    interpolation: Interpolation,
    reverb_on: bool,
    chorus_on: bool,
    limiter_on: bool,
    highpass: bool,
    breath: bool,
    master: f32,
    fonts: Vec<Option<Arc<SoundFont>>>,
    channels: Vec<Channel>,
    voices: Vec<Voice>,
    next_note_id: u32,
    sample_clock: u64,
    events: Vec<Queued>,
    parser: MidiParser,
    reverb: Reverb,
    reverb_params: ReverbParams,
    chorus: Chorus,
    limiter: Limiter,
    send_r: Vec<f32>,
    send_c: Vec<f32>,
    /// Reused across [`Synth::note_on`] calls so note dispatch does not
    /// allocate on the audio thread (see `docs/RSYNTH_INTEGRATION.md`).
    starts_scratch: Vec<NoteStart>,
    /// Interleaved staging buffer for [`Synth::render_planar`]. Grows to the
    /// largest block ever rendered; steady-state rendering does not allocate.
    planar_scratch: Vec<f32>,
}

/// One candidate voice start collected from preset and instrument zones.
/// Copyable so `note_on` can iterate the scratch buffer by index while
/// mutably borrowing the voice pool.
pub(crate) type NoteStart = ([f32; gen::GEN_COUNT], ModList, u16);

impl Synth {
    pub fn new(settings: Settings) -> Self {
        let channels = settings.channels.clamp(1, 256);
        let polyphony = settings.polyphony.max(1);
        let sample_rate = if settings.sample_rate.is_finite() && settings.sample_rate > 0.0 {
            settings.sample_rate
        } else {
            44_100.0
        };
        let gain = if settings.gain.is_finite() {
            settings.gain
        } else {
            0.2
        };
        Self {
            sample_rate,
            gain,
            bank_select: settings.bank_select,
            interpolation: settings.interpolation,
            reverb_on: settings.reverb,
            chorus_on: settings.chorus,
            limiter_on: settings.limiter,
            highpass: settings.filter == FilterMode::HighPass,
            breath: settings.breath_to_attenuation,
            master: 1.0,
            fonts: Vec::new(),
            channels: (0..channels)
                .map(|index| Channel::new(index == 9))
                .collect(),
            voices: (0..polyphony).map(|_| Voice::inactive()).collect(),
            next_note_id: 1,
            sample_clock: 0,
            events: Vec::new(),
            parser: MidiParser::new(),
            reverb: Reverb::new(sample_rate),
            reverb_params: ReverbParams::default(),
            chorus: Chorus::new(sample_rate),
            limiter: Limiter::new(),
            send_r: Vec::with_capacity(4096),
            send_c: Vec::with_capacity(4096),
            starts_scratch: Vec::new(),
            // Pre-sized so a 4096-frame ASIO block renders planar without
            // growing; larger blocks grow this once and stay allocation-free.
            planar_scratch: vec![0.0; 8192],
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    pub fn set_gain(&mut self, gain: f32) {
        if gain.is_finite() {
            self.gain = gain;
        }
    }

    /// Convenience alias of [`Synth::set_gain`] for rSynth call sites that
    /// already speak "master volume". See `docs/RSYNTH_INTEGRATION.md` for
    /// the calibration relative to `rustysynth`.
    pub fn set_master_volume(&mut self, gain: f32) {
        self.set_gain(gain);
    }

    pub fn set_interpolation(&mut self, interpolation: Interpolation) {
        self.interpolation = interpolation;
    }

    pub fn set_reverb(&mut self, enabled: bool) {
        self.reverb_on = enabled;
    }

    pub fn set_chorus(&mut self, enabled: bool) {
        self.chorus_on = enabled;
    }

    pub fn set_limiter(&mut self, enabled: bool) {
        self.limiter_on = enabled;
    }

    pub fn set_filter_mode(&mut self, mode: FilterMode) {
        self.highpass = mode == FilterMode::HighPass;
    }

    /// Mark a channel as drums (bank 128) or melodic (bank 0).
    /// Channel 9 starts as drums. This does not change a channel pinned with `program_select`.
    pub fn set_drum_channel(&mut self, channel: u8, drum: bool) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        let state = &mut self.channels[index];
        if state.font.is_some() {
            state.drum = drum;
            return Ok(());
        }
        state.drum = drum;
        state.bank = if drum { 128 } else { 0 };
        Ok(())
    }

    pub fn set_reverb_params(&mut self, params: ReverbParams) {
        self.reverb_params = params;
        self.reverb
            .set_params(params.room, params.damp, params.width, params.level);
    }

    pub fn set_reverb_model(&mut self, model: ReverbModel) {
        self.reverb = match model {
            ReverbModel::Room => Reverb::new(self.sample_rate),
            ReverbModel::Plate => Reverb::plate(self.sample_rate),
        };
        let params = self.reverb_params;
        self.reverb
            .set_params(params.room, params.damp, params.width, params.level);
    }

    pub fn set_chorus_params(&mut self, params: ChorusParams) {
        self.chorus.configure(
            params.voices,
            params.level,
            params.speed_hz,
            params.depth_ms,
            params.triangle,
            self.sample_rate,
        );
    }

    /// When enabled, CC 2 = 0 adds 960 centibels and CC 2 = 127 adds none.
    pub fn set_breath_to_attenuation(&mut self, enabled: bool) {
        self.breath = enabled;
    }

    /// Per-key cent offsets from equal temperament. Index 0 is C.
    pub fn set_scale_tuning(&mut self, channel: u8, cents: &[f32; 12]) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        self.channels[index].scale = *cents;
        Ok(())
    }

    /// Load a Scala `.scl` description into one channel's scale tuning.
    /// The file needs twelve degrees. The twelfth degree is the octave.
    pub fn load_scala(&mut self, channel: u8, text: &str) -> Result<(), Error> {
        let scale = midi::parse_scala(text)?;
        self.set_scale_tuning(channel, &scale)
    }

    /// Frames rendered so far. Scheduled events are measured on this clock.
    pub fn sample_clock(&self) -> u64 {
        self.sample_clock
    }

    /// Sample clock of the latest event still waiting to play.
    ///
    /// `None` when nothing is queued. A MIDI file's notes can keep sounding
    /// after this frame, through their release.
    pub fn scheduled_until(&self) -> Option<u64> {
        self.events.last().map(|event| event.at)
    }

    /// Silence the synth and clear queued events. Loaded SoundFonts stay in place,
    /// so the next MIDI file can start from sample zero.
    pub fn restart(&mut self) {
        self.master = 1.0;
        self.sample_clock = 0;
        self.events.clear();
        self.parser = MidiParser::new();
        for voice in &mut self.voices {
            *voice = Voice::inactive();
        }
        for (index, channel) in self.channels.iter_mut().enumerate() {
            *channel = Channel::new(index == 9);
        }
    }

    pub fn soundfont_count(&self) -> usize {
        self.fonts.iter().filter(|font| font.is_some()).count()
    }

    pub fn soundfont(&self, id: u32) -> Option<&SoundFont> {
        self.fonts.get(id as usize).and_then(|slot| slot.as_deref())
    }

    /// The shared, reference-counted SoundFont behind a slot, for callers
    /// that keep their own `Arc` (see [`Synth::load_shared_soundfont`]).
    pub fn shared_soundfont(&self, id: u32) -> Option<Arc<SoundFont>> {
        self.fonts.get(id as usize).and_then(Option::as_ref).cloned()
    }

    /// Voices that will contribute to the next render.
    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|voice| voice.is_active()).count()
    }

    /// Alias of [`Synth::active_voices`] matching the rSynth status-bar name.
    pub fn active_voice_count(&self) -> usize {
        self.active_voices()
    }

    /// Load a SoundFont and return its id. Later fonts win preset searches
    /// until a channel is pinned with [`Synth::program_select`].
    pub fn load_soundfont(&mut self, bytes: &[u8]) -> Result<u32, Error> {
        let font = if bytes.len() >= 12 && &bytes[8..12] == b"DLS " {
            dls::parse_dls(bytes)?
        } else {
            sf2::parse_soundfont(bytes)?
        };
        Ok(self.attach_soundfont(Arc::new(font)))
    }

    /// Attach an already-parsed, shared SoundFont without copying its PCM.
    ///
    /// rSynth runs 17 synthesizers (16 channel buses plus the SF2 Explorer
    /// audition) that share one global font. Passing the same
    /// `Arc<SoundFont>` to every instance keeps exactly one decoded copy of
    /// the sample data in memory. [`SoundFont`] is `Send + Sync`, so the
    /// `Arc` can cross threads; each [`Synth`] keeps its own mutable
    /// voice, channel, and effect state.
    pub fn attach_soundfont(&mut self, font: Arc<SoundFont>) -> u32 {
        self.fonts.push(Some(font));
        (self.fonts.len() - 1) as u32
    }

    /// Drop a loaded bank and silence every voice that was using it.
    pub fn unload_soundfont(&mut self, id: u32) -> Result<(), Error> {
        let slot = self.fonts.get_mut(id as usize).ok_or(Error::Font)?;
        if slot.is_none() {
            return Err(Error::Font);
        }
        *slot = None;
        for voice in &mut self.voices {
            if voice.is_active() && u32::from(voice.font_index()) == id {
                voice.kill();
            }
        }
        for channel in &mut self.channels {
            if channel.font == Some(id as u16) {
                channel.font = None;
            }
        }
        Ok(())
    }

    pub fn load_soundfont_file<P: AsRef<Path>>(&mut self, path: P) -> Result<u32, Error> {
        let bytes = std::fs::read(path.as_ref())?;
        self.load_soundfont(&bytes)
    }

    /// Pin a channel to one preset. `bank` is the SoundFont bank, not a MIDI CC.
    pub fn program_select(
        &mut self,
        channel: u8,
        font: u32,
        bank: u32,
        preset: u32,
    ) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        let soundfont = self
            .fonts
            .get(font as usize)
            .and_then(Option::as_ref)
            .ok_or(Error::Font)?;
        if soundfont
            .find_preset(bank.min(u32::from(u16::MAX)) as u16, preset.min(127) as u16)
            .is_none()
        {
            return Err(Error::Preset);
        }
        let channel = &mut self.channels[index];
        channel.font = Some(font as u16);
        channel.bank = bank.min(u32::from(u16::MAX)) as u16;
        channel.program = preset.min(127) as u8;
        Ok(())
    }

    pub fn program_change(&mut self, channel: u8, program: u8) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        self.channels[index].program = program.min(127);
        Ok(())
    }

    /// Start a note. Velocity `0` is a note-off, as in the MIDI specification.
    /// The returned count is the number of voices that were started.
    pub fn note_on(&mut self, channel: u8, key: u8, velocity: u8) -> Result<usize, Error> {
        let index = self.channel_index(channel)?;
        if key > 127 {
            return Ok(0);
        }
        if velocity == 0 {
            self.note_off_at(index, key);
            return Ok(0);
        }
        let velocity = velocity.min(127);
        let mono = self.channels[index].mono;
        let portamento = self.channels[index].cc[65] >= 64;
        let legato = self.channels[index].cc[68] >= 64;
        if mono && (portamento || legato) {
            let playing = self.voices.iter().any(|voice| {
                voice.is_active() && voice.channel == index as u8 && !voice.note_released
            });
            if playing {
                let glide = if portamento {
                    portamento_samples(self.channels[index].cc[5], self.sample_rate)
                } else {
                    0
                };
                let mut moved = 0;
                for voice in &mut self.voices {
                    if voice.is_active() && voice.channel == index as u8 && !voice.note_released {
                        voice.glide_to(key, glide);
                        if !legato {
                            voice.retrigger();
                        }
                        moved += 1;
                    }
                }
                self.channels[index].push_key(key);
                return Ok(moved);
            }
        }
        let Some((font_index, preset_index)) = self.locate_preset(index) else {
            return Ok(0);
        };
        self.starts_scratch.clear();
        collect_starts(
            &self.fonts,
            font_index,
            preset_index,
            key,
            velocity,
            &mut self.starts_scratch,
        );
        let note_id = self.next_note_id;
        self.next_note_id = self.next_note_id.wrapping_add(1);
        self.channels[index].push_key(key);
        let cc = self.channels[index].cc;
        let sample_rate = self.sample_rate;
        let fonts = &self.fonts;
        let voices = &mut self.voices;
        let mut started = 0;
        for start_index in 0..self.starts_scratch.len() {
            let (nominal, mods, exclusive) = self.starts_scratch[start_index];
            if exclusive != 0 {
                for voice in voices.iter_mut() {
                    if voice.is_active()
                        && voice.channel == index as u8
                        && voice.exclusive == exclusive
                        && voice.note_id != note_id
                    {
                        voice.release_envelopes();
                    }
                }
            }
            let slot = find_slot(voices);
            let Some(font) = fonts.get(font_index).and_then(Option::as_ref) else {
                continue;
            };
            let ok = voices[slot].start(
                font_index as u16,
                index as u8,
                key,
                velocity,
                &cc,
                nominal,
                mods,
                font,
                sample_rate,
            );
            if ok {
                voices[slot].note_id = note_id;
                started += 1;
            }
        }
        Ok(started)
    }

    pub fn note_off(&mut self, channel: u8, key: u8) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        if key <= 127 {
            self.note_off_at(index, key);
        }
        Ok(())
    }

    /// One MIDI channel message as raw bytes, the shape rSynth's mixer and
    /// `process_midi_message` call sites use.
    ///
    /// `status` is a channel voice status byte (`0x80`–`0xE0`); the command
    /// nibble is masked with `0xF0` and the explicit `channel` argument wins
    /// over any channel nibble inside `status`, so both `0x90` and `0x90|ch`
    /// forms dispatch identically when `channel` is given. Allocation-free,
    /// like the typed helpers.
    pub fn process_midi_message(
        &mut self,
        channel: u8,
        status: u8,
        data1: u8,
        data2: u8,
    ) -> Result<(), Error> {
        match status & 0xf0 {
            0x80 => self.note_off(channel, data1),
            0x90 => self.note_on(channel, data1, data2).map(|_| ()),
            0xa0 => self.key_pressure(channel, data1, data2),
            0xb0 => self.control_change(channel, data1, data2),
            0xc0 => self.program_change(channel, data1),
            0xd0 => self.channel_pressure(channel, data1),
            0xe0 => self.pitch_bend(channel, u16::from(data2) << 7 | u16::from(data1)),
            _ => Ok(()),
        }
    }

    /// Release every note on every channel.
    ///
    /// `immediate == true` silences instantly (MIDI Panic, seek, stream
    /// switch); `false` lets release envelopes decay naturally. Notes held by
    /// the sustain pedal follow the standard MIDI nuance: an all-notes-off
    /// with sustain down keeps them sounding until the pedal lifts.
    pub fn note_off_all(&mut self, immediate: bool) {
        for channel in 0..self.channels.len() {
            if immediate {
                self.kill_channel(channel);
            } else {
                self.release_channel_notes(channel);
            }
        }
    }

    /// Instant silence on every channel, as in the MIDI spec's
    /// "All Sound Off" (CC 120). Alias of `note_off_all(true)`.
    pub fn all_sounds_off(&mut self) {
        self.note_off_all(true);
    }

    /// Release every held note on every channel (CC 123 semantics).
    pub fn all_notes_off(&mut self) {
        self.note_off_all(false);
    }

    /// Reset every channel's controllers to their power-on state:
    /// modulation, sustain, pitch bend, pan, volume (CC 7 = 100),
    /// expression (CC 11 = 127), reverb/chorus sends, and RPN state.
    ///
    /// Bank select and program selections are kept, and no SoundFont is
    /// reloaded — this is the CC 121 "Reset All Controllers" behaviour
    /// rSynth's seek and stream-switch paths expect. Note that CC 91 and
    /// CC 93 reset to 0, not to the MIDI-file defaults rSynth seeds (40/0);
    /// rSynth re-sends its own values after a reset.
    pub fn reset_controllers(&mut self) {
        for channel in 0..self.channels.len() {
            self.reset_channel_controllers(channel);
        }
    }

    pub fn control_change(&mut self, channel: u8, controller: u8, value: u8) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        let controller = usize::from(controller.min(127));
        // CC 0 (bank select MSB) and CC 32 (bank select LSB) accept the full
        // 0..=255 range: the rSynth/rustysynth convention sends CC0 = 128 to
        // select bank 128 (the GM drum kit). Every other controller clamps to
        // the MIDI-spec 0..=127 range.
        let value = if matches!(controller, 0 | 32) {
            value
        } else {
            value.min(127)
        };
        let style = self.bank_select;
        match controller {
            64 => {
                let was_down = self.channels[index].cc[64] >= 64;
                self.channels[index].cc[64] = value;
                if was_down && value < 64 {
                    self.release_sustain(index);
                }
            }
            66 => self.set_sostenuto(index, value),
            120 => self.kill_channel(index),
            121 => self.reset_channel_controllers(index),
            123 => self.release_channel_notes(index),
            126 => {
                self.channels[index].cc[126] = value;
                self.channels[index].mono = true;
            }
            127 => {
                self.channels[index].cc[127] = value;
                self.channels[index].mono = false;
            }
            0 | 32 => {
                self.channels[index].cc[controller] = value;
                recompute_bank(&mut self.channels[index], style);
            }
            6 | 38 | 98 | 99 | 100 | 101 => {
                self.channels[index].cc[controller] = value;
                if controller == 100 || controller == 101 {
                    self.channels[index].rpn_select = true;
                }
                if controller == 98 || controller == 99 {
                    self.channels[index].rpn_select = false;
                }
                self.update_rpn(index);
            }
            _ => self.channels[index].cc[controller] = value,
        }
        Ok(())
    }

    pub fn pitch_bend(&mut self, channel: u8, value: u16) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        self.channels[index].pitch_bend = value.min(16383);
        Ok(())
    }

    pub fn channel_pressure(&mut self, channel: u8, value: u8) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        self.channels[index].pressure = value.min(127);
        Ok(())
    }

    pub fn key_pressure(&mut self, channel: u8, key: u8, value: u8) -> Result<(), Error> {
        let index = self.channel_index(channel)?;
        if key <= 127 {
            self.channels[index].key_pressure[usize::from(key)] = value.min(127);
        }
        Ok(())
    }

    /// Feed a byte stream. Running status is tracked, and system-exclusive
    /// messages are recognized when they end with `0xF7`.
    pub fn handle_bytes(&mut self, data: &[u8]) -> Result<(), Error> {
        let messages = self.parser.push(data);
        for message in messages {
            self.handle_midi(&message)?;
        }
        Ok(())
    }

    /// Play `message` after `delay_frames` of rendering.
    pub fn schedule(&mut self, delay_frames: u64, message: &[u8]) {
        if message.is_empty() {
            return;
        }
        let at = self.sample_clock.saturating_add(delay_frames);
        let pos = self
            .events
            .iter()
            .position(|event| event.at > at)
            .unwrap_or(self.events.len());
        self.events.insert(
            pos,
            Queued {
                at,
                message: message.to_vec(),
            },
        );
    }

    /// Queue a Standard MIDI file on the render clock, starting now.
    pub fn load_midi(&mut self, data: &[u8]) -> Result<usize, Error> {
        let smf = midi::parse_smf(data)?;
        let queued = midi::schedule_smf(&smf, self.sample_rate);
        let count = queued.len();
        let origin = self.sample_clock;
        for (frame, message) in queued {
            let at = origin.saturating_add(frame);
            let pos = self
                .events
                .iter()
                .position(|event| event.at > at)
                .unwrap_or(self.events.len());
            self.events.insert(pos, Queued { at, message });
        }
        Ok(count)
    }

    /// Handle one MIDI channel message. A system-exclusive message may be a
    /// GM, GS, or XG reset, or a GS scale-tuning dump.
    pub fn handle_midi(&mut self, message: &[u8]) -> Result<(), Error> {
        if message.is_empty() {
            return Ok(());
        }
        if message[0] == 0xf0 {
            if midi::is_system_reset(message) {
                self.system_reset();
            } else if let Some((channel, scale)) = midi::scale_tuning(message) {
                if let Ok(index) = self.channel_index(channel) {
                    self.channels[index].scale = scale;
                }
            } else if let Some(level) = midi::master_volume(message) {
                self.master = level;
            }
            return Ok(());
        }
        if message[0] < 0x80 || message[0] >= 0xf0 {
            return Ok(());
        }
        let status = message[0];
        let channel = status & 0x0f;
        let data = |offset: usize| message.get(offset).copied().unwrap_or(0);
        match status & 0xf0 {
            0x80 => self.note_off(channel, data(1)),
            0x90 => self.note_on(channel, data(1), data(2)).map(|_| ()),
            0xa0 => self.key_pressure(channel, data(1), data(2)),
            0xb0 => self.control_change(channel, data(1), data(2)),
            0xc0 => self.program_change(channel, data(1)),
            0xd0 => self.channel_pressure(channel, data(1)),
            0xe0 => self.pitch_bend(channel, u16::from(data(2)) << 7 | u16::from(data(1))),
            _ => Ok(()),
        }
    }

    /// Replace `interleaved` with stereo frames laid out as left, right, left, right.
    /// An odd trailing sample is left unchanged.
    pub fn render(&mut self, interleaved: &mut [f32]) {
        let frames = interleaved.len() / 2;
        if frames == 0 {
            return;
        }
        interleaved[..frames * 2].fill(0.0);
        self.send_r.resize(frames, 0.0);
        self.send_c.resize(frames, 0.0);
        self.send_r.fill(0.0);
        self.send_c.fill(0.0);
        let mut cursor = 0;
        while cursor < frames {
            let now = self.sample_clock + cursor as u64;
            while self.events.first().is_some_and(|event| event.at <= now) {
                let event = self.events.remove(0);
                let _ = self.handle_midi(&event.message);
            }
            let next_at = self
                .events
                .first()
                .map(|event| event.at)
                .unwrap_or(u64::MAX);
            let run = if next_at <= now {
                1
            } else {
                (next_at - now) as usize
            }
            .min(frames - cursor)
            .max(1)
            .min(frames - cursor);
            self.render_span(&mut interleaved[cursor * 2..(cursor + run) * 2], cursor);
            cursor += run;
        }
        self.sample_clock += frames as u64;
        if self.reverb_on {
            let send = std::mem::take(&mut self.send_r);
            self.reverb.process(&send, interleaved);
            self.send_r = send;
        }
        if self.chorus_on {
            let send = std::mem::take(&mut self.send_c);
            self.chorus.process(&send, interleaved);
            self.send_c = send;
        }
        if self.limiter_on {
            self.limiter.process(interleaved);
        }
    }

    /// Render planar, non-interleaved stereo: `left[i]` is the left sample of
    /// frame `i`, `right[i]` the right sample. Both buffers are overwritten
    /// (matching `rustysynth`'s render semantics rSynth expects).
    ///
    /// Uses the frame count `min(left.len(), right.len())`; any trailing
    /// samples past that count are left untouched. This is a thin staging
    /// wrapper over [`Synth::render`]: the interleaved scratch buffer grows
    /// once to the largest block rendered, so steady-state real-time use
    /// (e.g. 64-sample ASIO blocks) does not allocate.
    pub fn render_planar(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len().min(right.len());
        if frames == 0 {
            return;
        }
        let mut scratch = std::mem::take(&mut self.planar_scratch);
        scratch.resize(frames * 2, 0.0);
        self.render(&mut scratch);
        for frame in 0..frames {
            left[frame] = scratch[frame * 2];
            right[frame] = scratch[frame * 2 + 1];
        }
        self.planar_scratch = scratch;
    }

    fn render_span(&mut self, output: &mut [f32], send_at: usize) {
        let frames = output.len() / 2;
        let sample_rate = self.sample_rate;
        let gain = self.gain * self.master;
        let breath = self.breath;
        let interpolation = self.interpolation;
        let highpass = self.highpass;
        let fonts = &self.fonts;
        let channels = &self.channels;
        let reverb = &mut self.send_r[send_at..send_at + frames];
        let chorus = &mut self.send_c[send_at..send_at + frames];
        for voice in &mut self.voices {
            if !voice.is_active() {
                continue;
            }
            let Some(font) = fonts
                .get(usize::from(voice.font_index()))
                .and_then(Option::as_ref)
            else {
                voice.kill();
                continue;
            };
            let Some(channel) = channels.get(usize::from(voice.channel)) else {
                voice.kill();
                continue;
            };
            let key = usize::from(voice.key);
            let input = ModInput {
                cc: &channel.cc,
                key: voice.key,
                vel: voice.velocity(),
                key_pressure: channel.key_pressure[key],
                pressure: channel.pressure,
                pitch_bend: channel.pitch_bend,
                bend_range_cents: channel.bend_range_cents,
                tune_cents: channel.tune_cents,
                soft: channel.cc[67] >= 64,
                breath_cb: if breath {
                    (1.0 - f32::from(channel.cc[2]) / 127.0) * 960.0
                } else {
                    0.0
                },
                mod_depth: channel.mod_depth,
                gen_offset: &channel.gen_offset,
                scale: &channel.scale,
            };
            voice.render(
                font,
                &input,
                output,
                reverb,
                chorus,
                sample_rate,
                gain,
                interpolation,
                highpass,
            );
        }
    }

    fn channel_index(&self, channel: u8) -> Result<usize, Error> {
        let index = usize::from(channel);
        if index < self.channels.len() {
            Ok(index)
        } else {
            Err(Error::Channel)
        }
    }

    fn locate_preset(&self, channel: usize) -> Option<(usize, usize)> {
        let state = &self.channels[channel];
        let program = u16::from(state.program);
        let search = |font_index: usize, bank: u16, prog: u16| {
            self.fonts
                .get(font_index)
                .and_then(Option::as_ref)
                .and_then(|font| font.find_preset(bank, prog))
                .map(|preset| (font_index, preset))
        };
        // rustysynth-compatible GM fallback: a missing drum bank (>= 128)
        // falls back to the GM kit at (128, 0); a missing melodic bank falls
        // back to bank 0 with the requested program. Exact matches win across
        // all fonts before any fallback is tried, preserving "later fonts win".
        let fallback = if state.bank >= 128 {
            (128_u16, 0_u16)
        } else {
            (0_u16, program)
        };
        let candidates = [(state.bank, program), fallback];
        if let Some(font) = state.font {
            let font = usize::from(font);
            return candidates
                .into_iter()
                .find_map(|(bank, prog)| search(font, bank, prog));
        }
        candidates
            .into_iter()
            .find_map(|(bank, prog)| (0..self.fonts.len()).rev().find_map(|i| search(i, bank, prog)))
    }

    fn note_off_at(&mut self, channel: usize, key: u8) {
        self.channels[channel].remove_key(key);
        if self.channels[channel].mono {
            if let Some(previous) = self.channels[channel].top_key() {
                let glide = if self.channels[channel].cc[65] >= 64 {
                    portamento_samples(self.channels[channel].cc[5], self.sample_rate)
                } else {
                    0
                };
                for voice in &mut self.voices {
                    if voice.is_active() && voice.channel == channel as u8 && !voice.note_released {
                        voice.glide_to(previous, glide);
                    }
                }
                return;
            }
        }
        let sustain = self.channels[channel].cc[64] >= 64;
        for voice in &mut self.voices {
            if voice.is_active()
                && voice.channel == channel as u8
                && voice.key == key
                && !voice.note_released
            {
                voice.note_released = true;
                if sustain {
                    voice.sustain_held = true;
                } else if voice.sostenuto_held {
                    voice.sustain_held = false;
                } else {
                    voice.release_envelopes();
                }
            }
        }
    }

    fn release_sustain(&mut self, channel: usize) {
        for voice in &mut self.voices {
            if voice.is_active() && voice.channel == channel as u8 && voice.sustain_held {
                voice.sustain_held = false;
                if !voice.sostenuto_held {
                    voice.release_envelopes();
                }
            }
        }
    }

    fn release_channel_notes(&mut self, channel: usize) {
        let sustain = self.channels[channel].cc[64] >= 64;
        for voice in &mut self.voices {
            if voice.is_active() && voice.channel == channel as u8 && !voice.note_released {
                voice.note_released = true;
                if sustain {
                    voice.sustain_held = true;
                } else if !voice.sostenuto_held {
                    voice.release_envelopes();
                }
            }
        }
    }

    fn kill_channel(&mut self, channel: usize) {
        for voice in &mut self.voices {
            if voice.channel == channel as u8 {
                voice.kill();
            }
        }
    }

    fn reset_channel_controllers(&mut self, channel: usize) {
        self.release_sustain(channel);
        let program = self.channels[channel].program;
        let bank = self.channels[channel].bank;
        let font = self.channels[channel].font;
        let drum = self.channels[channel].drum;
        self.channels[channel] = Channel::new(drum);
        self.channels[channel].program = program;
        self.channels[channel].bank = bank;
        self.channels[channel].font = font;
    }

    fn set_sostenuto(&mut self, channel: usize, value: u8) {
        let was_down = self.channels[channel].cc[66] >= 64;
        let down = value >= 64;
        self.channels[channel].cc[66] = value;
        if down && !was_down {
            for voice in &mut self.voices {
                if voice.is_active() && voice.channel == channel as u8 && !voice.note_released {
                    voice.sostenuto_held = true;
                }
            }
        }
        if was_down && !down {
            for voice in &mut self.voices {
                if voice.channel == channel as u8 && voice.sostenuto_held {
                    voice.sostenuto_held = false;
                    if voice.note_released && !voice.sustain_held {
                        voice.release_envelopes();
                    }
                }
            }
        }
    }

    fn system_reset(&mut self) {
        self.master = 1.0;
        for index in 0..self.channels.len() {
            self.kill_channel(index);
            let drum = self.channels[index].drum;
            self.channels[index] = Channel::new(drum);
        }
    }

    fn update_rpn(&mut self, channel: usize) {
        let state = &mut self.channels[channel];
        if state.rpn_select {
            let msb = state.cc[101];
            let lsb = state.cc[100];
            if msb == 127 && lsb == 127 {
                return;
            }
            if msb == 0 && lsb == 0 {
                state.bend_range_cents = u16::from(state.cc[6]) * 100 + u16::from(state.cc[38]);
            } else if msb == 0 && lsb == 1 {
                let fine = i32::from(state.cc[6]) * 128 + i32::from(state.cc[38]);
                state.tune_fine = (fine - 8192) as f32 * 100.0 / 8192.0;
                state.tune_cents = state.tune_fine + state.tune_coarse;
            } else if msb == 0 && lsb == 2 {
                state.tune_coarse = (f32::from(state.cc[6]) - 64.0) * 100.0;
                state.tune_cents = state.tune_fine + state.tune_coarse;
            } else if msb == 0 && lsb == 5 {
                state.mod_depth = f32::from(state.cc[6]) * 100.0 + f32::from(state.cc[38]);
            }
        } else {
            let generator = usize::from(state.cc[98]);
            if state.cc[99] == 0 && generator < gen::GEN_COUNT {
                let steps = if generator == FILTER_FC { 200.0 } else { 100.0 };
                state.gen_offset[generator] = (f32::from(state.cc[6]) - 64.0) * steps;
            }
        }
    }
}

fn portamento_samples(cc5: u8, sample_rate: f32) -> u32 {
    if cc5 == 0 {
        return 1;
    }
    let seconds = (f32::from(cc5) / 127.0).powi(2);
    (seconds * sample_rate)
        .round()
        .clamp(1.0, sample_rate * 2.0) as u32
}

fn recompute_bank(channel: &mut Channel, style: BankSelect) {
    if channel.drum {
        return;
    }
    channel.bank = match style {
        BankSelect::Gm => 0,
        BankSelect::Gs => u16::from(channel.cc[0]),
        BankSelect::Xg => u16::from(channel.cc[32]),
        BankSelect::Mma => u16::from(channel.cc[0]) * 128 + u16::from(channel.cc[32]),
    };
}

fn contains(lo: u8, hi: u8, value: u8) -> bool {
    value >= lo && value <= hi
}

/// Collect the voice starts for one note into `out`.
///
/// A free function taking the font stack and a caller-owned output vector so
/// [`Synth::note_on`] can reuse one scratch buffer and stay allocation-free
/// on the audio thread.
fn collect_starts(
    fonts: &[Option<Arc<SoundFont>>],
    font_index: usize,
    preset_index: usize,
    key: u8,
    velocity: u8,
    out: &mut Vec<NoteStart>,
) {
    let Some(font) = fonts.get(font_index).and_then(Option::as_ref) else {
        return;
    };
    let Some(preset) = font.preset(preset_index) else {
        return;
    };
    for zone in &preset.zones {
        if !contains(zone.key_lo, zone.key_hi, key)
            || !contains(zone.vel_lo, zone.vel_hi, velocity)
        {
            continue;
        }
        let Some(instrument) = font.instrument(usize::from(zone.instrument)) else {
            continue;
        };
        for inst_zone in &instrument.zones {
            if !contains(inst_zone.key_lo, inst_zone.key_hi, key)
                || !contains(inst_zone.vel_lo, inst_zone.vel_hi, velocity)
            {
                continue;
            }
            let mut nominal = gen::defaults();
            for &(op, amount) in &inst_zone.gens {
                gen::apply_absolute(&mut nominal, op, amount);
            }
            nominal[SAMPLE_ID] = f32::from(inst_zone.sample_id);
            for &(op, amount) in &zone.gens {
                gen::apply_preset(&mut nominal, op, amount);
            }
            let mut mods = ModList::defaults();
            for modulator in inst_zone.mods.iter().chain(zone.mods.iter()) {
                mods.insert(*modulator);
            }
            let exclusive = nominal[gen::EXCLUSIVE_CLASS].max(0.0) as u16;
            out.push((nominal, mods, exclusive));
        }
    }
}

fn find_slot(voices: &[Voice]) -> usize {
    if let Some(index) = voices.iter().position(|voice| !voice.is_active()) {
        return index;
    }
    voices
        .iter()
        .enumerate()
        .min_by_key(|(_, voice)| {
            // Releasing voices are stolen before sounding ones, then the quietest.
            let priority = if voice.is_releasing() { 0u8 } else { 1 };
            let amplitude = (voice.amplitude() * 1_000_000.0) as u32;
            (priority, amplitude)
        })
        .map(|(index, _)| index)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gen::PAN;
    use crate::sf2::{encode_font, FontRecipe};

    fn synth_with(recipe: &FontRecipe) -> Synth {
        let mut synth = Synth::new(Settings {
            gain: 1.0,
            polyphony: 16,
            ..Settings::default()
        });
        synth.load_soundfont(&encode_font(recipe)).unwrap();
        synth.control_change(0, 7, 127).unwrap();
        synth
    }

    fn rms(buffer: &[f32], channel: usize) -> f32 {
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for frame in buffer.as_chunks::<2>().0 {
            let sample = frame[channel];
            sum += sample * sample;
            count += 1;
        }
        if count == 0 {
            0.0
        } else {
            (sum / count as f32).sqrt()
        }
    }

    fn goertzel(buffer: &[f32], frequency: f32, sample_rate: f32) -> f32 {
        let mut real = 0.0f32;
        let mut imag = 0.0f32;
        let step = std::f32::consts::TAU * frequency / sample_rate;
        for (index, frame) in buffer.as_chunks::<2>().0.iter().enumerate() {
            let mono = 0.5 * (frame[0] + frame[1]);
            let angle = step * index as f32;
            real += mono * angle.cos();
            imag -= mono * angle.sin();
        }
        real.hypot(imag)
    }

    #[test]
    fn note_renders_the_sample_pitch() {
        let mut synth = synth_with(&FontRecipe::sine(1.0, 441.0));
        assert_eq!(synth.note_on(0, 69, 127).unwrap(), 1);
        let mut buffer = vec![0.0; 8_000];
        synth.render(&mut buffer);
        let fundamental = goertzel(&buffer[2000..], 441.0, synth.sample_rate());
        let harmonic = goertzel(&buffer[2000..], 882.0, synth.sample_rate());
        assert!(
            fundamental > harmonic * 4.0,
            "fundamental {fundamental}, harmonic {harmonic}"
        );
        assert!(rms(&buffer, 0) > 0.02);
    }

    #[test]
    fn note_off_reaches_silence() {
        let mut synth = synth_with(&FontRecipe::sine(1.0, 441.0));
        synth.note_on(0, 69, 127).unwrap();
        let mut held = vec![0.0; 4_000];
        synth.render(&mut held);
        synth.note_off(0, 69).unwrap();
        let mut released = vec![0.0; 8_000];
        synth.render(&mut released);
        assert!(rms(&held, 0) > 0.02);
        assert!(
            rms(&released[4_000..], 0) < 0.001,
            "tail {}",
            rms(&released[4_000..], 0)
        );
    }

    #[test]
    fn lower_velocity_is_quieter() {
        let recipe = FontRecipe::sine(0.5, 441.0);
        let mut loud = synth_with(&recipe);
        let mut quiet = synth_with(&recipe);
        loud.note_on(0, 69, 127).unwrap();
        quiet.note_on(0, 69, 64).unwrap();
        let mut loud_buf = vec![0.0; 8_000];
        let mut quiet_buf = vec![0.0; 8_000];
        loud.render(&mut loud_buf);
        quiet.render(&mut quiet_buf);
        let ratio = rms(&quiet_buf[2000..], 0) / rms(&loud_buf[2000..], 0);
        assert!((0.15..0.40).contains(&ratio), "velocity ratio was {ratio}");
    }

    #[test]
    fn a_linked_right_sample_stays_on_the_right() {
        let mut recipe = FontRecipe::sine(0.25, 441.0);
        recipe.right_samples = Some(vec![0; recipe.samples.len()]);
        let mut synth = synth_with(&recipe);
        assert_eq!(synth.note_on(0, 69, 100).unwrap(), 1);
        let mut buffer = vec![0.0; 4_000];
        synth.render(&mut buffer);
        let left = rms(&buffer, 0);
        let right = rms(&buffer, 1);
        assert!(left > 0.01, "left {left}");
        assert!(right < left * 0.05, "right {right}, left {left}");
    }

    #[test]
    fn a_melodic_channel_can_become_the_drum_channel() {
        let mut recipe = FontRecipe::sine(0.25, 441.0);
        recipe.bank = 128;
        let mut synth = synth_with(&recipe);
        assert_eq!(synth.note_on(0, 60, 100).unwrap(), 0);
        synth.set_drum_channel(0, true).unwrap();
        assert_eq!(synth.note_on(0, 60, 100).unwrap(), 1);
    }

    #[test]
    fn positive_mod_lfo_raises_volume() {
        use crate::gen::{MOD_LFO_FREQ, MOD_LFO_TO_VOL};
        let mut rising = FontRecipe::sine(0.25, 441.0);
        rising.extra_gens.push((MOD_LFO_TO_VOL as u8, 600));
        rising.extra_gens.push((MOD_LFO_FREQ as u8, 1500));
        let mut falling = FontRecipe::sine(0.25, 441.0);
        falling.extra_gens.push((MOD_LFO_TO_VOL as u8, -600));
        falling.extra_gens.push((MOD_LFO_FREQ as u8, 1500));
        let mut up = synth_with(&rising);
        let mut down = synth_with(&falling);
        up.note_on(0, 69, 100).unwrap();
        down.note_on(0, 69, 100).unwrap();
        let mut up_buf = vec![0.0; 2_000];
        let mut down_buf = vec![0.0; 2_000];
        up.render(&mut up_buf);
        down.render(&mut down_buf);
        let up_rms = rms(&up_buf[200..800], 0);
        let down_rms = rms(&down_buf[200..800], 0);
        assert!(
            up_rms > down_rms * 1.5,
            "positive mod LFO rms {up_rms}, negative {down_rms}"
        );
    }

    #[test]
    fn hard_left_pan_keeps_the_right_channel_quiet() {
        let mut recipe = FontRecipe::sine(0.5, 441.0);
        recipe.extra_gens.push((PAN as u8, -500));
        let mut synth = synth_with(&recipe);
        synth.note_on(0, 69, 100).unwrap();
        let mut buffer = vec![0.0; 4_000];
        synth.render(&mut buffer);
        let left = rms(&buffer, 0);
        let right = rms(&buffer, 1);
        assert!(left > 0.01, "left {left}");
        assert!(right < left * 0.05, "right {right}, left {left}");
    }

    #[test]
    fn key_range_and_drum_channel_select_presets() {
        let mut recipe = FontRecipe::sine(0.25, 441.0);
        recipe.key_lo = 60;
        recipe.key_hi = 60;
        let mut synth = synth_with(&recipe);
        assert_eq!(synth.note_on(0, 61, 100).unwrap(), 0);
        assert_eq!(synth.note_on(0, 60, 100).unwrap(), 1);
        assert_eq!(synth.note_on(9, 60, 100).unwrap(), 0);
    }

    #[test]
    fn pitch_bend_raises_the_tone_by_two_semitones() {
        let mut synth = synth_with(&FontRecipe::sine(1.0, 441.0));
        synth.pitch_bend(0, 16383).unwrap();
        synth.note_on(0, 69, 127).unwrap();
        let mut buffer = vec![0.0; 8_000];
        synth.render(&mut buffer);
        let bent = goertzel(&buffer[2000..], 495.0, synth.sample_rate());
        let original = goertzel(&buffer[2000..], 441.0, synth.sample_rate());
        assert!(bent > original * 2.0, "bent {bent}, original {original}");
    }

    #[test]
    fn sostenuto_holds_only_the_note_that_was_already_down() {
        let mut synth = synth_with(&FontRecipe::sine(1.0, 441.0));
        synth.note_on(0, 60, 120).unwrap();
        synth.control_change(0, 66, 127).unwrap();
        synth.note_on(0, 64, 120).unwrap();
        synth.note_off(0, 60).unwrap();
        synth.note_off(0, 64).unwrap();
        let mut held = vec![0.0; 2_000];
        synth.render(&mut held);
        assert!(rms(&held, 0) > 0.01, "sostenuto note went silent");
        synth.control_change(0, 66, 0).unwrap();
        let mut released = vec![0.0; 8_000];
        synth.render(&mut released);
        assert!(rms(&released[4_000..], 0) < 0.001);
    }

    #[test]
    fn sustain_pedal_holds_then_releases() {
        let mut synth = synth_with(&FontRecipe::sine(1.0, 441.0));
        synth.control_change(0, 64, 127).unwrap();
        synth.note_on(0, 69, 127).unwrap();
        let mut onset = vec![0.0; 2_000];
        synth.render(&mut onset);
        synth.note_off(0, 69).unwrap();
        let mut held = vec![0.0; 4_000];
        synth.render(&mut held);
        assert!(rms(&held, 0) > 0.02, "sustain rms {}", rms(&held, 0));
        synth.control_change(0, 64, 0).unwrap();
        let mut released = vec![0.0; 8_000];
        synth.render(&mut released);
        assert!(rms(&released[4_000..], 0) < 0.001);
    }
}
