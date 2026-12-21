// SPDX-License-Identifier: GPL-3.0-or-later
//! Icom CI-V ↔ canonical state keys.
//!
//! A CI-V frame is `FE FE <to> <from> <cmd> [<sub>] [<data>…] FD`. The
//! controller (us) is usually `E0`, the radio has its own address (IC-7300
//! `94`, IC-705 `A4`, IC-9700 `A2`, IC-7610 `98`). On a CI-V bus every frame
//! we send comes back as an echo; frames not from the radio are ignored.
//! With "CI-V Transceive" on, the radio also sends frequency (`00`) and mode
//! (`01`) changes to address `00` by itself.
//!
//! Numbers are BCD. Frequencies are 5 bytes, least significant first
//! (`00 40 07 14 00` = 14.074.000 Hz); levels are 2 bytes, 0000..0255.

use crate::state::Value;

pub const PREAMBLE: u8 = 0xFE;
pub const END: u8 = 0xFD;
/// Jammer code a radio sends when two senders collided on the bus.
pub const COLLISION: u8 = 0xFC;
pub const OK: u8 = 0xFB;
pub const NG: u8 = 0xFA;

/// Icom mode codes (`01`, `04`, `06`). `CW` is the upper side; `CW-R` lower.
const MODES: &[(u8, &str)] = &[
    (0x00, "LSB"),
    (0x01, "USB"),
    (0x02, "AM"),
    (0x03, "CWU"),
    (0x04, "RTTYL"),
    (0x05, "FM"),
    (0x06, "WFM"),
    (0x07, "CWL"),
    (0x08, "RTTYU"),
    (0x17, "DV"),
];

/// One CI-V frame without preamble and end byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub to: u8,
    pub from: u8,
    /// Command, sub-command and data.
    pub body: Vec<u8>,
}

/// Take the next complete frame out of `buf`, skipping anything before a
/// preamble and frames broken by a collision. `None` until a frame is
/// complete.
pub fn take_frame(buf: &mut Vec<u8>) -> Option<Frame> {
    loop {
        let start = buf.windows(2).position(|w| w == [PREAMBLE, PREAMBLE]);
        let Some(start) = start else {
            // Keep a lone trailing FE: it may be the first half of a preamble.
            let keep = usize::from(buf.last() == Some(&PREAMBLE));
            buf.drain(..buf.len() - keep);
            return None;
        };
        buf.drain(..start);
        // Some radios send more than two FE.
        while buf.len() > 2 && buf[2] == PREAMBLE {
            buf.remove(0);
        }
        let end = buf.iter().position(|&b| b == END)?;
        let raw: Vec<u8> = buf.drain(..=end).collect();
        let inner = &raw[2..raw.len() - 1];
        if inner.len() < 3 || inner.contains(&COLLISION) || inner.contains(&PREAMBLE) {
            continue;
        }
        return Some(Frame {
            to: inner[0],
            from: inner[1],
            body: inner[2..].to_vec(),
        });
    }
}

fn bcd_byte(n: u64) -> u8 {
    (((n / 10) % 10) << 4 | (n % 10)) as u8
}

fn from_bcd_byte(b: u8) -> Option<u64> {
    let (hi, lo) = (b >> 4, b & 0x0F);
    (hi < 10 && lo < 10).then_some(u64::from(hi) * 10 + u64::from(lo))
}

/// Frequency in Hz as 5 BCD bytes, least significant first.
pub fn freq_bytes(hz: u64) -> [u8; 5] {
    let mut out = [0u8; 5];
    let mut n = hz;
    for b in out.iter_mut() {
        *b = bcd_byte(n % 100);
        n /= 100;
    }
    out
}

/// Read a frequency (4 or 5 BCD bytes, least significant first).
pub fn parse_freq(data: &[u8]) -> Option<u64> {
    if !(4..=6).contains(&data.len()) {
        return None;
    }
    let mut hz = 0u64;
    for b in data.iter().rev() {
        hz = hz * 100 + from_bcd_byte(*b)?;
    }
    Some(hz)
}

