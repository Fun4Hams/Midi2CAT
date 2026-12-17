// SPDX-License-Identifier: GPL-3.0-or-later
//! Behringer X-Touch One in its standard MIDI modes ("CChg"/"CChgRel").
//!
//! Source: X-Touch One Quick Start Guide, "X-Touch One Modes" table.
//!
//! | Element      | Sends                                   | Receives |
//! |--------------|-----------------------------------------|----------|
//! | Buttons      | CC 0..=34, 127 push / 0 release         | CC 0..=34: 0–63 off, 64 blink, 65–127 on |
//! | Fader        | CC 70, 0..=127                          | CC 70 moves the motor fader |
//! | Fader touch  | Note 110, velocity 127 touch / 0 release | – |
//! | Encoder      | CC 80, absolute 0..=127, or relative 65 = +1, 1 = −1 | CC 80 sets the LED ring |
//! | Jog wheel    | CC 88, 65 = clockwise, 1 = counter-clockwise | – |
//! | Foot switch  | CC 64, 127 / 0                          | – |
//! | Level meter  | –                                       | CC 90, 0..=127 |
//! | LCD          | –                                       | SysEx, see [`lcd_sysex`] |
//! | 7-segment    | –                                       | SysEx, see [`segment_sysex`] |

pub const CC_FADER: u8 = 70;
pub const NOTE_FADER_TOUCH: u8 = 110;
pub const CC_ENCODER: u8 = 80;
pub const CC_JOG: u8 = 88;
pub const CC_FOOTSWITCH: u8 = 64;
pub const CC_METER: u8 = 90;
pub const BUTTON_CCS: std::ops::RangeInclusive<u8> = 0..=34;
/// Device id in the SysEx header given by the guide.
pub const DEFAULT_DEVICE_ID: u8 = 0x41;

/// LED states for a button (value of the CC sent to the button).
pub const LED_OFF: u8 = 0;
pub const LED_BLINK: u8 = 64;
pub const LED_ON: u8 = 127;

/// LCD backlight colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LcdColor {
    Black = 0,
    Red = 1,
    Green = 2,
    Yellow = 3,
    Blue = 4,
    Magenta = 5,
    Cyan = 6,
    White = 7,
}

/// LCD: two lines of 7 characters with a coloured backlight.
/// `F0 00 20 32 dd 4C 00 cc c1..c14 F7`.
pub fn lcd_sysex(
    device_id: u8,
    color: LcdColor,
    upper: &str,
    lower: &str,
    invert_upper: bool,
    invert_lower: bool,
) -> Vec<u8> {
    let mut cc = color as u8;
    if invert_upper {
        cc |= 1 << 4;
    }
    if invert_lower {
        cc |= 1 << 5;
    }
    let mut msg = vec![0xF0, 0x00, 0x20, 0x32, device_id, 0x4C, 0x00, cc];
    for line in [upper, lower] {
        let mut chars: Vec<u8> = line
            .chars()
            .map(|c| {
                if c.is_ascii() && !c.is_ascii_control() {
                    c as u8
                } else {
                    b'?'
                }
            })
            .take(7)
            .collect();
        chars.resize(7, b' ');
        msg.extend(chars);
    }
    msg.push(0xF7);
    msg
}

/// Number of digits in the 7-segment display.
pub const SEGMENT_DIGITS: usize = 12;

/// 7-segment display: `F0 00 20 32 dd 37 s1..s12 d1 d2 F7`.
///
/// A `.` lights the dot of the preceding digit, so `"14.074.000"` uses 8
/// digits. Text is right-aligned; characters without a 7-segment shape are
/// shown blank.
pub fn segment_sysex(device_id: u8, text: &str) -> Vec<u8> {
    let mut digits: Vec<(u8, bool)> = Vec::new();
    for c in text.chars() {
        if c == '.' || c == ',' {
            match digits.last_mut() {
                Some(last) if !last.1 => last.1 = true,
                _ => digits.push((0, true)),
            }
        } else {
            digits.push((segment_pattern(c), false));
        }
    }
    // Keep the rightmost digits and right-align.
    let skip = digits.len().saturating_sub(SEGMENT_DIGITS);
    let digits = &digits[skip..];
    let pad = SEGMENT_DIGITS - digits.len();

    let mut segs = [0u8; SEGMENT_DIGITS];
    let mut dots: u16 = 0;
    for (i, (pattern, dot)) in digits.iter().enumerate() {
        segs[pad + i] = *pattern;
        if *dot {
            dots |= 1 << (pad + i);
        }
    }
    let mut msg = vec![0xF0, 0x00, 0x20, 0x32, device_id, 0x37];
    msg.extend_from_slice(&segs);
    msg.push((dots & 0x7F) as u8);
    msg.push(((dots >> 7) & 0x1F) as u8);
    msg.push(0xF7);
    msg
}

