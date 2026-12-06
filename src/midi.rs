//! MIDI byte stream, system-exclusive resets, and Standard MIDI files.
//!
//! The player turns a type 0 or type 1 file into timestamped channel messages.
//! Timing uses the file tempo map. The default tempo is 120 quarter-notes per
//! minute.

use crate::error::Error;

#[derive(Clone, Debug)]
pub(crate) struct MidiParser {
    running: u8,
    pending: Vec<u8>,
    sysex: Vec<u8>,
    in_sysex: bool,
}

impl MidiParser {
    pub(crate) fn new() -> Self {
        Self {
            running: 0,
            pending: Vec::new(),
            sysex: Vec::new(),
            in_sysex: false,
        }
    }

    /// Pull complete messages out of `data`, remembering running status.
    pub(crate) fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let mut messages = Vec::new();
        for byte in data {
            let byte = *byte;
            if byte >= 0xf8 {
                continue;
            }
            if self.in_sysex {
                self.sysex.push(byte);
                if byte == 0xf7 {
                    messages.push(std::mem::take(&mut self.sysex));
                    self.in_sysex = false;
                }
                continue;
            }
            if byte == 0xf0 {
                self.in_sysex = true;
                self.sysex.clear();
                self.sysex.push(0xf0);
                self.running = 0;
                self.pending.clear();
                continue;
            }
            if byte >= 0x80 {
                self.running = if byte >= 0xf0 { 0 } else { byte };
                self.pending.clear();
                self.pending.push(byte);
                if expected_len(byte) == 1 {
                    messages.push(std::mem::take(&mut self.pending));
                }
                continue;
            }
            if self.running == 0 {
                continue;
            }
            if self.pending.is_empty() {
                self.pending.push(self.running);
            }
            self.pending.push(byte);
            if self.pending.len() == expected_len(self.running) {
                messages.push(std::mem::take(&mut self.pending));
            }
        }
        messages
    }
}

fn expected_len(status: u8) -> usize {
    match status & 0xf0 {
        0xc0 | 0xd0 => 2,
        _ => 3,
    }
}

/// GM, GS, or XG reset.
pub(crate) fn is_system_reset(message: &[u8]) -> bool {
    let bytes = trim_sysex(message);
    bytes == [0x7e, 0x7f, 0x09, 0x01]
        || bytes == [0x7e, 0x7f, 0x09, 0x03]
        || (bytes.len() >= 7
            && bytes[0] == 0x41
            && bytes[2] == 0x42
            && bytes[3] == 0x12
            && bytes[4] == 0x40
            && bytes[5] == 0x00
            && bytes[6] == 0x7f)
        || (bytes.len() >= 6
            && bytes[0] == 0x43
            && bytes[2] == 0x4c
            && bytes[3] == 0x00
            && bytes[4] == 0x00
            && bytes[5] == 0x7e)
}

/// GS scale tuning for one part. Returns the channel and twelve cent offsets.
pub(crate) fn scale_tuning(message: &[u8]) -> Option<(u8, [f32; 12])> {
    let bytes = trim_sysex(message);
    if bytes.len() < 16 || bytes[0] != 0x41 || bytes[2] != 0x42 || bytes[3] != 0x12 {
        return None;
    }
    if bytes[4] != 0x40 || (bytes[5] & 0xf0) != 0x10 || bytes[6] != 0x40 {
        return None;
    }
    let mut scale = [0.0; 12];
    for (index, value) in bytes[7..19].iter().enumerate() {
        scale[index] = f32::from(*value) - 64.0;
    }
    Some((bytes[5] & 0x0f, scale))
}

/// Universal real-time master volume, `F0 7F <device> 04 01 ll mm F7`.
/// The volume is the high 7 bits, `mm / 127`.
pub(crate) fn master_volume(message: &[u8]) -> Option<f32> {
    let bytes = trim_sysex(message);
    if bytes.len() >= 6 && bytes[0] == 0x7f && bytes[2] == 0x04 && bytes[3] == 0x01 {
        Some(f32::from(bytes[5]) / 127.0)
    } else {
        None
    }
}