/// A level 0..=255 as 2 BCD bytes (`02 55`).
fn level_bytes(v: u64) -> [u8; 2] {
    let v = v.min(255);
    [bcd_byte(v / 100), bcd_byte(v % 100)]
}

fn parse_level(data: &[u8]) -> Option<f64> {
    match data {
        [hi, lo] => Some((from_bcd_byte(*hi)? * 100 + from_bcd_byte(*lo)?) as f64),
        _ => None,
    }
}

/// S-meter reading 0..=241 to dBm: 0 = S0, 120 = S9 (−73 dBm), 241 = S9+60.
fn smeter_dbm(v: f64) -> f64 {
    if v <= 120.0 {
        -127.0 + v / 120.0 * 54.0
    } else {
        -73.0 + (v - 120.0) / 121.0 * 60.0
    }
}

/// SWR meter reading to SWR: 0 = 1.0, 48 = 1.5, 80 = 2.0, 120 = 3.0.
fn swr(v: f64) -> f64 {
    const PTS: &[(f64, f64)] = &[
        (0.0, 1.0),
        (48.0, 1.5),
        (80.0, 2.0),
        (120.0, 3.0),
        (255.0, 6.0),
    ];
    for w in PTS.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if v <= x1 {
            return y0 + (v - x0) / (x1 - x0) * (y1 - y0);
        }
    }
    6.0
}

#[derive(Debug, Clone)]
pub struct IcomCodec {
    /// The radio's CI-V address.
    pub radio: u8,
    /// Our own address on the bus.
    pub controller: u8,
    /// Maximum output power in W, to turn the power meter into watts.
    pub max_power_w: f64,
}

impl IcomCodec {
    pub fn new(radio: u8, controller: u8, max_power_w: f64) -> Self {
        Self {
            radio,
            controller,
            max_power_w,
        }
    }

    /// A complete frame to the radio.
    pub fn frame(&self, body: &[u8]) -> Vec<u8> {
        let mut f = vec![PREAMBLE, PREAMBLE, self.radio, self.controller];
        f.extend_from_slice(body);
        f.push(END);
        f
    }

    /// Queries sent on every poll (`fast`) and every few polls. None of
    /// them carries data, so none can change anything on the radio: a
    /// `1C 00` without data only reads the TX state.
    pub fn polls(&self, fast: bool) -> Vec<Vec<u8>> {
        let bodies: &[&[u8]] = if fast {
            &[&[0x03], &[0x15, 0x02], &[0x1C, 0x00]]
        } else {
            &[
                &[0x04],
                &[0x1A, 0x06],
                &[0x14, 0x01],
                &[0x14, 0x02],
                &[0x14, 0x0A],
                &[0x16, 0x22],
                &[0x16, 0x40],
                &[0x16, 0x41],
                &[0x0F],
            ]
        };
        bodies.iter().map(|b| self.frame(b)).collect()
    }

    /// Meters that only mean something while transmitting.
    pub fn tx_polls(&self) -> Vec<Vec<u8>> {
        vec![self.frame(&[0x15, 0x11]), self.frame(&[0x15, 0x12])]
    }

