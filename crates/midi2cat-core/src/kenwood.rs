// SPDX-License-Identifier: GPL-3.0-or-later
//! Kenwood-style CAT (`FA00014074000;`) and the Thetis/PowerSDR `ZZ`
//! dialect ↔ canonical state keys.
//!
//! Every message ends with `;`. Answers repeat the command name, so the
//! incoming stream can be decoded without pairing requests and answers;
//! this also covers auto-information (`AI`) messages.

use crate::commands::{CommandSet, CommandSpec};
use crate::config::KenwoodDialect;
use crate::state::Value;

const TS2000_MODES: &[(&str, &str)] = &[
    ("1", "LSB"),
    ("2", "USB"),
    ("3", "CW"),
    ("4", "FM"),
    ("5", "AM"),
    ("6", "FSK"),
    ("7", "CWR"),
    ("9", "FSKR"),
];

const ZZ_MODES: &[(&str, &str)] = &[
    ("00", "LSB"),
    ("01", "USB"),
    ("02", "DSB"),
    ("03", "CWL"),
    ("04", "CWU"),
    ("05", "FM"),
    ("06", "AM"),
    ("07", "DIGU"),
    ("08", "SPEC"),
    ("09", "DIGL"),
    ("10", "SAM"),
    ("11", "DRM"),
];

pub struct KenwoodCodec {
    dialect: KenwoodDialect,
    custom: CommandSet,
}

impl KenwoodCodec {
    pub fn new(dialect: KenwoodDialect) -> Self {
        Self {
            dialect,
            custom: CommandSet::default(),
        }
    }

    /// With the endpoint's own `commands:`; they take precedence.
    pub fn with_commands(dialect: KenwoodDialect, specs: &[CommandSpec]) -> Result<Self, String> {
        Ok(Self {
            dialect,
            custom: CommandSet::compile(specs)?,
        })
    }

    /// Length of the command name: `FA`, or `ZZFA` for the ZZ dialect.
    fn name_len(&self) -> usize {
        match self.dialect {
            KenwoodDialect::Ts2000 => 2,
            KenwoodDialect::Zz => 4,
        }
    }

    /// Commands that switch on auto-information, sent after connecting.
    pub fn init(&self) -> Vec<String> {
        match self.dialect {
            KenwoodDialect::Ts2000 => vec!["AI2;".into()],
            KenwoodDialect::Zz => vec!["ZZAI1;".into()],
        }
    }

    /// Poll commands; `fast` ones every cycle, the rest every few cycles.
    pub fn polls(&self, fast: bool) -> Vec<String> {
        let mut v: Vec<String> = self
            .builtin_polls(fast)
            .into_iter()
            .map(String::from)
            .collect();
        if !fast {
            v.extend(self.custom.queries().map(|q| {
                if q.ends_with(';') {
                    q.to_string()
                } else {
                    format!("{q};")
                }
            }));
        }
        v
    }

