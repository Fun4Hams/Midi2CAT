// SPDX-License-Identifier: GPL-3.0-or-later
//! Elgato Stream Deck as a surface.
//!
//! The Stream Deck is a USB HID device, not MIDI. To keep one mapping model
//! (and MIDI-learn), its inputs are turned into MIDI messages on channel 1:
//!
//! - key `n` (0 = top left, row by row): note `n`, velocity 127 / 0
//! - dial `n` turned (Stream Deck +): CC `n`, two's complement delta
//! - dial `n` pressed: note `64 + n`
//! - touch strip tapped above dial `n`: note `72 + n`
//!
//! Feedback goes the other way as private sysex messages (manufacturer id
//! 7D, "non-commercial"), which the Stream Deck adapter renders into key
//! images:
//!
//! - key colour: `F0 7D 01 key state colour F7` (state 0 off, 1 on, 2 blink)
//! - text: `F0 7D 02 target index colour text… F7` (target 0 = key,
//!   1 = dial field on the Stream Deck + LCD; `|` starts a second line)

use crate::xtouch::LcdColor;

pub const DIAL_PUSH_NOTE: u8 = 64;
pub const TOUCH_NOTE: u8 = 72;

const SYSEX_ID: u8 = 0x7D;
const MSG_LED: u8 = 0x01;
const MSG_TEXT: u8 = 0x02;

/// Where a text goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Key(u8),
    Dial(u8),
}

/// A decoded feedback message for the Stream Deck adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    Led {
        key: u8,
        state: u8,
        color: LcdColor,
    },
    Text {
        target: Target,
        color: Option<LcdColor>,
        text: String,
    },
}

pub fn led_message(key: u8, state: u8, color: LcdColor) -> Vec<u8> {
    vec![
        0xF0,
        SYSEX_ID,
        MSG_LED,
        key & 0x7F,
        state.min(2),
        color as u8,
        0xF7,
    ]
}

pub fn text_message(target: Target, color: Option<LcdColor>, text: &str) -> Vec<u8> {
    let (t, i) = match target {
        Target::Key(n) => (0, n),
        Target::Dial(n) => (1, n),
    };
    let mut m = vec![
        0xF0,
        SYSEX_ID,
        MSG_TEXT,
        t,
        i & 0x7F,
        color.map(|c| c as u8).unwrap_or(0x7F),
    ];
    m.extend(text.chars().take(64).map(|c| {
        if c.is_ascii() && !c.is_ascii_control() {
            c as u8
        } else {
            b'?'
        }
    }));
    m.push(0xF7);
    m
}

/// Parses a display name such as `key3` or `dial0`.
pub fn parse_target(display: &str) -> Option<Target> {
    if let Some(n) = display.strip_prefix("key") {
        return n.parse().ok().filter(|n| *n < 128).map(Target::Key);
    }
    if let Some(n) = display.strip_prefix("dial") {
        return n.parse().ok().filter(|n| *n < 16).map(Target::Dial);
    }
    None
}

pub fn color_from_u8(v: u8) -> LcdColor {
    match v {
        0 => LcdColor::Black,
        1 => LcdColor::Red,
        2 => LcdColor::Green,
        3 => LcdColor::Yellow,
        4 => LcdColor::Blue,
        5 => LcdColor::Magenta,
        6 => LcdColor::Cyan,
        _ => LcdColor::White,
    }
}

/// Decodes a feedback message for the adapter; other bytes give `None`.
pub fn parse(bytes: &[u8]) -> Option<Output> {
    let body = bytes
        .strip_prefix(&[0xF0, SYSEX_ID])?
        .strip_suffix(&[0xF7])?;
    match body {
        [MSG_LED, key, state, color] => Some(Output::Led {
            key: *key,
            state: *state,
            color: color_from_u8(*color),
        }),
        [MSG_TEXT, t, i, color, text @ ..] => Some(Output::Text {
            target: if *t == 0 {
                Target::Key(*i)
            } else {
                Target::Dial(*i)
            },
            color: (*color != 0x7F).then(|| color_from_u8(*color)),
            text: text.iter().map(|b| *b as char).collect(),
        }),
        _ => None,
    }
}

/// The RGB colour used to draw a [`LcdColor`] on a key.
pub fn rgb(c: LcdColor) -> [u8; 3] {
    match c {
        LcdColor::Black => [0, 0, 0],
        LcdColor::Red => [200, 30, 30],
        LcdColor::Green => [30, 160, 60],
        LcdColor::Yellow => [210, 180, 20],
        LcdColor::Blue => [40, 80, 200],
        LcdColor::Magenta => [180, 40, 180],
        LcdColor::Cyan => [20, 170, 190],
        LcdColor::White => [230, 230, 230],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let m = led_message(5, 2, LcdColor::Red);
        assert_eq!(
            parse(&m),
            Some(Output::Led {
                key: 5,
                state: 2,
                color: LcdColor::Red
            })
        );
        let m = text_message(Target::Dial(1), None, "AF|0.50ü");
        assert_eq!(
            parse(&m),
            Some(Output::Text {
                target: Target::Dial(1),
                color: None,
                text: "AF|0.50?".into()
            })
        );
        assert_eq!(parse(&[0x90, 1, 127]), None);
        assert_eq!(parse_target("key12"), Some(Target::Key(12)));
        assert_eq!(parse_target("dial3"), Some(Target::Dial(3)));
        assert_eq!(parse_target("scribble1"), None);
    }
}