/// First eleven degrees of a Scala file, as cents away from equal temperament.
/// Index 0 stays 0 (the tonic). The twelfth degree is the octave and is not stored.
pub(crate) fn parse_scala(text: &str) -> Result<[f32; 12], Error> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('!'))
        .collect();
    if lines.len() < 13 {
        return Err(Error::Midi("scala file is missing its pitch list".into()));
    }
    let count: usize = lines[1]
        .split_whitespace()
        .next()
        .and_then(|word| word.parse().ok())
        .ok_or_else(|| Error::Midi("scala file has no degree count".into()))?;
    if count < 12 {
        return Err(Error::Midi("scala scale needs 12 degrees".into()));
    }
    let mut scale = [0.0; 12];
    for (index, line) in lines.iter().skip(2).take(11).enumerate() {
        let cents = scala_pitch(line)?;
        let step = (index + 1) as f32;
        scale[index + 1] = cents - step * 100.0;
    }
    Ok(scale)
}

fn scala_pitch(line: &str) -> Result<f32, Error> {
    let token = line.split_whitespace().next().unwrap_or("");
    if let Some((numerator, denominator)) = token.split_once('/') {
        let numerator: f32 = numerator
            .parse()
            .map_err(|_| Error::Midi("scala ratio is not a number".into()))?;
        let denominator: f32 = denominator
            .parse()
            .map_err(|_| Error::Midi("scala ratio is not a number".into()))?;
        if denominator == 0.0 || numerator <= 0.0 {
            return Err(Error::Midi("scala ratio is invalid".into()));
        }
        return Ok(1_200.0 * (numerator / denominator).log2());
    }
    token
        .parse::<f32>()
        .map_err(|_| Error::Midi("scala pitch is not a number".into()))
}

