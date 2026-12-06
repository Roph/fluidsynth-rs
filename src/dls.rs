//! Downloadable Sounds (DLS) Level 1 and Level 2 reader.
//!
//! A DLS bank is turned into the same in-memory preset model as a SoundFont.
//! Absolute articulators (source `none`) become SoundFont generators. Velocity,
//! key, pressure, pitch bend, and MIDI controllers become modulators. The
//! source transform selects a linear, concave, convex, or switch curve. Pitch
//! bend is bipolar. A modulation LFO, vibrato LFO, or the second envelope
//! becomes the matching SoundFont generator.

use crate::error::Error;
use crate::gen::{
    ATTENUATION, CHORUS_SEND, FILTER_FC, FILTER_Q, FINE_TUNE, MOD_ENV_ATTACK, MOD_ENV_DECAY,
    MOD_ENV_DELAY, MOD_ENV_HOLD, MOD_ENV_RELEASE, MOD_ENV_SUSTAIN, MOD_ENV_TO_FILTER,
    MOD_ENV_TO_PITCH, MOD_LFO_DELAY, MOD_LFO_FREQ, MOD_LFO_TO_FILTER, MOD_LFO_TO_PITCH,
    MOD_LFO_TO_VOL, PAN, REVERB_SEND, VIB_LFO_DELAY, VIB_LFO_FREQ, VIB_LFO_TO_PITCH,
    VOL_ENV_ATTACK, VOL_ENV_DECAY, VOL_ENV_DELAY, VOL_ENV_HOLD, VOL_ENV_RELEASE, VOL_ENV_SUSTAIN,
};
use crate::modulator::{shaped_source, Modulator};
use crate::sf2::{InstZone, Instrument, Preset, PresetZone, SampleHeader, SoundFont};

pub(crate) fn parse_dls(data: &[u8]) -> Result<SoundFont, Error> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"DLS " {
        return Err(Error::SoundFont("not a DLS bank".into()));
    }
    let mut waves = Vec::new();
    let mut instruments = Vec::new();
    let mut name = None;
    for (chunk_id, body) in read_chunks(&data[12..])? {
        let id = &chunk_id;
        if id == b"LIST" {
            match list_type(body) {
                Some(b"wvpl") => waves = read_waves(&body[4..])?,
                Some(b"lins") => instruments = read_instruments(&body[4..])?,
                Some(b"INFO") => name = read_inam(&body[4..]).or(name),
                _ => {}
            }
        }
    }
    if waves.is_empty() || instruments.is_empty() {
        return Err(Error::SoundFont("DLS bank has no instruments".into()));
    }
    let mut samples = Vec::new();
    let mut headers = Vec::new();
    for wave in &waves {
        let start = samples.len() as u32;
        samples.extend_from_slice(&wave.pcm);
        let end = samples.len() as u32;
        let loop_start = start.saturating_add(wave.loop_start).min(end);
        let loop_end = start
            .saturating_add(wave.loop_start.saturating_add(wave.loop_length))
            .min(end);
        headers.push(SampleHeader {
            start,
            end,
            loop_start,
            loop_end: if loop_end > loop_start { loop_end } else { end },
            sample_rate: wave.sample_rate.max(1),
            original_pitch: wave.unity_note,
            pitch_correction: wave.fine_tune,
            sample_link: 0,
            sample_type: 1,
        });
    }
    let mut presets = Vec::new();
    let mut insts = Vec::new();
    for (index, instrument) in instruments.into_iter().enumerate() {
        let mut zones = Vec::new();
        for region in instrument.regions {
            let sample_id = region.sample as u16;
            if usize::from(sample_id) >= headers.len() {
                continue;
            }
            if region.loop_length > 0 {
                let header = &mut headers[usize::from(sample_id)];
                let start = header.start;
                let end = header.end;
                header.loop_start = start.saturating_add(region.loop_start).min(end);
                header.loop_end = start
                    .saturating_add(region.loop_start.saturating_add(region.loop_length))
                    .min(end);
                header.original_pitch = region.unity_note;
                header.pitch_correction = region.fine_tune;
            } else if region.unity_note != 0 {
                headers[usize::from(sample_id)].original_pitch = region.unity_note;
                headers[usize::from(sample_id)].pitch_correction = region.fine_tune;
            }
            zones.push(InstZone {
                key_lo: region.key_lo,
                key_hi: region.key_hi,
                vel_lo: region.vel_lo,
                vel_hi: region.vel_hi,
                sample_id,
                gens: region.gens,
                mods: region.mods,
            });
        }
        if zones.is_empty() {
            continue;
        }
        let instrument_index = insts.len() as u16;
        insts.push(Instrument { zones });
        presets.push(Preset {
            name: instrument.name,
            bank: instrument.bank,
            program: instrument.program,
            zones: vec![PresetZone {
                key_lo: 0,
                key_hi: 127,
                vel_lo: 0,
                vel_hi: 127,
                instrument: instrument_index,
                gens: Vec::new(),
                mods: Vec::new(),
            }],
        });
        let _ = index;
    }
    if presets.is_empty() {
        return Err(Error::SoundFont("DLS bank has no playable regions".into()));
    }
    Ok(SoundFont::from_parts(
        name.unwrap_or_else(|| "dls".to_string()),
        samples,
        None,
        None,
        headers,
        presets,
        insts,
    ))
}

