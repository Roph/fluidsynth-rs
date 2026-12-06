use std::fmt;
use std::io;

/// Recoverable failure from loading a SoundFont or addressing the synth.
#[derive(Debug)]
pub enum Error {
    /// The bytes are not a usable SoundFont 2 bank.
    SoundFont(String),
    /// The MIDI channel index is outside the synthesizer's channel count.
    Channel,
    /// The SoundFont id is not loaded.
    Font,
    /// The requested bank and program are not in the selected SoundFont.
    Preset,
    /// Reading a SoundFont from disk failed.
    Io(io::Error),
    /// A Standard MIDI file could not be read.
    Midi(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::SoundFont(msg) => write!(f, "invalid SoundFont: {msg}"),
            Error::Channel => write!(f, "MIDI channel is out of range"),
            Error::Font => write!(f, "SoundFont id is out of range"),
            Error::Preset => write!(f, "preset was not found in the SoundFont"),
            Error::Io(err) => write!(f, "failed to read SoundFont: {err}"),
            Error::Midi(msg) => write!(f, "invalid MIDI file: {msg}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Error::Io(value)
    }
}