/// Segment bits: bit 0 = a (top) … bit 6 = g (middle).
pub fn segment_pattern(c: char) -> u8 {
    match c {
        '0' | 'O' | 'D' => 0x3F,
        '1' | 'I' => 0x06,
        '2' | 'Z' => 0x5B,
        '3' => 0x4F,
        '4' => 0x66,
        '5' | 'S' | 's' => 0x6D,
        '6' => 0x7D,
        '7' => 0x07,
        '8' | 'B' => 0x7F,
        '9' | 'g' => 0x6F,
        'A' | 'a' => 0x77,
        'b' => 0x7C,
        'C' => 0x39,
        'c' => 0x58,
        'd' => 0x5E,
        'E' | 'e' => 0x79,
        'F' | 'f' => 0x71,
        'G' => 0x3D,
        'H' => 0x76,
        'h' => 0x74,
        'i' => 0x04,
        'J' | 'j' => 0x1E,
        'L' | 'l' => 0x38,
        'n' | 'N' => 0x54,
        'o' => 0x5C,
        'P' | 'p' => 0x73,
        'q' | 'Q' => 0x67,
        'r' | 'R' => 0x50,
        't' | 'T' => 0x78,
        'U' | 'V' => 0x3E,
        'u' | 'v' => 0x1C,
        'y' | 'Y' => 0x6E,
        '-' => 0x40,
        '_' => 0x08,
        '=' => 0x48,
        _ => 0x00,
    }
}

/// Formats a frequency in Hz for the 12-digit display as `MHz.kHz.Hz`,
/// e.g. `14074000` → `"14.074.000"`.
pub fn format_frequency(hz: u64) -> String {
    let mhz = hz / 1_000_000;
    let khz = (hz / 1_000) % 1_000;
    let rest = hz % 1_000;
    format!("{mhz}.{khz:03}.{rest:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcd_message_layout() {
        let m = lcd_sysex(0x41, LcdColor::Green, "Midi2", "CAT", false, true);
        assert_eq!(&m[..8], &[0xF0, 0x00, 0x20, 0x32, 0x41, 0x4C, 0x00, 0x22]);
        assert_eq!(&m[8..15], b"Midi2  ");
        assert_eq!(&m[15..22], b"CAT    ");
        assert_eq!(m.len(), 23);
        assert_eq!(*m.last().unwrap(), 0xF7);
    }

    #[test]
    fn segment_frequency_right_aligned_with_dots() {
        let m = segment_sysex(0x41, "14.074.000");
        assert_eq!(&m[..6], &[0xF0, 0x00, 0x20, 0x32, 0x41, 0x37]);
        let segs = &m[6..18];
        // 8 digits right-aligned in 12 → first 4 blank.
        assert_eq!(&segs[..4], &[0, 0, 0, 0]);
        assert_eq!(segs[4], segment_pattern('1'));
        assert_eq!(segs[5], segment_pattern('4'));
        assert_eq!(segs[11], segment_pattern('0'));
        // Dots after digit index 5 ("4") and 8 ("4").
        let dots = m[18] as u16 | (m[19] as u16) << 7;
        assert_eq!(dots, (1 << 5) | (1 << 8));
        assert_eq!(m.len(), 21);
    }

    #[test]
    fn frequency_format() {
        assert_eq!(format_frequency(14_074_000), "14.074.000");
        assert_eq!(format_frequency(1_838_050), "1.838.050");
        assert_eq!(format_frequency(10_489_550_000), "10489.550.000");
    }

    #[test]
    fn long_text_keeps_rightmost_digits() {
        let m = segment_sysex(0x41, "1234567890123");
        assert_eq!(m[6], segment_pattern('2'));
    }
}