    /// Frames that set a canonical key. Some keys need two frames (a data
    /// mode is the mode plus the data switch).
    pub fn encode(&self, suffix: &str, value: &Value) -> Vec<Vec<u8>> {
        let num = value.as_f64();
        let on = value.as_bool();
        let body = |b: Vec<u8>| vec![self.frame(&b)];
        match suffix {
            "rx1.vfo.a.freq" => match num {
                Some(hz) if hz >= 0.0 => {
                    let mut b = vec![0x05];
                    b.extend_from_slice(&freq_bytes(hz.round() as u64));
                    body(b)
                }
                _ => vec![],
            },
            "rx1.mode" => {
                let m = value.to_string().to_ascii_uppercase();
                let (base, data) = match m.as_str() {
                    "DIGU" | "PKTUSB" | "USB-D" => ("USB", true),
                    "DIGL" | "PKTLSB" | "LSB-D" => ("LSB", true),
                    "CW" => ("CWU", false),
                    "CWR" | "CW-R" => ("CWL", false),
                    "RTTY" => ("RTTYL", false),
                    "RTTYR" | "RTTY-R" => ("RTTYU", false),
                    "NFM" => ("FM", false),
                    other => (other, false),
                };
                let Some(&(code, _)) = MODES.iter().find(|(_, n)| *n == base) else {
                    return vec![];
                };
                let mut out = vec![self.frame(&[0x06, code])];
                // Only SSB has a data variant worth switching here; turning
                // it off again for plain SSB keeps the two in step.
                if base == "USB" || base == "LSB" {
                    out.push(self.frame(&[0x1A, 0x06, u8::from(data), u8::from(data)]));
                }
                out
            }
            "tx.ptt" => body(vec![0x1C, 0x00, u8::from(on)]),
            "rx1.split" => body(vec![0x0F, u8::from(on)]),
            "rx1.nb" => body(vec![0x16, 0x22, u8::from(on)]),
            "rx1.nr" => body(vec![0x16, 0x40, u8::from(on)]),
            "rx1.anf" => body(vec![0x16, 0x41, u8::from(on)]),
            "volume" => level(num.map(|v| v * 255.0), 0x14, 0x01, self),
            "rx1.rf_gain" => level(num.map(|v| v * 255.0), 0x14, 0x02, self),
            "tx.drive" => level(num.map(|v| v * 2.55), 0x14, 0x0A, self),
            _ => vec![],
        }
    }

    /// State keys from one frame. Echoes of our own frames, frames for
    /// someone else and OK/NG replies give nothing.
    pub fn decode(&self, f: &Frame) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        if f.from != self.radio || (f.to != self.controller && f.to != 0x00) {
            return out;
        }
        let mut push = |k: &str, v: Value| out.push((k.to_string(), v));
        let b = &f.body;
        match b.as_slice() {
            // frequency: answer to 03, or transceive 00
            [0x00 | 0x03, data @ ..] => {
                if let Some(hz) = parse_freq(data) {
                    push("rx1.vfo.a.freq", Value::Number(hz as f64));
                }
            }
            // mode (+ filter): answer to 04, or transceive 01
            [0x01 | 0x04, code, ..] => {
                if let Some((_, name)) = MODES.iter().find(|(c, _)| c == code) {
                    push("icom.mode", Value::Text((*name).into()));
                }
            }
            // data mode: 1A 06 <on> <filter>
            [0x1A, 0x06, data, ..] => push("icom.data", Value::Bool(*data != 0)),
            [0x0F, s] if *s <= 1 => push("rx1.split", Value::Bool(*s == 1)),
            [0x14, 0x01, d @ ..] => {
                if let Some(v) = parse_level(d) {
                    push("volume", Value::Number(v / 255.0));
                }
            }
            [0x14, 0x02, d @ ..] => {
                if let Some(v) = parse_level(d) {
                    push("rx1.rf_gain", Value::Number(v / 255.0));
                }
            }
            [0x14, 0x0A, d @ ..] => {
                if let Some(v) = parse_level(d) {
                    push("tx.drive", Value::Number((v / 2.55).round()));
                }
            }
            [0x15, 0x02, d @ ..] => {
                if let Some(v) = parse_level(d) {
                    push("rx1.meter.s", Value::Number(smeter_dbm(v)));
                }
            }
            // power meter: 0..143 = 0..50 %, 213 = 100 %
            [0x15, 0x11, d @ ..] => {
                if let Some(v) = parse_level(d) {
                    let pct = if v <= 143.0 {
                        v / 143.0 * 50.0
                    } else {
                        50.0 + (v - 143.0) / 70.0 * 50.0
                    };
                    let w = pct.min(120.0) / 100.0 * self.max_power_w;
                    push("tx.meter.power", Value::Number((w * 10.0).round() / 10.0));
                }
            }
            [0x15, 0x12, d @ ..] => {
                if let Some(v) = parse_level(d) {
                    push(
                        "tx.meter.swr",
                        Value::Number((swr(v) * 100.0).round() / 100.0),
                    );
                }
            }
            [0x16, 0x22, s] => push("rx1.nb", Value::Bool(*s != 0)),
            [0x16, 0x40, s] => push("rx1.nr", Value::Bool(*s != 0)),
            [0x16, 0x41, s] => push("rx1.anf", Value::Bool(*s != 0)),
            [0x1C, 0x00, s] => push("tx.ptt", Value::Bool(*s != 0)),
            _ => {}
        }
        out
    }

    /// Whether a frame is the radio's reply to something we sent (an answer,
    /// OK or NG), so the next command can go out.
    pub fn is_reply(&self, f: &Frame) -> bool {
        f.from == self.radio && f.to == self.controller
    }
}