    fn builtin_polls(&self, fast: bool) -> Vec<&'static str> {
        match (self.dialect, fast) {
            (KenwoodDialect::Ts2000, true) => vec!["FA;", "SM0;", "TX;"],
            (KenwoodDialect::Ts2000, false) => {
                vec!["FB;", "MD;", "AG0;", "NB;", "NR;", "PC;", "FT;"]
            }
            (KenwoodDialect::Zz, true) => vec!["ZZFA;", "ZZSM0;", "ZZTX;"],
            (KenwoodDialect::Zz, false) => vec![
                "ZZFB;", "ZZMD;", "ZZAG;", "ZZNA;", "ZZNR;", "ZZPC;", "ZZSP;", "ZZMA;", "ZZTU;",
                "ZZRM5;",
            ],
        }
    }

    /// Decode one message without the trailing `;`. Returns key suffixes.
    /// Unknown answers are kept as `cat.<COMMAND>` with the rest as value.
    pub fn decode(&self, msg: &str) -> Vec<(String, Value)> {
        let msg = msg.trim();
        let custom = self.custom.decode(msg);
        if !custom.is_empty() {
            return custom;
        }
        let out = self.decode_builtin(msg);
        if !out.is_empty() || msg.len() < self.name_len() || !msg.is_char_boundary(self.name_len())
        {
            return out;
        }
        let (cmd, arg) = msg.split_at(self.name_len());
        if !cmd.chars().all(|c| c.is_ascii_alphabetic()) {
            return out;
        }
        let v = match arg.trim_start_matches('+').parse::<f64>() {
            Ok(n) if !arg.is_empty() => Value::Number(n),
            _ => Value::Text(arg.to_string()),
        };
        vec![(format!("cat.{}", cmd.to_ascii_uppercase()), v)]
    }

    fn decode_builtin(&self, msg: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        let mut push = |k: &str, v: Value| out.push((k.to_string(), v));
        let num = |s: &str| s.trim_start_matches('+').parse::<f64>().ok();
        match self.dialect {
            KenwoodDialect::Ts2000 => {
                if msg.len() < 2 {
                    return out;
                }
                let (cmd, arg) = msg.split_at(2);
                match cmd {
                    "FA" => num(arg)
                        .into_iter()
                        .for_each(|f| push("rx1.vfo.a.freq", Value::Number(f))),
                    "FB" => num(arg)
                        .into_iter()
                        .for_each(|f| push("rx1.vfo.b.freq", Value::Number(f))),
                    "MD" => {
                        if let Some((_, m)) = TS2000_MODES.iter().find(|(c, _)| *c == arg) {
                            push("rx1.mode", Value::Text((*m).into()));
                        }
                    }
                    // AG0nnn: 0..255
                    "AG" if arg.len() >= 4 => num(&arg[1..])
                        .into_iter()
                        .for_each(|v| push("volume", Value::Number(v / 255.0))),
                    "NB" => push("rx1.nb", Value::Bool(arg != "0")),
                    "NR" => push("rx1.nr", Value::Bool(arg != "0")),
                    "PC" => num(arg)
                        .into_iter()
                        .for_each(|v| push("tx.drive", Value::Number(v))),
                    "TX" => push("tx.ptt", Value::Bool(true)),
                    "RX" => push("tx.ptt", Value::Bool(false)),
                    // SM0nnnn: 0..30 (S0..S9+60, roughly 0..15 = S0..S9)
                    "SM" if arg.len() >= 5 => num(&arg[1..])
                        .into_iter()
                        .for_each(|v| push("rx1.meter.s", Value::Number(ts2000_smeter_dbm(v)))),
                    "FT" => push("rx1.split", Value::Bool(arg == "1")),
                    "IF" if arg.len() >= 11 => num(&arg[..11])
                        .into_iter()
                        .for_each(|f| push("rx1.vfo.a.freq", Value::Number(f))),
                    _ => {}
                }
            }
            KenwoodDialect::Zz => {
                if msg.len() < 4 || !msg.starts_with("ZZ") {
                    return out;
                }
                let (cmd, arg) = msg.split_at(4);
                let flag = |a: &str| a != "0";
                match cmd {
                    "ZZFA" => num(arg)
                        .into_iter()
                        .for_each(|f| push("rx1.vfo.a.freq", Value::Number(f))),
                    "ZZFB" => num(arg)
                        .into_iter()
                        .for_each(|f| push("rx1.vfo.b.freq", Value::Number(f))),
                    "ZZMD" => {
                        if let Some((_, m)) = ZZ_MODES.iter().find(|(c, _)| *c == arg) {
                            push("rx1.mode", Value::Text((*m).into()));
                        }
                    }
                    "ZZAG" => num(arg)
                        .into_iter()
                        .for_each(|v| push("volume", Value::Number(v / 100.0))),
                    "ZZNA" => push("rx1.nb", Value::Bool(flag(arg))),
                    "ZZNR" => push("rx1.nr", Value::Bool(flag(arg))),
                    "ZZPC" => num(arg)
                        .into_iter()
                        .for_each(|v| push("tx.drive", Value::Number(v))),
                    "ZZTX" => push("tx.ptt", Value::Bool(flag(arg))),
                    "ZZTU" => push("tx.tune", Value::Bool(flag(arg))),
                    "ZZSP" => push("rx1.split", Value::Bool(flag(arg))),
                    "ZZMA" => push("mute", Value::Bool(flag(arg))),
                    // ZZSM0nnn: 0..260 → dBm = n/2 − 140
                    "ZZSM" if arg.len() >= 4 => num(&arg[1..])
                        .into_iter()
                        .for_each(|v| push("rx1.meter.s", Value::Number(v / 2.0 - 140.0))),
                    // ZZRM5: forward power in watts, e.g. "ZZRM5 12W"
                    "ZZRM" if arg.starts_with('5') => {
                        let w: String = arg[1..]
                            .chars()
                            .filter(|c| c.is_ascii_digit() || *c == '.')
                            .collect();
                        num(&w)
                            .into_iter()
                            .for_each(|v| push("tx.meter.power", Value::Number(v)))
                    }
                    _ => {}
                }
            }
        }
        out
    }

    /// Encode a canonical key change (suffix) as a set command.
    pub fn encode(&self, suffix: &str, value: &Value) -> Option<String> {
        if let Some(c) = self.custom.encode(suffix, value) {
            return Some(if c.ends_with(';') { c } else { format!("{c};") });
        }
        if let Some(c) = self.encode_builtin(suffix, value) {
            return Some(c);
        }
        // `cat.ZZXX` = value → `ZZXXvalue;` (switches as 1/0).
        let cmd = suffix.strip_prefix("cat.")?;
        let v = match value {
            Value::Bool(b) => (*b as u8).to_string(),
            Value::Number(n) if n.fract() == 0.0 => format!("{}", *n as i64),
            other => other.to_string(),
        };
        Some(format!("{cmd}{v};"))
    }

    fn encode_builtin(&self, suffix: &str, value: &Value) -> Option<String> {
        let n = value.as_f64();
        let b = value.as_bool();
        let freq = |f: f64| format!("{:011}", f.round().max(0.0) as u64);
        Some(match self.dialect {
            KenwoodDialect::Ts2000 => match suffix {
                "rx1.vfo.a.freq" => format!("FA{};", freq(n?)),
                "rx1.vfo.b.freq" => format!("FB{};", freq(n?)),
                "rx1.mode" => {
                    let m = value.to_string().to_ascii_uppercase();
                    let (code, _) = TS2000_MODES.iter().find(|(_, name)| {
                        *name == m
                            || crate::config::mode_family(name) == crate::config::mode_family(&m)
                    })?;
                    format!("MD{code};")
                }
                "volume" => format!("AG0{:03};", (n?.clamp(0.0, 1.0) * 255.0).round() as u32),
                "rx1.nb" => format!("NB{};", b as u8),
                "rx1.nr" => format!("NR{};", b as u8),
                "tx.drive" => format!("PC{:03};", n?.round().clamp(0.0, 100.0) as u32),
                "tx.ptt" => (if b { "TX;" } else { "RX;" }).to_string(),
                "rx1.split" => format!("FT{};", b as u8),
                _ => return None,
            },
            KenwoodDialect::Zz => match suffix {
                "rx1.vfo.a.freq" => format!("ZZFA{};", freq(n?)),
                "rx1.vfo.b.freq" => format!("ZZFB{};", freq(n?)),
                "rx1.mode" => {
                    let m = value.to_string().to_ascii_uppercase();
                    let (code, _) = ZZ_MODES.iter().find(|(_, name)| *name == m).or_else(|| {
                        ZZ_MODES.iter().find(|(_, name)| {
                            crate::config::mode_family(name) == crate::config::mode_family(&m)
                        })
                    })?;
                    format!("ZZMD{code};")
                }
                "volume" => format!("ZZAG{:03};", (n?.clamp(0.0, 1.0) * 100.0).round() as u32),
                "rx1.nb" => format!("ZZNA{};", b as u8),
                "rx1.nr" => format!("ZZNR{};", b as u8),
                "tx.drive" => format!("ZZPC{:03};", n?.round().clamp(0.0, 100.0) as u32),
                "tx.ptt" => format!("ZZTX{};", b as u8),
                "tx.tune" => format!("ZZTU{};", b as u8),
                "rx1.split" => format!("ZZSP{};", b as u8),
                "mute" => format!("ZZMA{};", b as u8),
                _ => return None,
            },
        })
    }
}

