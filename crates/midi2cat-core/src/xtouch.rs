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

/// Behringer X-Touch / X-Touch Extender (Mackie Control mode over USB, or
/// Xctl over Ethernet).
pub mod universal {
    use super::LcdColor;

    /// Colour scribble strip: `F0 00 00 66 58 (20+strip) color c1..c14 F7`.
    /// `strip` is 0..=7; 7 characters per line.
    pub fn scribble_sysex(
        strip: u8,
        color: LcdColor,
        inverted: bool,
        upper: &str,
        lower: &str,
    ) -> Vec<u8> {
        let mut c = color as u8;
        if inverted {
            c |= 0x40;
        }
        let mut msg = vec![0xF0, 0x00, 0x00, 0x66, 0x58, 0x20 + (strip & 7), c];
        for line in [upper, lower] {
            let mut chars: Vec<u8> = line
                .chars()
                .map(|ch| {
                    if ch.is_ascii() && !ch.is_ascii_control() {
                        ch as u8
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

    fn mc_text(line: &str, len: usize) -> Vec<u8> {
        let mut chars: Vec<u8> = line
            .chars()
            .map(|ch| {
                if ch.is_ascii() && !ch.is_ascii_control() {
                    ch as u8
                } else {
                    b'?'
                }
            })
            .take(len)
            .collect();
        chars.resize(len, b' ');
        chars
    }

    /// Mackie Control LCD text for one strip (USB / MC mode):
    /// `F0 00 00 66 14 12 offset chars F7`, upper line at `strip*7`, lower
    /// line at `56 + strip*7`.
    pub fn mc_lcd_messages(strip: u8, upper: &str, lower: &str) -> Vec<Vec<u8>> {
        let strip = strip & 7;
        [(0u8, upper), (56u8, lower)]
            .into_iter()
            .map(|(base, line)| {
                let mut m = vec![0xF0, 0x00, 0x00, 0x66, 0x14, 0x12, base + strip * 7];
                m.extend(mc_text(line, 7));
                m.push(0xF7);
                m
            })
            .collect()
    }

    /// Scribble strip colours for all 8 strips in MC mode (X-Touch firmware
    /// 1.21+): `F0 00 00 66 14 72 c1..c8 F7`.
    pub fn mc_color_message(colors: &[u8; 8]) -> Vec<u8> {
        let mut m = vec![0xF0, 0x00, 0x00, 0x66, 0x14, 0x72];
        m.extend(colors.iter().map(|c| c & 7));
        m.push(0xF7);
        m
    }

    /// Timecode display in pure Xctl mode (Ethernet): raw segment bitmaps
    /// on CC 98..107 (left to right), CC 114..123 for a digit with its dot.
    pub fn xctl_timecode_messages(text: &str) -> Vec<Vec<u8>> {
        xctl_digits_messages(text, 98, 10)
    }

    /// The 2-digit assignment display in Xctl mode: CC 96/97 (112/113 with dot).
    pub fn xctl_assignment_messages(text: &str) -> Vec<Vec<u8>> {
        xctl_digits_messages(text, 96, 2)
    }

    fn xctl_digits_messages(text: &str, first_cc: u8, count: usize) -> Vec<Vec<u8>> {
        // (segments, dot) per digit, right-aligned.
        let mut digits: Vec<(u8, bool)> = Vec::new();
        for c in text.chars() {
            if c == '.' || c == ',' {
                match digits.last_mut() {
                    Some(d) if !d.1 => d.1 = true,
                    _ => digits.push((0, true)),
                }
            } else {
                digits.push((super::segment_pattern(c), false));
            }
        }
        let skip = digits.len().saturating_sub(count);
        let digits = &digits[skip..];
        let mut full = vec![(0u8, false); count - digits.len()];
        full.extend_from_slice(digits);
        full.iter()
            .enumerate()
            .map(|(i, (seg, dot))| {
                let cc = first_cc + i as u8 + if *dot { 16 } else { 0 };
                vec![0xB0, cc, seg & 0x7F]
            })
            .collect()
    }

    /// Mackie Control 7-segment character code (`.` handled by the caller).
    fn mc_char(c: char) -> u8 {
        let b = c.to_ascii_uppercase() as u32;
        match b {
            0x40..=0x5F => (b - 0x40) as u8,
            0x20..=0x3F => b as u8,
            _ => 0x20,
        }
    }

    /// Mackie Control timecode display (10 digits): CC 0x40 (rightmost) …
    /// 0x49 (leftmost) on channel 1. Text is right-aligned; `.` lights the
    /// dot of the preceding digit.
    pub fn timecode_messages(text: &str) -> Vec<Vec<u8>> {
        digits_messages(text, 0x40, 10)
    }

    /// The 2-digit "assignment" display: CC 0x4A/0x4B.
    pub fn assignment_messages(text: &str) -> Vec<Vec<u8>> {
        digits_messages(text, 0x4A, 2)
    }

    fn digits_messages(text: &str, first_cc: u8, count: usize) -> Vec<Vec<u8>> {
        let mut digits: Vec<u8> = Vec::new();
        for c in text.chars() {
            if c == '.' || c == ',' {
                match digits.last_mut() {
                    Some(d) if *d & 0x40 == 0 => *d |= 0x40,
                    _ => digits.push(0x20 | 0x40),
                }
            } else {
                digits.push(mc_char(c));
            }
        }
        let skip = digits.len().saturating_sub(count);
        let digits = &digits[skip..];
        let pad = count - digits.len();
        let mut full = vec![0x20u8; pad];
        full.extend_from_slice(digits);
        // CC first_cc is the rightmost digit.
        full.iter()
            .rev()
            .enumerate()
            .map(|(i, v)| vec![0xB0, first_cc + i as u8, *v])
            .collect()
    }

    /// Channel meter: channel pressure `(strip << 4) | level`, level 0..=13
    /// (12 = clip LED threshold area, 14 = clip on).
    pub fn meter_message(strip: u8, level: f64) -> Vec<u8> {
        let l = (level.clamp(0.0, 1.0) * 13.0).round() as u8;
        vec![0xD0, ((strip & 7) << 4) | l]
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn scribble() {
            let m = scribble_sysex(2, LcdColor::Cyan, false, "VFO A", "7.074");
            assert_eq!(&m[..7], &[0xF0, 0x00, 0x00, 0x66, 0x58, 0x22, 6]);
            assert_eq!(m.len(), 22);
        }

        #[test]
        fn timecode_right_aligned() {
            let msgs = timecode_messages("14.074.000");
            assert_eq!(msgs.len(), 10);
            // Rightmost digit first: '0'.
            assert_eq!(msgs[0], vec![0xB0, 0x40, b'0']);
            // Digit 3 from the right is '4' with a dot.
            assert_eq!(msgs[3], vec![0xB0, 0x43, b'4' | 0x40]);
            // Leftmost two are blank.
            assert_eq!(msgs[9], vec![0xB0, 0x49, 0x20]);
        }

        #[test]
        fn meter() {
            assert_eq!(meter_message(1, 1.0), vec![0xD0, 0x1D]);
        }
    }
}

#[cfg(test)]
mod universal_tests {
    use super::universal::*;

    #[test]
    fn mc_lcd_offsets() {
        let m = mc_lcd_messages(2, "RX2", "LSB");
        assert_eq!(&m[0][..7], &[0xF0, 0, 0, 0x66, 0x14, 0x12, 14]);
        assert_eq!(&m[0][7..14], b"RX2    ");
        assert_eq!(m[1][6], 56 + 14);
        assert_eq!(*m[1].last().unwrap(), 0xF7);
    }

    #[test]
    fn xctl_timecode() {
        let m = xctl_timecode_messages("14.074.000");
        assert_eq!(m.len(), 10);
        // "14.074.000" is 8 digits: two blanks first.
        assert_eq!(m[0], vec![0xB0, 98, 0]);
        assert_eq!(m[2], vec![0xB0, 100, crate::xtouch::segment_pattern('1')]);
        // '4' carries the dot: CC 101 + 16.
        assert_eq!(m[3], vec![0xB0, 117, crate::xtouch::segment_pattern('4')]);
        assert_eq!(m[9], vec![0xB0, 107, crate::xtouch::segment_pattern('0')]);
    }

    #[test]
    fn mc_colors() {
        let m = mc_color_message(&[6, 2, 1, 7, 7, 7, 7, 7]);
        assert_eq!(
            m,
            vec![0xF0, 0, 0, 0x66, 0x14, 0x72, 6, 2, 1, 7, 7, 7, 7, 7, 0xF7]
        );
    }
}