struct Wave {
    pcm: Vec<i16>,
    sample_rate: u32,
    unity_note: u8,
    fine_tune: i8,
    loop_start: u32,
    loop_length: u32,
}

struct Region {
    key_lo: u8,
    key_hi: u8,
    vel_lo: u8,
    vel_hi: u8,
    sample: u32,
    unity_note: u8,
    fine_tune: i8,
    loop_start: u32,
    loop_length: u32,
    gens: Vec<(u8, f32)>,
    mods: Vec<Modulator>,
}

struct DlsInstrument {
    name: String,
    bank: u16,
    program: u16,
    regions: Vec<Region>,
}

fn read_waves(data: &[u8]) -> Result<Vec<Wave>, Error> {
    let mut waves = Vec::new();
    for (chunk_id, body) in read_chunks(data)? {
        let id = &chunk_id;
        if id == b"LIST" && list_type(body) == Some(b"wave") {
            waves.push(read_wave(&body[4..])?);
        }
    }
    Ok(waves)
}

fn read_wave(data: &[u8]) -> Result<Wave, Error> {
    let mut format = None;
    let mut pcm = None;
    let mut wsmp = None;
    for (chunk_id, body) in read_chunks(data)? {
        let id = &chunk_id;
        match id {
            b"fmt " => format = Some(body),
            b"data" => pcm = Some(body),
            b"wsmp" => wsmp = decode_wsmp(body),
            _ => {}
        }
    }
    let format = format.ok_or_else(|| Error::SoundFont("DLS wave is missing fmt".into()))?;
    let pcm = pcm.unwrap_or_default();
    if format.len() < 16 {
        return Err(Error::SoundFont("DLS wave format is truncated".into()));
    }
    let tag = u16_at(format, 0);
    let channels = u16_at(format, 2).max(1);
    let rate = u32_at(format, 4).max(1);
    let bits = u16_at(format, 14);
    let samples = if tag == 1 {
        decode_pcm(pcm, channels, bits)?
    } else {
        Vec::new()
    };
    let (unity, fine, loop_start, loop_length) = wsmp.unwrap_or((60, 0, 0, 0));
    Ok(Wave {
        pcm: samples,
        sample_rate: rate,
        unity_note: unity,
        fine_tune: fine,
        loop_start,
        loop_length,
    })
}

fn decode_pcm(data: &[u8], channels: u16, bits: u16) -> Result<Vec<i16>, Error> {
    let channels = usize::from(channels);
    let mut out = Vec::new();
    if bits == 16 {
        let frame = channels * 2;
        if frame == 0 || !data.len().is_multiple_of(frame) && data.len() < frame {
            return Ok(out);
        }
        let frames = data.len() / frame;
        for frame_index in 0..frames {
            let offset = frame_index * frame;
            let sample = i16::from_le_bytes([data[offset], data[offset + 1]]);
            out.push(sample);
        }
    } else if bits == 8 {
        let frames = data.len() / channels;
        for frame_index in 0..frames {
            let sample = data[frame_index * channels];
            out.push((i16::from(sample) - 128) << 8);
        }
    }
    Ok(out)
}

fn read_instruments(data: &[u8]) -> Result<Vec<DlsInstrument>, Error> {
    let mut instruments = Vec::new();
    for (chunk_id, body) in read_chunks(data)? {
        let id = &chunk_id;
        if id == b"LIST" && list_type(body) == Some(b"ins ") {
            instruments.push(read_instrument(&body[4..])?);
        }
    }
    Ok(instruments)
}