fn trim_sysex(message: &[u8]) -> &[u8] {
    let mut bytes = message;
    if bytes.first() == Some(&0xf0) {
        bytes = &bytes[1..];
    }
    if bytes.last() == Some(&0xf7) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

#[derive(Clone, Debug)]
pub(crate) struct TimedMessage {
    pub tick: u32,
    pub message: Vec<u8>,
    pub tempo: Option<u32>,
}

/// Expand a Standard MIDI file into channel messages and tempo changes.
pub(crate) fn parse_smf(data: &[u8]) -> Result<Smf, Error> {
    if data.len() < 14 || &data[0..4] != b"MThd" {
        return Err(Error::Midi("missing MIDI header".into()));
    }
    let timing = parse_timing(data[12], data[13])?;
    let mut offset = 14;
    let mut tracks = Vec::new();
    while offset + 8 <= data.len() {
        if &data[offset..offset + 4] != b"MTrk" {
            break;
        }
        let length = u32::from_be_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let start = offset + 8;
        let end = start
            .checked_add(length)
            .ok_or_else(|| Error::Midi("track length overflows".into()))?;
        if end > data.len() {
            return Err(Error::Midi("truncated MIDI track".into()));
        }
        tracks.push(parse_track(&data[start..end])?);
        offset = end;
    }
    if tracks.is_empty() {
        return Err(Error::Midi("MIDI file has no tracks".into()));
    }
    let mut events = Vec::new();
    for track in tracks {
        events.extend(track);
    }
    // Stable, so controllers that share a tick keep the order they had in the file.
    events.sort_by_key(|event| event.tick);
    Ok(Smf { timing, events })
}

fn parse_timing(high: u8, low: u8) -> Result<Timing, Error> {
    if high & 0x80 != 0 {
        let code = -(high as i8);
        if code <= 0 || low == 0 {
            return Err(Error::Midi("MIDI SMPTE division is invalid".into()));
        }
        let fps = if code == 29 { 29.97 } else { f32::from(code) };
        return Ok(Timing::Smpte {
            fps,
            ticks: u16::from(low),
        });
    }
    let division = u16::from(high) << 8 | u16::from(low);
    if division == 0 {
        return Err(Error::Midi("MIDI division is zero".into()));
    }
    Ok(Timing::Ppq(division))
}

pub(crate) struct Smf {
    pub timing: Timing,
    pub events: Vec<TimedMessage>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Timing {
    /// Ticks per quarter note.
    Ppq(u16),
    /// SMPTE frames per second and ticks per frame. 29 in the file means 29.97.
    Smpte { fps: f32, ticks: u16 },
}

fn parse_track(data: &[u8]) -> Result<Vec<TimedMessage>, Error> {
    let mut offset = 0;
    let mut tick = 0u32;
    let mut running = 0u8;
    let mut events = Vec::new();
    while offset < data.len() {
        let (delta, next) = read_vlq(data, offset)?;
        offset = next;
        tick = tick.saturating_add(delta);
        if offset >= data.len() {
            break;
        }
        let status = if data[offset] >= 0x80 {
            let status = data[offset];
            offset += 1;
            if status < 0xf0 {
                running = status;
            }
            status
        } else if running == 0 {
            return Err(Error::Midi("track data has no running status".into()));
        } else {
            running
        };
        if status == 0xff {
            if offset >= data.len() {
                break;
            }
            let kind = data[offset];
            offset += 1;
            let (length, next) = read_vlq(data, offset)?;
            offset = next;
            let length = length as usize;
            if offset + length > data.len() {
                return Err(Error::Midi("truncated meta event".into()));
            }
            if kind == 0x51 && length >= 3 {
                let tempo = u32::from(data[offset]) << 16
                    | u32::from(data[offset + 1]) << 8
                    | u32::from(data[offset + 2]);
                events.push(TimedMessage {
                    tick,
                    message: Vec::new(),
                    tempo: Some(tempo),
                });
            }
            offset += length;
            continue;
        }
        if status == 0xf0 || status == 0xf7 {
            let (length, next) = read_vlq(data, offset)?;
            offset = next;
            let length = length as usize;
            if offset + length > data.len() {
                return Err(Error::Midi("truncated system exclusive event".into()));
            }
            let mut message = Vec::with_capacity(length + 2);
            if status == 0xf0 {
                message.push(0xf0);
            }
            message.extend_from_slice(&data[offset..offset + length]);
            offset += length;
            if message.last() != Some(&0xf7) {
                message.push(0xf7);
            }
            events.push(TimedMessage {
                tick,
                message,
                tempo: None,
            });
            continue;
        }
        let needed = expected_len(status).saturating_sub(1);
        if offset + needed > data.len() {
            return Err(Error::Midi("truncated MIDI event".into()));
        }
        let mut message = Vec::with_capacity(needed + 1);
        message.push(status);
        message.extend_from_slice(&data[offset..offset + needed]);
        offset += needed;
        events.push(TimedMessage {
            tick,
            message,
            tempo: None,
        });
    }
    Ok(events)
}

fn read_vlq(data: &[u8], mut offset: usize) -> Result<(u32, usize), Error> {
    let mut value = 0u32;
    for _ in 0..4 {
        if offset >= data.len() {
            return Err(Error::Midi("truncated variable-length quantity".into()));
        }
        let byte = data[offset];
        offset += 1;
        value = (value << 7) | u32::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok((value, offset));
        }
    }
    Err(Error::Midi("variable-length quantity is too long".into()))
}

/// One key press, timed on the same sample clock as [`crate::Synth::load_midi`].
///
/// Frames are measured from the start of the file. `end_frame` is the matching
/// note-off (or a note-on with velocity 0, or all-notes-off). A note still held
/// at the last event ends on that event. The sustain pedal does not stretch the
/// bar: the roll shows the key press, and the synth may keep ringing after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiNote {
    pub channel: u8,
    pub key: u8,
    pub velocity: u8,
    pub start_frame: u64,
    pub end_frame: u64,
}

/// Notes in a Standard MIDI file, in start-time order.
///
/// `sample_rate` is the rate passed to [`crate::Synth::new`]. A non-positive
/// rate uses 44.1 kHz, matching the synthesizer. Queuing the file with
/// [`crate::Synth::load_midi`] at sample clock zero lines these frames up
/// with [`crate::Synth::sample_clock`].
pub fn midi_note_spans(data: &[u8], sample_rate: f32) -> Result<Vec<MidiNote>, Error> {
    let sample_rate = if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
    } else {
        44_100.0
    };
    let smf = parse_smf(data)?;
    let queued = schedule_smf(&smf, sample_rate);
    let mut active: Vec<HeldNote> = Vec::new();
    let mut notes = Vec::new();
    for (frame, message) in &queued {
        if message.is_empty() {
            continue;
        }
        let status = message[0];
        if status < 0x80 || status >= 0xf0 {
            continue;
        }
        let channel = status & 0x0f;
        let key = message.get(1).copied().unwrap_or(0);
        match status & 0xf0 {
            0x80 => end_held(&mut active, &mut notes, channel, Some(key), *frame),
            0x90 => {
                let velocity = message.get(2).copied().unwrap_or(0);
                if velocity == 0 {
                    end_held(&mut active, &mut notes, channel, Some(key), *frame);
                } else if key <= 127 {
                    end_held(&mut active, &mut notes, channel, Some(key), *frame);
                    active.push(HeldNote {
                        channel,
                        key,
                        velocity: velocity.min(127),
                        start: *frame,
                    });
                }
            }
            0xb0 if key == 120 || key == 123 => {
                end_held(&mut active, &mut notes, channel, None, *frame);
            }
            _ => {}
        }
    }
    let tail = queued.last().map(|(frame, _)| *frame).unwrap_or(0);
    while let Some(held) = active.pop() {
        notes.push(held.into_note(tail));
    }
    notes.sort_by(|left, right| {
        left.start_frame
            .cmp(&right.start_frame)
            .then(left.key.cmp(&right.key))
            .then(left.channel.cmp(&right.channel))
    });
    Ok(notes)
}

