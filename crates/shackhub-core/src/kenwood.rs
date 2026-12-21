// SPDX-License-Identifier: GPL-3.0-or-later
//! Kenwood-style CAT (`FA00014074000;`), the Thetis/PowerSDR `ZZ` dialect
//! and Yaesu "new CAT" (`FA014074000;`) ↔ canonical state keys.
//!
//! Every message ends with `;`. Answers repeat the command name, so the
//! incoming stream can be decoded without pairing requests and answers;
//! this also covers auto-information (`AI`) messages.

use crate::commands::{CommandSet, CommandSpec};
use crate::config::KenwoodDialect;
use crate::state::Value;
use std::sync::atomic::{AtomicU8, Ordering};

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

/// Thetis tune steps in Hz, by `ZZAC` index.
const THETIS_TUNE_STEPS: &[f64] = &[
    1.0, 2.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1e3, 2e3, 2.5e3, 5e3, 6.25e3, 9e3, 10e3,
    12.5e3, 15e3, 20e3, 25e3, 30e3, 50e3, 100e3, 250e3, 500e3, 1e6, 10e6,
];

/// Yaesu new-CAT mode codes (`MD0x;`), as on the FTX-1, FT-710, FTDX10/101.
const YAESU_MODES: &[(&str, &str)] = &[
    ("1", "LSB"),
    ("2", "USB"),
    ("3", "CWU"),
    ("4", "FM"),
    ("5", "AM"),
    ("6", "RTTYL"),
    ("7", "CWL"),
    ("8", "DIGL"),
    ("9", "RTTYU"),
    ("A", "DIGFM"),
    ("B", "NFM"),
    ("C", "DIGU"),
    ("D", "AMN"),
    ("E", "PSK"),
    ("F", "DIGNFM"),
    ("H", "C4FM"),
    ("I", "C4FMW"),
];