fn read_instrument(data: &[u8]) -> Result<DlsInstrument, Error> {
    let mut bank = 0u16;
    let mut program = 0u16;
    let mut regions = Vec::new();
    let mut name = "dls".to_string();
    for (chunk_id, body) in read_chunks(data)? {
        let id = &chunk_id;
        match id {
            b"insh" if body.len() >= 12 => {
                let raw_bank = u32_at(body, 4);
                bank = if raw_bank & 0x8000_0000 != 0 {
                    128
                } else {
                    (raw_bank & 0x7f) as u16
                };
                program = (u32_at(body, 8) & 0x7f) as u16;
            }
            b"LIST" if list_type(body) == Some(b"lrgn") => {
                regions = read_regions(&body[4..])?;
            }
            b"LIST" if matches!(list_type(body), Some(b"INFO")) => {
                if let Some(found) = read_inam(&body[4..]) {
                    name = found;
                }
            }
            _ => {}
        }
    }
    Ok(DlsInstrument {
        name,
        bank,
        program,
        regions,
    })
}

fn read_regions(data: &[u8]) -> Result<Vec<Region>, Error> {
    let mut regions = Vec::new();
    for (chunk_id, body) in read_chunks(data)? {
        let id = &chunk_id;
        if id == b"LIST" && matches!(list_type(body), Some(b"rgn ") | Some(b"rgn2")) {
            regions.push(read_region(&body[4..])?);
        }
    }
    Ok(regions)
}

fn read_region(data: &[u8]) -> Result<Region, Error> {
    let mut key_lo = 0;
    let mut key_hi = 127;
    let mut vel_lo = 0;
    let mut vel_hi = 127;
    let mut sample = 0u32;
    let mut unity = 60u8;
    let mut fine = 0i8;
    let mut loop_start = 0u32;
    let mut loop_length = 0u32;
    let mut gens = Vec::new();
    let mut mods = Vec::new();
    for (chunk_id, body) in read_chunks(data)? {
        let id = &chunk_id;
        match id {
            b"rgnh" if body.len() >= 8 => {
                key_lo = u16_at(body, 0).min(127) as u8;
                key_hi = u16_at(body, 2).min(127) as u8;
                vel_lo = u16_at(body, 4).min(127) as u8;
                vel_hi = u16_at(body, 6).min(127) as u8;
            }
            b"wlnk" if body.len() >= 12 => {
                sample = u32_at(body, 8);
            }
            b"wsmp" => {
                if let Some((note, tune, start, length)) = decode_wsmp(body) {
                    unity = note;
                    fine = tune;
                    loop_start = start;
                    loop_length = length;
                }
            }
            b"LIST" if matches!(list_type(body), Some(b"lart") | Some(b"lar2")) => {
                let (more_gens, more_mods) = read_articulators(&body[4..]);
                gens.extend(more_gens);
                mods.extend(more_mods);
            }
            _ => {}
        }
    }
    Ok(Region {
        key_lo,
        key_hi,
        vel_lo,
        vel_hi,
        sample,
        unity_note: unity,
        fine_tune: fine,
        loop_start,
        loop_length,
        gens,
        mods,
    })
}

fn read_articulators(data: &[u8]) -> (Vec<(u8, f32)>, Vec<Modulator>) {
    let mut gens = Vec::new();
    let mut mods = Vec::new();
    for (chunk_id, body) in read_chunks(data).unwrap_or_default() {
        let id = &chunk_id;
        if id != b"art1" && id != b"art2" || body.len() < 8 {
            continue;
        }
        let count = u32_at(body, 4) as usize;
        let mut offset = 8;
        for _ in 0..count {
            if offset + 12 > body.len() {
                break;
            }
            let source = u16_at(body, offset);
            let control = u16_at(body, offset + 2);
            let dest = u16_at(body, offset + 4);
            let transform = u16_at(body, offset + 6);
            let scale = i32::from_le_bytes(body[offset + 8..offset + 12].try_into().unwrap());
            offset += 12;
            let value = scale as f32 / 65536.0;
            if source == 0 {
                if let Some(generator) = map_destination(dest) {
                    gens.push((generator, value));
                }
                continue;
            }
            if control == 0 {
                if let Some(generator) = dynamic_destination(source, dest) {
                    gens.push((generator, value));
                    continue;
                }
            }
            let Some(src1) = dls_midi_source(source, transform) else {
                continue;
            };
            let src2 = if control == 0 {
                0
            } else {
                dls_midi_source(control, transform >> 4).unwrap_or(0)
            };
            let Some(generator) = map_destination(dest) else {
                continue;
            };
            mods.push(Modulator {
                src1,
                src2,
                dest: generator,
                amount: value,
            });
        }
    }
    (gens, mods)
}