struct HeldNote {
    channel: u8,
    key: u8,
    velocity: u8,
    start: u64,
}

impl HeldNote {
    fn into_note(self, frame: u64) -> MidiNote {
        MidiNote {
            channel: self.channel,
            key: self.key,
            velocity: self.velocity,
            start_frame: self.start,
            end_frame: frame.max(self.start.saturating_add(1)),
        }
    }
}

fn end_held(
    active: &mut Vec<HeldNote>,
    notes: &mut Vec<MidiNote>,
    channel: u8,
    key: Option<u8>,
    frame: u64,
) {
    let mut index = 0;
    while index < active.len() {
        let held = &active[index];
        let matches = held.channel == channel && key.is_none_or(|key| key == held.key);
        if matches {
            notes.push(active.swap_remove(index).into_note(frame));
        } else {
            index += 1;
        }
    }
}

/// Sample time of each event, measured from the start of the file.
pub(crate) fn schedule_smf(smf: &Smf, sample_rate: f32) -> Vec<(u64, Vec<u8>)> {
    let mut tempo = 500_000u32;
    let mut last_tick = 0u32;
    let mut sample = 0.0f64;
    let mut queued = Vec::new();
    for event in &smf.events {
        let ticks = f64::from(event.tick.saturating_sub(last_tick));
        let seconds = match smf.timing {
            Timing::Ppq(division) => {
                ticks * f64::from(tempo) / 1_000_000.0 / f64::from(division.max(1))
            }
            Timing::Smpte { fps, ticks: frame } => {
                ticks / (f64::from(fps) * f64::from(frame.max(1)))
            }
        };
        sample += seconds * f64::from(sample_rate);
        last_tick = event.tick;
        if let Some(next) = event.tempo {
            tempo = next.max(1);
        }
        if !event.message.is_empty() {
            queued.push((sample.round().max(0.0) as u64, event.message.clone()));
        }
    }
    queued
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn running_status_encodes_two_notes() {
        let mut parser = MidiParser::new();
        let messages = parser.push(&[0x90, 60, 100, 64, 90, 0x80, 60, 0]);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0], vec![0x90, 60, 100]);
        assert_eq!(messages[1], vec![0x90, 64, 90]);
        assert_eq!(messages[2], vec![0x80, 60, 0]);
    }

    #[test]
    fn note_spans_follow_the_scheduled_clock() {
        let notes = midi_note_spans(&tiny_file(), 44_100.0).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].channel, 0);
        assert_eq!(notes[0].key, 60);
        assert_eq!(notes[0].velocity, 100);
        assert_eq!(notes[0].start_frame, 0);
        assert!((notes[0].end_frame as i64 - 22_050).abs() < 2);
    }

    #[test]
    fn all_notes_off_ends_the_span() {
        let track = [
            0x00, 0x90, 60, 100, 0x60, 0xb0, 123, 0, 0x00, 0xff, 0x2f, 0x00,
        ];
        let notes = midi_note_spans(&wrap_track(&track, 96), 44_100.0).unwrap();
        assert_eq!(notes.len(), 1);
        assert!((notes[0].end_frame as i64 - 22_050).abs() < 2);
    }

    #[test]
    fn one_bar_at_120_bpm_is_half_a_second_later() {
        let smf = parse_smf(&tiny_file()).unwrap();
        let queued = schedule_smf(&smf, 44_100.0);
        assert_eq!(queued[0].1, vec![0x90, 60, 100]);
        assert_eq!(queued[0].0, 0);
        assert_eq!(queued[1].1, vec![0x80, 60, 0]);
        assert!(
            (queued[1].0 as i64 - 22_050).abs() < 2,
            "off at {}",
            queued[1].0
        );
    }

    #[test]
    fn master_volume_uses_the_high_byte() {
        let level = master_volume(&[0xf0, 0x7f, 0x7f, 0x04, 0x01, 0x00, 0x00, 0xf7]).unwrap();
        assert_eq!(level, 0.0);
        let full = master_volume(&[0xf0, 0x7f, 0x00, 0x04, 0x01, 0x00, 127, 0xf7]).unwrap();
        assert!((full - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn scala_offsets_are_cents_from_equal_temperament() {
        let text = "!\nJust test\n12\n!\n150.0\n200.0\n3/2\n500.0\n600.0\n700.0\n800.0\n900.0\n1000.0\n1100.0\n1200.0\n2/1\n";
        let scale = parse_scala(text).unwrap();
        assert_eq!(scale[0], 0.0);
        assert!((scale[1] - 50.0).abs() < 1.0e-3, "{}", scale[1]);
        assert!((scale[2]).abs() < 1.0e-3);
        let fifth = 1_200.0 * 1.5f32.log2();
        assert!((scale[3] - (fifth - 300.0)).abs() < 0.05, "{}", scale[3]);
    }

    #[test]
    fn sysex_in_a_file_is_queued() {
        let mut track = vec![0x00, 0xf0, 0x07, 0x7f, 0x7f, 0x04, 0x01, 0x00, 0x00, 0xf7];
        track.extend_from_slice(&[0x00, 0x90, 60, 100, 0x00, 0xff, 0x2f, 0x00]);
        let smf = parse_smf(&wrap_track(&track, 96)).unwrap();
        let queued = schedule_smf(&smf, 44_100.0);
        assert!(queued
            .iter()
            .any(|(_, message)| message.first() == Some(&0xf0)));
        assert!(queued
            .iter()
            .any(|(_, message)| message == &vec![0x90, 60, 100]));
    }

    #[test]
    fn smpte_division_uses_frames_not_tempo() {
        let track = [
            0x00, 0x90, 60, 100, 0x32, 0x80, 60, 0, 0x00, 0xff, 0x2f, 0x00,
        ];
        let mut header = Vec::new();
        header.extend_from_slice(b"MThd");
        header.extend_from_slice(&6u32.to_be_bytes());
        header.extend_from_slice(&0u16.to_be_bytes());
        header.extend_from_slice(&1u16.to_be_bytes());
        header.push(0xe7);
        header.push(40);
        header.extend_from_slice(b"MTrk");
        header.extend_from_slice(&(track.len() as u32).to_be_bytes());
        header.extend_from_slice(&track);
        let smf = parse_smf(&header).unwrap();
        let queued = schedule_smf(&smf, 44_100.0);
        assert!(
            (queued[1].0 as i64 - 2_205).abs() < 2,
            "off at {}",
            queued[1].0
        );
    }

    fn wrap_track(track: &[u8], division: u16) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(b"MThd");
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&division.to_be_bytes());
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&(track.len() as u32).to_be_bytes());
        data.extend_from_slice(track);
        data
    }

    #[test]
    fn same_tick_controllers_keep_file_order() {
        let mut track = Vec::new();
        track.extend_from_slice(&[
            0x00, 0xB0, 11, 127, 0x00, 0xB0, 11, 0, 0x00, 0xFF, 0x2F, 0x00,
        ]);
        let smf = parse_smf(&wrap_track(&track, 480)).unwrap();
        let expression: Vec<u8> = smf
            .events
            .iter()
            .filter(|event| event.message.len() == 3 && event.message[1] == 11)
            .map(|event| event.message[2])
            .collect();
        assert_eq!(expression, vec![127, 0]);
    }

    fn tiny_file() -> Vec<u8> {
        let track = [
            0x00, 0x90, 60, 100, 0x60, 0x80, 60, 0, 0x00, 0xff, 0x2f, 0x00,
        ];
        let mut data = Vec::new();
        data.extend_from_slice(b"MThd");
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&96u16.to_be_bytes());
        data.extend_from_slice(b"MTrk");
        data.extend_from_slice(&(track.len() as u32).to_be_bytes());
        data.extend_from_slice(&track);
        data
    }
}
