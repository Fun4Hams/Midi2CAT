// SPDX-License-Identifier: GPL-3.0-or-later
//! Hamlib `rigctld` network protocol ↔ canonical state keys.
//!
//! Commands are sent in extended response mode (`+` prefix), so every
//! answer ends with an `RPRT n` line and values come as `Name: value`.
//! rigctld (without `--vfo`) acts on the current VFO; it is mapped to
//! `rx1.vfo.a`, the split TX frequency to `rx1.vfo.b`.

use crate::state::Value;

/// One poll query: the command and how to turn its answer into keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    Freq,
    Mode,
    Ptt,
    SplitFreq,
    Split,
    Level(&'static str),
    Func(&'static str),
}

/// Queried on every poll cycle.
pub const FAST_QUERIES: &[Query] = &[
    Query::Freq,
    Query::Mode,
    Query::Ptt,
    Query::Level("STRENGTH"),
];
/// Queried on every n-th cycle.
pub const SLOW_QUERIES: &[Query] = &[
    Query::Split,
    Query::SplitFreq,
    Query::Level("AF"),
    Query::Level("RF"),
    Query::Level("RFPOWER"),
    Query::Func("NR"),
    Query::Func("NB"),
    Query::Func("ANF"),
    Query::Func("MUTE"),
    Query::Func("LOCK"),
];
/// Queried on every cycle while transmitting.
pub const TX_QUERIES: &[Query] = &[Query::Level("RFPOWER_METER_WATTS"), Query::Level("SWR")];

const FUNCS: &[(&str, &str)] = &[
    ("NR", "rx1.nr"),
    ("NB", "rx1.nb"),
    ("ANF", "rx1.anf"),
    ("MUTE", "mute"),
    ("LOCK", "rx1.lock"),
];

impl Query {
    pub fn command(&self) -> String {
        match self {
            Query::Freq => "+f".into(),
            Query::Mode => "+m".into(),
            Query::Ptt => "+t".into(),
            Query::SplitFreq => "+i".into(),
            Query::Split => "+s".into(),
            Query::Level(l) => format!("+l {l}"),
            Query::Func(f) => format!("+u {f}"),
        }
    }

    /// Parse the extended-mode answer (all lines up to `RPRT`).
    /// Returns key suffixes (without `radio.<endpoint>.`).
    pub fn parse(&self, lines: &[String]) -> Vec<(String, Value)> {
        let mut values = lines
            .iter()
            .skip(1) // echo of the command, e.g. "get_freq:"
            .filter(|l| !l.starts_with("RPRT"))
            .filter_map(|l| {
                l.split_once(':')
                    .map(|(_, v)| v.trim().to_string())
                    .or(Some(l.trim().to_string()))
            });
        let mut out = Vec::new();
        let num = |s: Option<String>| s.and_then(|v| v.parse::<f64>().ok());
        match self {
            Query::Freq => {
                if let Some(f) = num(values.next()) {
                    out.push(("rx1.vfo.a.freq".into(), Value::Number(f)));
                }
            }
            Query::SplitFreq => {
                if let Some(f) = num(values.next()) {
                    out.push(("rx1.vfo.b.freq".into(), Value::Number(f)));
                }
            }
            Query::Mode => {
                if let Some(m) = values.next() {
                    out.push(("rx1.mode".into(), Value::Text(from_hamlib_mode(&m))));
                }
                if let Some(w) = num(values.next()) {
                    out.push(("rx1.filter.width".into(), Value::Number(w)));
                }
            }
            Query::Ptt => {
                if let Some(p) = num(values.next()) {
                    out.push(("tx.ptt".into(), Value::Bool(p != 0.0)));
                }
            }
            Query::Split => {
                if let Some(s) = num(values.next()) {
                    out.push(("rx1.split".into(), Value::Bool(s != 0.0)));
                }
            }
            Query::Level(l) => {
                if let Some(v) = num(values.next()) {
                    let kv = match *l {
                        // dB relative to S9 → dBm
                        "STRENGTH" => ("rx1.meter.s", v - 73.0),
                        "AF" => ("volume", v),
                        "RF" => ("rx1.rf_gain", v),
                        "RFPOWER" => ("tx.drive", (v * 100.0).round()),
                        "RFPOWER_METER_WATTS" => ("tx.meter.power", v),
                        "SWR" => ("tx.meter.swr", v),
                        _ => return out,
                    };
                    out.push((kv.0.into(), Value::Number(kv.1)));
                }
            }
            Query::Func(f) => {
                if let (Some(v), Some((_, key))) =
                    (num(values.next()), FUNCS.iter().find(|(n, _)| n == f))
                {
                    out.push(((*key).into(), Value::Bool(v != 0.0)));
                }
            }
        }
        out
    }
}

/// Mode names shared by all endpoints (as Thetis and the Yaesu dialect use
/// them) and their Hamlib spelling. Names not listed pass through unchanged.
const MODE_NAMES: &[(&str, &str)] = &[
    ("CWU", "CW"),
    ("CWL", "CWR"),
    ("DIGU", "PKTUSB"),
    ("DIGL", "PKTLSB"),
    ("DIGFM", "PKTFM"),
    ("RTTYL", "RTTY"),
    ("RTTYU", "RTTYR"),
    ("NFM", "FM"),
    ("WFM", "WFM"),
];

/// Hamlib's name for a mode given in the shared spelling (`CWU` → `CW`).
pub fn to_hamlib_mode(mode: &str) -> String {
    let m = mode.trim().to_ascii_uppercase();
    MODE_NAMES
        .iter()
        .find(|(ours, _)| *ours == m)
        .map_or(m.clone(), |(_, h)| h.to_string())
}

/// The shared spelling of a mode rigctld reports (`PKTUSB` → `DIGU`), so
/// profiles work the same with every endpoint.
pub fn from_hamlib_mode(mode: &str) -> String {
    let m = mode.trim().to_ascii_uppercase();
    MODE_NAMES
        .iter()
        .find(|(ours, h)| *h == m && *ours != "NFM")
        .map_or(m.clone(), |(ours, _)| ours.to_string())
}

/// Encode a canonical key (suffix after `radio.<endpoint>.`) as a rigctld
/// set command. `mode` is the current mode, needed to change the passband.
pub fn encode(suffix: &str, value: &Value, mode: Option<&str>) -> Option<String> {
    let b = |v: &Value| if v.as_bool() { 1 } else { 0 };
    let n = |v: &Value| v.as_f64();
    if let Some((f, _)) = FUNCS.iter().find(|(_, k)| *k == suffix) {
        return Some(format!("+U {f} {}", b(value)));
    }
    Some(match suffix {
        "rx1.vfo.a.freq" => format!("+F {}", n(value)?.round() as i64),
        "rx1.vfo.b.freq" => format!("+I {}", n(value)?.round() as i64),
        "rx1.mode" => format!("+M {} 0", to_hamlib_mode(&value.to_string())),
        "rx1.filter.width" => format!("+M {} {}", to_hamlib_mode(mode?), n(value)?.round() as i64),
        "rx1.split" => format!("+S {} VFOB", b(value)),
        "tx.ptt" => format!("+T {}", b(value)),
        "volume" => format!("+L AF {:.3}", n(value)?.clamp(0.0, 1.0)),
        "rx1.rf_gain" => format!("+L RF {:.3}", n(value)?.clamp(0.0, 1.0)),
        "tx.drive" => format!("+L RFPOWER {:.2}", (n(value)? / 100.0).clamp(0.0, 1.0)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    #[test]
    fn parses_extended_answers() {
        assert_eq!(
            Query::Freq.parse(&lines("get_freq:\nFrequency: 14074000\nRPRT 0")),
            vec![("rx1.vfo.a.freq".into(), Value::Number(14_074_000.0))]
        );
        assert_eq!(
            Query::Mode.parse(&lines("get_mode:\nMode: PKTUSB\nPassband: 3000\nRPRT 0")),
            vec![
                ("rx1.mode".into(), Value::Text("DIGU".into())),
                ("rx1.filter.width".into(), Value::Number(3000.0))
            ]
        );
        assert_eq!(
            Query::Level("STRENGTH").parse(&lines("get_level: STRENGTH\n-10\nRPRT 0")),
            vec![("rx1.meter.s".into(), Value::Number(-83.0))]
        );
        assert_eq!(
            Query::Func("NR").parse(&lines("get_func: NR\n1\nRPRT 0")),
            vec![("rx1.nr".into(), Value::Bool(true))]
        );
        // Unsupported by the rig: nothing.
        assert!(Query::Level("SWR")
            .parse(&lines("get_level: SWR\nRPRT -11"))
            .is_empty());
    }

    #[test]
    fn mode_names_follow_hamlib() {
        assert_eq!(
            encode("rx1.mode", &Value::Text("CWU".into()), None).unwrap(),
            "+M CW 0"
        );
        assert_eq!(
            encode("rx1.mode", &Value::Text("DIGU".into()), None).unwrap(),
            "+M PKTUSB 0"
        );
        assert_eq!(
            encode("rx1.mode", &Value::Text("AM".into()), None).unwrap(),
            "+M AM 0"
        );
        assert_eq!(
            encode("rx1.filter.width", &Value::Number(500.0), Some("CWU")).unwrap(),
            "+M CW 500"
        );
        assert_eq!(from_hamlib_mode("CW"), "CWU");
        assert_eq!(from_hamlib_mode("PKTLSB"), "DIGL");
        assert_eq!(from_hamlib_mode("FM"), "FM");
        assert_eq!(from_hamlib_mode("USB"), "USB");
    }

    #[test]
    fn encodes_set_commands() {
        assert_eq!(
            encode("rx1.vfo.a.freq", &Value::Number(7_074_000.4), None).unwrap(),
            "+F 7074000"
        );
        assert_eq!(
            encode("rx1.mode", &Value::Text("usb".into()), None).unwrap(),
            "+M USB 0"
        );
        assert_eq!(
            encode("rx1.filter.width", &Value::Number(1800.0), Some("LSB")).unwrap(),
            "+M LSB 1800"
        );
        assert_eq!(encode("tx.ptt", &Value::Bool(true), None).unwrap(), "+T 1");
        assert_eq!(
            encode("rx1.rf_gain", &Value::Number(0.5), None).unwrap(),
            "+L RF 0.500"
        );
        assert_eq!(
            encode("rx1.lock", &Value::Bool(true), None).unwrap(),
            "+U LOCK 1"
        );
        assert_eq!(
            encode("rx1.nb", &Value::Bool(false), None).unwrap(),
            "+U NB 0"
        );
        assert_eq!(
            encode("tx.drive", &Value::Number(50.0), None).unwrap(),
            "+L RFPOWER 0.50"
        );
        assert_eq!(encode("rx1.dds", &Value::Number(1.0), None), None);
    }
}