fn level(v: Option<f64>, cmd: u8, sub: u8, c: &IcomCodec) -> Vec<Vec<u8>> {
    let Some(v) = v else { return vec![] };
    let mut b = vec![cmd, sub];
    b.extend_from_slice(&level_bytes(v.round().clamp(0.0, 255.0) as u64));
    vec![c.frame(&b)]
}

/// Combine the plain Icom mode and the data switch into a canonical mode.
pub fn canonical_mode(mode: &str, data: bool) -> String {
    match (mode, data) {
        ("USB", true) => "DIGU".into(),
        ("LSB", true) => "DIGL".into(),
        (m, _) => m.into(),
    }
}

/// Parse a raw command typed as hex, e.g. `1C 00`, `1c00` or `14 01 01 28`,
/// into a frame body (command, sub-command, data).
pub fn parse_hex(text: &str) -> Option<Vec<u8>> {
    let digits: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != ';')
        .collect();
    let digits = digits.trim_start_matches("0x");
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&digits[i..i + 2], 16).ok())
        .collect()
}

/// Hex text of bytes, for the monitor: `FE FE 94 E0 03 FD`.
pub fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codec() -> IcomCodec {
        IcomCodec::new(0x94, 0xE0, 100.0)
    }

    fn from_radio(body: &[u8]) -> Frame {
        Frame {
            to: 0xE0,
            from: 0x94,
            body: body.to_vec(),
        }
    }

    #[test]
    fn frequency_is_bcd_least_significant_first() {
        assert_eq!(freq_bytes(14_074_000), [0x00, 0x40, 0x07, 0x14, 0x00]);
        assert_eq!(
            parse_freq(&[0x00, 0x40, 0x07, 0x14, 0x00]),
            Some(14_074_000)
        );
        assert_eq!(freq_bytes(1_296_123_456), [0x56, 0x34, 0x12, 0x96, 0x12]);
        assert_eq!(parse_freq(&[0x0A, 0, 0, 0, 0]), None);
    }

    #[test]
    fn frames_are_found_in_a_stream() {
        let mut buf = vec![0x00, 0xFE, 0xFE, 0x94, 0xE0, 0x03, 0xFD, 0xFE, 0xFE, 0xE0];
        let f = take_frame(&mut buf).unwrap();
        assert_eq!((f.to, f.from, f.body), (0x94, 0xE0, vec![0x03]));
        // second frame not complete yet
        assert!(take_frame(&mut buf).is_none());
        buf.extend_from_slice(&[0x94, 0x03, 0x00, 0x40, 0x07, 0x14, 0x00, 0xFD]);
        let f = take_frame(&mut buf).unwrap();
        assert_eq!(f.from, 0x94);
        assert_eq!(parse_freq(&f.body[1..]), Some(14_074_000));
        // a collision is dropped
        let mut buf = vec![
            0xFE, 0xFE, 0x94, 0xFC, 0xFD, 0xFE, 0xFE, 0xE0, 0x94, 0xFB, 0xFD,
        ];
        let f = take_frame(&mut buf).unwrap();
        assert_eq!(f.body, vec![OK]);
    }

    #[test]
    fn our_echo_is_ignored() {
        let c = codec();
        let echo = Frame {
            to: 0x94,
            from: 0xE0,
            body: vec![0x1C, 0x00, 0x01],
        };
        assert!(c.decode(&echo).is_empty());
        assert!(!c.is_reply(&echo));
    }

    #[test]
    fn decodes_answers_and_transceive() {
        let c = codec();
        let f = c.decode(&from_radio(&[0x03, 0x00, 0x40, 0x07, 0x14, 0x00]));
        assert_eq!(
            f,
            vec![("rx1.vfo.a.freq".into(), Value::Number(14_074_000.0))]
        );
        let t = Frame {
            to: 0x00,
            from: 0x94,
            body: vec![0x00, 0x00, 0x50, 0x07, 0x14, 0x00],
        };
        assert_eq!(c.decode(&t)[0].1, Value::Number(14_075_000.0));
        assert_eq!(
            c.decode(&from_radio(&[0x04, 0x01, 0x01])),
            vec![("icom.mode".into(), Value::Text("USB".into()))]
        );
        assert_eq!(
            c.decode(&from_radio(&[0x1C, 0x00, 0x00]))[0].1,
            Value::Bool(false)
        );
        let s9 = c.decode(&from_radio(&[0x15, 0x02, 0x01, 0x20]));
        assert_eq!(s9[0].1, Value::Number(-73.0));
        let vol = c.decode(&from_radio(&[0x14, 0x01, 0x02, 0x55]));
        assert_eq!(vol[0].1, Value::Number(1.0));
        let swr2 = c.decode(&from_radio(&[0x15, 0x12, 0x00, 0x80]));
        assert_eq!(swr2[0].1, Value::Number(2.0));
        assert!(c.decode(&from_radio(&[OK])).is_empty());
    }

    #[test]
    fn encodes_sets() {
        let c = codec();
        assert_eq!(
            c.encode("rx1.vfo.a.freq", &Value::Number(7_074_000.0)),
            vec![vec![
                0xFE, 0xFE, 0x94, 0xE0, 0x05, 0x00, 0x40, 0x07, 0x07, 0x00, 0xFD
            ]]
        );
        assert_eq!(
            c.encode("volume", &Value::Number(0.5)),
            vec![c.frame(&[0x14, 0x01, 0x01, 0x28])]
        );
        assert_eq!(
            c.encode("rx1.mode", &Value::Text("DIGU".into())),
            vec![c.frame(&[0x06, 0x01]), c.frame(&[0x1A, 0x06, 0x01, 0x01])]
        );
        assert_eq!(
            c.encode("rx1.mode", &Value::Text("CWU".into())),
            vec![c.frame(&[0x06, 0x03])]
        );
        assert_eq!(
            c.encode("tx.ptt", &Value::Bool(false)),
            vec![c.frame(&[0x1C, 0x00, 0x00])]
        );
        assert!(c.encode("nonsense", &Value::Bool(true)).is_empty());
    }

    /// A poll only reads: no poll may carry data that sets something,
    /// above all not `1C 00 01` (transmit).
    #[test]
    fn polls_never_set_anything() {
        let c = codec();
        let all: Vec<Vec<u8>> = [c.polls(true), c.polls(false), c.tx_polls()].concat();
        for f in all {
            let body = &f[4..f.len() - 1];
            assert!(body.len() <= 2, "poll with data: {}", hex(&f));
            assert_ne!(body.first(), Some(&0x05), "poll sets frequency");
            assert_ne!(body.first(), Some(&0x06), "poll sets mode");
        }
    }

    #[test]
    fn hex_commands() {
        assert_eq!(parse_hex("1C 00"), Some(vec![0x1C, 0x00]));
        assert_eq!(parse_hex("14010128"), Some(vec![0x14, 0x01, 0x01, 0x28]));
        assert_eq!(parse_hex("1C 0"), None);
        assert_eq!(hex(&[0xFE, 0x03]), "FE 03");
    }

    #[test]
    fn data_mode_combines() {
        assert_eq!(canonical_mode("USB", true), "DIGU");
        assert_eq!(canonical_mode("CWU", true), "CWU");
    }
}