/// TS-2000 S-meter 0..30: 0..15 ≈ S0..S9 (6 dB per S-unit over 9 units),
/// above that 10 dB steps per 3 units up to S9+60.
fn ts2000_smeter_dbm(v: f64) -> f64 {
    if v <= 15.0 {
        -127.0 + v * (54.0 / 15.0)
    } else {
        -73.0 + (v - 15.0) * 4.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts2000_roundtrip() {
        let c = KenwoodCodec::new(KenwoodDialect::Ts2000);
        assert_eq!(
            c.encode("rx1.vfo.a.freq", &Value::Number(14_074_000.0))
                .unwrap(),
            "FA00014074000;"
        );
        assert_eq!(
            c.decode("FA00014074000"),
            vec![("rx1.vfo.a.freq".into(), Value::Number(14_074_000.0))]
        );
        assert_eq!(
            c.encode("rx1.mode", &Value::Text("CWU".into())).unwrap(),
            "MD3;"
        );
        assert_eq!(
            c.decode("MD2"),
            vec![("rx1.mode".into(), Value::Text("USB".into()))]
        );
        assert_eq!(c.encode("tx.ptt", &Value::Bool(false)).unwrap(), "RX;");
        assert_eq!(c.decode("SM00015")[0].1, Value::Number(-73.0));
    }

    #[test]
    fn zz_roundtrip() {
        let c = KenwoodCodec::new(KenwoodDialect::Zz);
        assert_eq!(
            c.encode("rx1.vfo.a.freq", &Value::Number(7_074_000.0))
                .unwrap(),
            "ZZFA00007074000;"
        );
        assert_eq!(
            c.decode("ZZMD04"),
            vec![("rx1.mode".into(), Value::Text("CWU".into()))]
        );
        assert_eq!(
            c.encode("rx1.mode", &Value::Text("CW".into())).unwrap(),
            "ZZMD03;"
        );
        assert_eq!(c.encode("volume", &Value::Number(0.5)).unwrap(), "ZZAG050;");
        assert_eq!(c.decode("ZZSM0146")[0].1, Value::Number(-67.0));
        assert_eq!(
            c.decode("ZZTX1"),
            vec![("tx.ptt".into(), Value::Bool(true))]
        );
    }

    #[test]
    fn custom_and_unknown_commands() {
        let specs: Vec<CommandSpec> = serde_json::from_value(serde_json::json!([
            { "key": "rx1.apf", "set": "ZZAP{value:01}", "update": "ZZAP{value:bool}", "query": "ZZAP" }
        ]))
        .unwrap();
        let c = KenwoodCodec::with_commands(KenwoodDialect::Zz, &specs).unwrap();
        assert_eq!(
            c.encode("rx1.apf", &Value::Bool(true)).as_deref(),
            Some("ZZAP1;")
        );
        assert_eq!(
            c.decode("ZZAP0"),
            vec![("rx1.apf".into(), Value::Bool(false))]
        );
        assert!(c.polls(false).contains(&"ZZAP;".to_string()));
        assert!(!c.polls(true).contains(&"ZZAP;".to_string()));
        // Unknown answers and keys.
        assert_eq!(
            c.decode("ZZXY042"),
            vec![("cat.ZZXY".into(), Value::Number(42.0))]
        );
        assert_eq!(
            c.encode("cat.ZZXY", &Value::Bool(true)).as_deref(),
            Some("ZZXY1;")
        );
        // Built-in still works.
        assert_eq!(
            c.encode("rx1.nr", &Value::Bool(true)).as_deref(),
            Some("ZZNR1;")
        );
        let t = KenwoodCodec::new(KenwoodDialect::Ts2000);
        assert_eq!(
            t.decode("RA00"),
            vec![("cat.RA".into(), Value::Number(0.0))]
        );
    }
}