/// Modulation LFO, vibrato, and the second envelope fold into SoundFont generators.
fn dynamic_destination(source: u16, dest: u16) -> Option<u8> {
    let generator = match (source, dest) {
        (0x0001, 0x0003) => MOD_LFO_TO_PITCH,
        (0x0001, 0x0001) => MOD_LFO_TO_VOL,
        (0x0001, 0x0500) => MOD_LFO_TO_FILTER,
        (0x0005, 0x0003) => MOD_ENV_TO_PITCH,
        (0x0005, 0x0500) => MOD_ENV_TO_FILTER,
        (0x0009, 0x0003) => VIB_LFO_TO_PITCH,
        _ => return None,
    };
    Some(generator as u8)
}

/// DLS source identifiers that map onto a SoundFont modulator source.
/// The low nibble of `transform` is none, concave, convex, or switch.
fn dls_midi_source(source: u16, transform: u16) -> Option<u16> {
    let curve = match transform & 0xF {
        1 => 1,
        2 => 2,
        3 => 3,
        _ => 0,
    };
    let (index, cc, bipolar) = match source {
        0x0002 => (2, false, false),
        0x0003 => (3, false, false),
        0x0006 => (14, false, true),
        0x0008 => (13, false, false),
        0x000A => (10, false, false),
        value if value & 0x0080 != 0 => (value & 0x7f, true, false),
        _ => return None,
    };
    Some(shaped_source(index, cc, bipolar, curve))
}

fn map_destination(dest: u16) -> Option<u8> {
    let generator = match dest {
        0x0001 => ATTENUATION,
        0x0003 => FINE_TUNE,
        0x0004 => PAN,
        0x0080 => CHORUS_SEND,
        0x0081 => REVERB_SEND,
        0x0104 => MOD_LFO_FREQ,
        0x0105 => MOD_LFO_DELAY,
        0x0114 => VIB_LFO_FREQ,
        0x0115 => VIB_LFO_DELAY,
        0x0206 => VOL_ENV_ATTACK,
        0x0207 => VOL_ENV_DECAY,
        0x0209 => VOL_ENV_RELEASE,
        0x020a => VOL_ENV_SUSTAIN,
        0x020b => VOL_ENV_DELAY,
        0x020c => VOL_ENV_HOLD,
        0x030a => MOD_ENV_ATTACK,
        0x030b => MOD_ENV_DECAY,
        0x030d => MOD_ENV_RELEASE,
        0x030e => MOD_ENV_SUSTAIN,
        0x030f => MOD_ENV_DELAY,
        0x0310 => MOD_ENV_HOLD,
        0x0500 => FILTER_FC,
        0x0501 => FILTER_Q,
        _ => return None,
    };
    Some(generator as u8)
}

fn decode_wsmp(body: &[u8]) -> Option<(u8, i8, u32, u32)> {
    if body.len() < 16 {
        return None;
    }
    let unity = u16_at(body, 4).min(127) as u8;
    let fine = i16::from_le_bytes([body[6], body[7]]).clamp(-99, 99) as i8;
    if body.len() < 20 {
        return Some((unity, fine, 0, 0));
    }
    let loops = u32_at(body, 16) as usize;
    let mut start = 0;
    let mut length = 0;
    if loops > 0 && body.len() >= 36 {
        start = u32_at(body, 28);
        length = u32_at(body, 32);
    }
    Some((unity, fine, start, length))
}

fn read_inam(data: &[u8]) -> Option<String> {
    for (chunk_id, body) in read_chunks(data).ok()? {
        let id = &chunk_id;
        if id == b"INAM" {
            let end = body
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(body.len());
            return Some(String::from_utf8_lossy(&body[..end]).into_owned());
        }
    }
    None
}

fn list_type(body: &[u8]) -> Option<&[u8; 4]> {
    body.get(..4).and_then(|bytes| bytes.try_into().ok())
}

type Chunk<'a> = ([u8; 4], &'a [u8]);

fn read_chunks(data: &[u8]) -> Result<Vec<Chunk<'_>>, Error> {
    let mut out = Vec::new();
    let mut offset = 0;
    while offset + 8 <= data.len() {
        let id: [u8; 4] = data[offset..offset + 4].try_into().unwrap();
        let size = u32_at(data, offset + 4) as usize;
        let start = offset + 8;
        let end = start
            .checked_add(size)
            .ok_or_else(|| Error::SoundFont("DLS chunk size overflows".into()))?;
        if end > data.len() {
            return Err(Error::SoundFont("truncated DLS chunk".into()));
        }
        out.push((id, &data[start..end]));
        offset = end + (size & 1);
    }
    Ok(out)
}

fn u16_at(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn u32_at(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}