/// Find a mode code: exact name first, then the same family (CW, DIG, …).
fn mode_code(table: &'static [(&str, &str)], mode: &str) -> Option<&'static str> {
    let m = mode.to_ascii_uppercase();
    table
        .iter()
        .find(|(_, name)| *name == m)
        .or_else(|| {
            table.iter().find(|(_, name)| {
                crate::config::mode_family(name) == crate::config::mode_family(&m)
            })
        })
        .map(|(c, _)| *c)
}

pub struct KenwoodCodec {
    dialect: KenwoodDialect,
    custom: CommandSet,
    /// Yaesu `PC` format last seen: 0 = plain `PCnnn` (watts), 1 = FTX-1
    /// field head (`PC1nnn`/`PC1n.n`, up to 10 W), 2 = FTX-1 with SPA-1
    /// (`PC2nnn`, up to 100 W).
    yaesu_head: AtomicU8,
}

impl KenwoodCodec {
    pub fn new(dialect: KenwoodDialect) -> Self {
        Self {
            dialect,
            custom: CommandSet::default(),
            yaesu_head: AtomicU8::new(0),
        }
    }

    /// With the endpoint's own `commands:`; they take precedence.
    pub fn with_commands(dialect: KenwoodDialect, specs: &[CommandSpec]) -> Result<Self, String> {
        Ok(Self {
            dialect,
            custom: CommandSet::compile(specs)?,
            yaesu_head: AtomicU8::new(0),
        })
    }

    /// Length of the command name: `FA`, or `ZZFA` for the ZZ dialect.
    fn name_len(&self) -> usize {
        match self.dialect {
            KenwoodDialect::Ts2000 | KenwoodDialect::Yaesu => 2,
            KenwoodDialect::Zz => 4,
        }
    }

    /// Gap between two commands, in milliseconds. Yaesu radios drop the
    /// connection when several commands arrive in one burst, so each one is
    /// written on its own.
    pub fn pacing_ms(&self) -> u64 {
        match self.dialect {
            KenwoodDialect::Yaesu => 30,
            _ => 0,
        }
    }

    /// Whether to poll faster while controls are being used. Not for Yaesu:
    /// it reports changes by itself (auto-information), and extra polls
    /// between the settings only overload it.
    pub fn fast_poll_when_active(&self) -> bool {
        !matches!(self.dialect, KenwoodDialect::Yaesu)
    }

    /// Commands that switch on auto-information, sent after connecting.
    pub fn init(&self) -> Vec<String> {
        match self.dialect {
            KenwoodDialect::Ts2000 => vec!["AI2;".into()],
            KenwoodDialect::Zz => vec!["ZZAI1;".into()],
            KenwoodDialect::Yaesu => vec!["AI1;".into()],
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
            // Never "TX;" here: on Kenwood (and Thetis in Kenwood mode) a bare
            // TX; is a command that keys the transmitter, not a query. The
            // TX/RX state comes from the IF; answer instead.
            (KenwoodDialect::Ts2000, true) => vec!["FA;", "SM0;", "IF;"],
            (KenwoodDialect::Ts2000, false) => {
                vec!["FB;", "MD;", "AG0;", "NB;", "NR;", "PC;", "FT;"]
            }
            (KenwoodDialect::Zz, true) => vec!["ZZFA;", "ZZSM0;", "ZZTX;"],
            (KenwoodDialect::Zz, false) => vec![
                "ZZFB;", "ZZMD;", "ZZAG;", "ZZNA;", "ZZNR;", "ZZPC;", "ZZSP;", "ZZMA;", "ZZTU;",
                "ZZAC;",
            ],
            (KenwoodDialect::Yaesu, true) => vec!["FA;", "SM0;", "TX;"],
            (KenwoodDialect::Yaesu, false) => vec![
                "FB;", "MD0;", "MD1;", "AG0;", "RG0;", "NL0;", "RL0;", "BC0;", "PC;", "FT;", "LK;",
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
                    "IF" if arg.len() >= 11 => {
                        num(&arg[..11])
                            .into_iter()
                            .for_each(|f| push("rx1.vfo.a.freq", Value::Number(f)));
                        // P1 freq (11), step (5), RIT/XIT offset (5), RIT, XIT,
                        // memory channel (3), then TX/RX: 0 = receive, 1 = transmit.
                        match arg.as_bytes().get(26) {
                            Some(b'0') => push("tx.ptt", Value::Bool(false)),
                            Some(b'1') => push("tx.ptt", Value::Bool(true)),
                            _ => {}
                        }
                    }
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
                    // ZZACnn: index of the tune step chosen in Thetis
                    "ZZAC" => {
                        if let Some(hz) =
                            num(arg).and_then(|i| THETIS_TUNE_STEPS.get(i as usize).copied())
                        {
                            push("tune_step", Value::Number(hz))
                        }
                    }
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
            KenwoodDialect::Yaesu => {
                if msg.len() < 2 || !msg.is_char_boundary(2) {
                    return out;
                }
                let (cmd, arg) = msg.split_at(2);
                // `P1` = 0 main / 1 sub, then the value
                fn sub(a: &str) -> Option<(bool, &str)> {
                    Some((a.get(..1)? == "1", a.get(1..)?))
                }
                match cmd {
                    "FA" => num(arg)
                        .into_iter()
                        .for_each(|f| push("rx1.vfo.a.freq", Value::Number(f))),
                    "FB" => num(arg)
                        .into_iter()
                        .for_each(|f| push("rx1.vfo.b.freq", Value::Number(f))),
                    "MD" => {
                        if let Some((is_sub, code)) = sub(arg) {
                            if let Some((_, m)) = YAESU_MODES.iter().find(|(c, _)| *c == code) {
                                let k = if is_sub { "rx2.mode" } else { "rx1.mode" };
                                push(k, Value::Text((*m).into()));
                            }
                        }
                    }
                    "AG" => {
                        if let Some((false, v)) = sub(arg) {
                            num(v)
                                .into_iter()
                                .for_each(|v| push("volume", Value::Number(v / 255.0)))
                        }
                    }
                    "RG" => {
                        if let Some((false, v)) = sub(arg) {
                            num(v)
                                .into_iter()
                                .for_each(|v| push("rx1.rf_gain", Value::Number(v / 255.0)))
                        }
                    }
                    // NL0nnn: noise blanker level 0..10, 0 = off
                    "NL" => {
                        if let Some((false, v)) = sub(arg) {
                            if let Some(v) = num(v) {
                                push("rx1.nb", Value::Bool(v > 0.0));
                                push("rx1.nb_level", Value::Number(v));
                            }
                        }
                    }
                    // RL0nn: noise reduction (DNR) level 0..10, 0 = off
                    "RL" => {
                        if let Some((false, v)) = sub(arg) {
                            if let Some(v) = num(v) {
                                push("rx1.nr", Value::Bool(v > 0.0));
                                push("rx1.nr_level", Value::Number(v));
                            }
                        }
                    }
                    "BC" => {
                        if let Some((false, v)) = sub(arg) {
                            push("rx1.anf", Value::Bool(v != "0"));
                        }
                    }
                    "PC" => {
                        let (head, watts) = match arg.len() {
                            4 if arg.starts_with('1') || arg.starts_with('2') => {
                                (arg.as_bytes()[0] - b'0', num(&arg[1..]))
                            }
                            _ => (0, num(arg)),
                        };
                        if let Some(w) = watts {
                            self.yaesu_head.store(head, Ordering::Relaxed);
                            let max = if head == 1 { 10.0 } else { 100.0 };
                            push("tx.power", Value::Number(w));
                            push("tx.drive", Value::Number((w / max * 100.0).round()));
                        }
                    }
                    "TX" => push("tx.ptt", Value::Bool(arg != "0")),
                    "FT" => push("rx1.split", Value::Bool(arg == "1")),
                    "LK" => push("rx1.lock", Value::Bool(arg != "0")),
                    // SM0nnn: 0..255, S9 at about 130
                    "SM" => {
                        if let Some((false, v)) = sub(arg) {
                            num(v).into_iter().for_each(|v| {
                                push("rx1.meter.s", Value::Number(yaesu_smeter_dbm(v)))
                            })
                        }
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
                "tune_step" => {
                    let hz = n?;
                    let i = (0..THETIS_TUNE_STEPS.len())
                        .min_by(|a, b| {
                            (THETIS_TUNE_STEPS[*a] - hz)
                                .abs()
                                .total_cmp(&(THETIS_TUNE_STEPS[*b] - hz).abs())
                        })
                        .unwrap_or(0);
                    format!("ZZAC{i:02};")
                }
                _ => return None,
            },
            KenwoodDialect::Yaesu => match suffix {
                "rx1.vfo.a.freq" => format!("FA{:09};", n?.round().max(0.0) as u64),
                "rx1.vfo.b.freq" => format!("FB{:09};", n?.round().max(0.0) as u64),
                "rx1.mode" => format!("MD0{};", mode_code(YAESU_MODES, &value.to_string())?),
                "rx2.mode" => format!("MD1{};", mode_code(YAESU_MODES, &value.to_string())?),
                "volume" => format!("AG0{:03};", (n?.clamp(0.0, 1.0) * 255.0).round() as u32),
                "rx1.rf_gain" => format!("RG0{:03};", (n?.clamp(0.0, 1.0) * 255.0).round() as u32),
                "rx1.nb" => format!("NL0{:03};", if b { 5 } else { 0 }),
                "rx1.nb_level" => format!("NL0{:03};", n?.round().clamp(0.0, 10.0) as u32),
                "rx1.nr" => format!("RL0{:02};", if b { 5 } else { 0 }),
                "rx1.nr_level" => format!("RL0{:02};", n?.round().clamp(0.0, 10.0) as u32),
                "rx1.anf" => format!("BC0{};", b as u8),
                "tx.ptt" => format!("TX{};", b as u8),
                "rx1.split" => format!("FT{};", b as u8),
                "rx1.lock" => format!("LK{};", b as u8),
                "tx.drive" | "tx.power" => {
                    let head = self.yaesu_head.load(Ordering::Relaxed);
                    let max = if head == 1 { 10.0 } else { 100.0 };
                    let w = if suffix == "tx.drive" {
                        n?.clamp(0.0, 100.0) / 100.0 * max
                    } else {
                        n?.clamp(0.0, max)
                    };
                    yaesu_power(head, w)
                }
                _ => return None,
            },
        })
    }
}

/// `PC` set command for the head type seen last (see `yaesu_head`).
fn yaesu_power(head: u8, watts: f64) -> String {
    match head {
        1 => {
            // FTX-1 field head: 0.5..10 W, tenths below 10 W
            let t = (watts * 10.0).round().clamp(5.0, 100.0) as u32;
            if t.is_multiple_of(10) {
                format!("PC1{:03};", t / 10)
            } else {
                format!("PC1{}.{};", t / 10, t % 10)
            }
        }
        2 => format!("PC2{:03};", watts.round().clamp(5.0, 100.0) as u32),
        _ => format!("PC{:03};", watts.round().clamp(5.0, 100.0) as u32),
    }
}

/// Yaesu S-meter 0..255: S9 at about 130, S9+60 at 255.
fn yaesu_smeter_dbm(v: f64) -> f64 {
    if v <= 130.0 {
        -127.0 + v * (54.0 / 130.0)
    } else {
        -73.0 + (v - 130.0) * (60.0 / 125.0)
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
    fn thetis_tune_step() {
        let c = KenwoodCodec::new(KenwoodDialect::Zz);
        assert_eq!(
            c.decode("ZZAC05"),
            vec![("tune_step".into(), Value::Number(100.0))]
        );
        assert_eq!(
            c.encode("tune_step", &Value::Number(1000.0)).unwrap(),
            "ZZAC08;"
        );
        assert!(c.polls(false).contains(&"ZZAC;".to_string()));
    }

    #[test]
    fn yaesu_ftx1() {
        let c = KenwoodCodec::new(KenwoodDialect::Yaesu);
        assert_eq!(c.init(), vec!["AI1;".to_string()]);
        assert_eq!(
            c.encode("rx1.vfo.a.freq", &Value::Number(14_074_000.0))
                .unwrap(),
            "FA014074000;"
        );
        assert_eq!(
            c.decode("FA014074000"),
            vec![("rx1.vfo.a.freq".into(), Value::Number(14_074_000.0))]
        );
        assert_eq!(
            c.decode("MD0C"),
            vec![("rx1.mode".into(), Value::Text("DIGU".into()))]
        );
        assert_eq!(
            c.decode("MD13"),
            vec![("rx2.mode".into(), Value::Text("CWU".into()))]
        );
        assert_eq!(
            c.encode("rx1.mode", &Value::Text("CW".into())).unwrap(),
            "MD03;"
        );
        assert_eq!(
            c.encode("rx1.mode", &Value::Text("DIGU".into())).unwrap(),
            "MD0C;"
        );
        assert_eq!(c.encode("tx.ptt", &Value::Bool(true)).unwrap(), "TX1;");
        assert_eq!(
            c.decode("RL004")[1],
            ("rx1.nr_level".into(), Value::Number(4.0))
        );
        assert_eq!(c.encode("rx1.nr", &Value::Bool(false)).unwrap(), "RL000;");
        assert_eq!(c.encode("volume", &Value::Number(1.0)).unwrap(), "AG0255;");
        // S9 ≈ -73 dBm
        assert_eq!(
            c.decode("SM0130"),
            vec![("rx1.meter.s".into(), Value::Number(-73.0))]
        );
        // FTX-1 field head: watts with tenths, drive in % of 10 W
        assert_eq!(
            c.decode("PC10.5"),
            vec![
                ("tx.power".into(), Value::Number(0.5)),
                ("tx.drive".into(), Value::Number(5.0))
            ]
        );
        assert_eq!(
            c.encode("tx.drive", &Value::Number(55.0)).unwrap(),
            "PC15.5;"
        );
        assert_eq!(
            c.encode("tx.power", &Value::Number(10.0)).unwrap(),
            "PC1010;"
        );
        // with the SPA-1
        c.decode("PC2050");
        assert_eq!(
            c.encode("tx.drive", &Value::Number(80.0)).unwrap(),
            "PC2080;"
        );
        // other Yaesu radios: PCnnn watts
        assert_eq!(
            c.decode("PC050")[0],
            ("tx.power".into(), Value::Number(50.0))
        );
        assert_eq!(
            c.encode("tx.power", &Value::Number(75.0)).unwrap(),
            "PC075;"
        );
        // refused command
        assert!(c.decode("?").is_empty());
        // unknown: generic
        assert_eq!(c.decode("VX1"), vec![("cat.VX".into(), Value::Number(1.0))]);
    }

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

    /// A poll must only read. A bare `TX;` keys a Kenwood radio (and Thetis),
    /// so it may never be sent as a query, whatever the dialect.
    #[test]
    fn polls_never_key_the_transmitter() {
        for d in [KenwoodDialect::Ts2000, KenwoodDialect::Zz] {
            let c = KenwoodCodec::new(d);
            for fast in [true, false] {
                for q in c.builtin_polls(fast) {
                    assert!(
                        !matches!(q, "TX;" | "TX0;" | "TX1;" | "TX2;" | "ZZTX1;" | "ZZTU1;"),
                        "{d:?} polls {q}"
                    );
                }
            }
        }
    }

    #[test]
    fn ts2000_if_answer_gives_tx_state() {
        let c = KenwoodCodec::new(KenwoodDialect::Ts2000);
        let rx = c.decode("IF00014074000     +0000000000000000000");
        assert!(
            rx.iter()
                .any(|(k, v)| k == "tx.ptt" && *v == Value::Bool(false)),
            "{rx:?}"
        );
        assert!(rx
            .iter()
            .any(|(k, v)| k == "rx1.vfo.a.freq" && *v == Value::Number(14074000.0)));
        let tx = c.decode("IF00014074000     +0000000001000000000");
        assert!(
            tx.iter()
                .any(|(k, v)| k == "tx.ptt" && *v == Value::Bool(true)),
            "{tx:?}"
        );
    }
}
