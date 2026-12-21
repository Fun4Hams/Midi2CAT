// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal MIDI message parsing.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiMessage {
    NoteOn {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    NoteOff {
        channel: u8,
        note: u8,
        velocity: u8,
    },
    ControlChange {
        channel: u8,
        cc: u8,
        value: u8,
    },
    ProgramChange {
        channel: u8,
        program: u8,
    },
    /// 14-bit value, 0..=16383 (8192 = centre).
    PitchBend {
        channel: u8,
        value: u16,
    },
    PolyPressure {
        channel: u8,
        note: u8,
        value: u8,
    },
    ChannelPressure {
        channel: u8,
        value: u8,
    },
    SysEx(Vec<u8>),
    Other(Vec<u8>),
}

impl MidiMessage {
    /// Parse one complete MIDI message. Channels are reported as 1..=16.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let status = *bytes.first()?;
        if status == 0xF0 {
            return Some(MidiMessage::SysEx(bytes.to_vec()));
        }
        let channel = (status & 0x0F) + 1;
        let d1 = bytes.get(1).copied().unwrap_or(0) & 0x7F;
        let d2 = bytes.get(2).copied().unwrap_or(0) & 0x7F;
        Some(match status & 0xF0 {
            // Note on with velocity 0 is a note off by convention.
            0x90 if d2 == 0 => MidiMessage::NoteOff {
                channel,
                note: d1,
                velocity: 0,
            },
            0x90 => MidiMessage::NoteOn {
                channel,
                note: d1,
                velocity: d2,
            },
            0x80 => MidiMessage::NoteOff {
                channel,
                note: d1,
                velocity: d2,
            },
            0xA0 => MidiMessage::PolyPressure {
                channel,
                note: d1,
                value: d2,
            },
            0xB0 => MidiMessage::ControlChange {
                channel,
                cc: d1,
                value: d2,
            },
            0xC0 => MidiMessage::ProgramChange {
                channel,
                program: d1,
            },
            0xD0 => MidiMessage::ChannelPressure { channel, value: d1 },
            0xE0 => MidiMessage::PitchBend {
                channel,
                value: (d2 as u16) << 7 | d1 as u16,
            },
            _ => MidiMessage::Other(bytes.to_vec()),
        })
    }
}

impl fmt::Display for MidiMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiMessage::NoteOn {
                channel,
                note,
                velocity,
            } => write!(f, "ch{channel:<2} note-on  {note:3} vel {velocity}"),
            MidiMessage::NoteOff {
                channel,
                note,
                velocity,
            } => write!(f, "ch{channel:<2} note-off {note:3} vel {velocity}"),
            MidiMessage::ControlChange { channel, cc, value } => {
                write!(f, "ch{channel:<2} cc       {cc:3} val {value}")
            }
            MidiMessage::ProgramChange { channel, program } => {
                write!(f, "ch{channel:<2} program  {program:3}")
            }
            MidiMessage::PitchBend { channel, value } => {
                write!(f, "ch{channel:<2} pitchbend    val {value}")
            }
            MidiMessage::PolyPressure {
                channel,
                note,
                value,
            } => write!(f, "ch{channel:<2} poly-at  {note:3} val {value}"),
            MidiMessage::ChannelPressure { channel, value } => {
                write!(f, "ch{channel:<2} chan-at      val {value}")
            }
            MidiMessage::SysEx(b) | MidiMessage::Other(b) => {
                let label = if matches!(self, MidiMessage::SysEx(_)) {
                    "sysex"
                } else {
                    "other"
                };
                write!(f, "{label} ")?;
                for x in b {
                    write!(f, "{x:02X} ")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_messages() {
        assert_eq!(
            MidiMessage::parse(&[0xB0, 0x3C, 0x41]),
            Some(MidiMessage::ControlChange {
                channel: 1,
                cc: 60,
                value: 65
            })
        );
        assert_eq!(
            MidiMessage::parse(&[0x90, 0x10, 0x00]),
            Some(MidiMessage::NoteOff {
                channel: 1,
                note: 16,
                velocity: 0
            })
        );
        assert_eq!(
            MidiMessage::parse(&[0xE0, 0x00, 0x40]),
            Some(MidiMessage::PitchBend {
                channel: 1,
                value: 8192
            })
        );
    }
}
