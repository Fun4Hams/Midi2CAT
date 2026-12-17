// SPDX-License-Identifier: GPL-3.0-or-later
//! TCI (Transceiver Control Interface, Expert Electronics) ↔ canonical
//! state keys. Protocol: text commands over WebSocket, `NAME:arg,arg;`,
//! case-insensitive. The server pushes every change to all clients.
//! Reference: TCI protocol 1.6.
//!
//! TCI receiver `n` maps to `rx{n+1}`, channel 0/1 to VFO `a`/`b`.

use crate::state::Value;
use std::collections::HashMap;

/// Lowest TCI volume; the server treats it as muted.
pub const MIN_DB: f64 = -60.0;

/// Commands with a `receiver, bool` signature and their key suffixes.
const RX_FLAGS: &[(&str, &str)] = &[
    ("rx_nr_enable", "nr"),
    ("rx_nb_enable", "nb"),
    ("rx_anf_enable", "anf"),
    ("rx_anc_enable", "anc"),
    ("rx_apf_enable", "apf"),
    ("rx_bin_enable", "bin"),
    ("rx_dse_enable", "dse"),
    ("rx_nf_enable", "nf"),
    ("rx_mute", "mute"),
    ("rx_enable", "enable"),
    ("sql_enable", "sql"),
    ("rit_enable", "rit"),
    ("xit_enable", "xit"),
    ("split_enable", "split"),
];

/// Commands with a `receiver, number` signature.
const RX_NUMBERS: &[(&str, &str)] = &[
    ("dds", "dds"),
    ("sql_level", "sql_level"),
    ("rit_offset", "rit_offset"),
    ("xit_offset", "xit_offset"),
];

pub fn db_to_amp(db: f64) -> f64 {
    if db <= MIN_DB {
        0.0
    } else {
        10f64.powf(db / 20.0)
    }
}

pub fn amp_to_db(amp: f64) -> f64 {
    if amp <= 0.0 {
        MIN_DB
    } else {
        (20.0 * amp.log10()).clamp(MIN_DB, 0.0)
    }
}

/// Translates one TCI connection. Keeps the few values needed to build
/// commands that carry more than one parameter (filter edges).
pub struct TciCodec {
    prefix: String,
    filters: HashMap<u32, (f64, f64)>,
    modes: HashMap<u32, String>,
    protocol_version: f64,
}

impl TciCodec {
    /// `endpoint` is the endpoint name used in state keys (`radio.<endpoint>.…`).
    pub fn new(endpoint: &str) -> Self {
        Self {
            prefix: format!("radio.{endpoint}."),
            filters: HashMap::new(),
            modes: HashMap::new(),
            protocol_version: 1.6,
        }
    }

    /// Commands to send once the server reported `READY;`.
    pub fn on_ready(&self) -> Vec<String> {
        vec![
            "RX_SENSORS_ENABLE:true,100;".into(),
            "TX_SENSORS_ENABLE:true,100;".into(),
        ]
    }

    /// Decode a WebSocket text frame (may hold several commands).
    pub fn decode(&mut self, text: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for cmd in text.split(';') {
            let cmd = cmd.trim();
            if cmd.is_empty() {
                continue;
            }
            let (name, args) = match cmd.split_once(':') {
                Some((n, a)) => (
                    n.trim().to_ascii_lowercase(),
                    a.split(',').map(str::trim).collect::<Vec<_>>(),
                ),
                None => (cmd.to_ascii_lowercase(), Vec::new()),
            };
            self.decode_one(&name, &args, &mut out);
        }
        out
    }

    fn decode_one(&mut self, name: &str, a: &[&str], out: &mut Vec<(String, Value)>) {
        let p = &self.prefix;
        let num = |i: usize| a.get(i).and_then(|s| s.parse::<f64>().ok());
        let flag = |i: usize| a.get(i).map(|s| s.eq_ignore_ascii_case("true"));
        let rx = |i: usize| a.get(i).and_then(|s| s.parse::<u32>().ok());
        let vfo = |c: u32| if c == 0 { "a" } else { "b" };
        let mut push = |k: String, v: Value| out.push((format!("{p}{k}"), v));

        if let Some((_, suffix)) = RX_FLAGS.iter().find(|(c, _)| *c == name) {
            if let (Some(r), Some(b)) = (rx(0), flag(1)) {
                push(format!("rx{}.{suffix}", r + 1), Value::Bool(b));
            }
            return;
        }
        if let Some((_, suffix)) = RX_NUMBERS.iter().find(|(c, _)| *c == name) {
            if let (Some(r), Some(n)) = (rx(0), num(1)) {
                push(format!("rx{}.{suffix}", r + 1), Value::Number(n));
            }
            return;
        }
        match name {
            "vfo" => {
                if let (Some(r), Some(c), Some(f)) = (rx(0), rx(1), num(2)) {
                    push(format!("rx{}.vfo.{}.freq", r + 1, vfo(c)), Value::Number(f));
                }
            }
            "if" => {
                if let (Some(r), Some(c), Some(f)) = (rx(0), rx(1), num(2)) {
                    push(format!("rx{}.vfo.{}.if", r + 1, vfo(c)), Value::Number(f));
                }
            }
            "modulation" => {
                if let (Some(r), Some(m)) = (rx(0), a.get(1)) {
                    let m = m.to_ascii_uppercase();
                    self.modes.insert(r, m.clone());
                    push(format!("rx{}.mode", r + 1), Value::Text(m));
                }
            }
            "rx_filter_band" => {
                if let (Some(r), Some(lo), Some(hi)) = (rx(0), num(1), num(2)) {
                    self.filters.insert(r, (lo, hi));
                    push(format!("rx{}.filter.low", r + 1), Value::Number(lo));
                    push(format!("rx{}.filter.high", r + 1), Value::Number(hi));
                    push(format!("rx{}.filter.width", r + 1), Value::Number(hi - lo));
                }
            }
            "volume" => {
                if let Some(db) = num(0) {
                    push("volume".into(), Value::Number(db_to_amp(db)));
                }
            }
            "rx_volume" => {
                if let (Some(r), Some(0), Some(db)) = (rx(0), rx(1), num(2)) {
                    push(format!("rx{}.volume", r + 1), Value::Number(db_to_amp(db)));
                }
            }
            "mute" => {
                if let Some(b) = flag(0) {
                    push("mute".into(), Value::Bool(b));
                }
            }
            "trx" => {
                if let (Some(0), Some(b)) = (rx(0), flag(1)) {
                    push("tx.ptt".into(), Value::Bool(b));
                }
            }
            "tune" => {
                if let (Some(0), Some(b)) = (rx(0), flag(1)) {
                    push("tx.tune".into(), Value::Bool(b));
                }
            }
            "drive" | "tune_drive" => {
                // TCI ≤ 1.4: `DRIVE:value;`, later `DRIVE:trx,value;`.
                let v = match a.len() {
                    1 => num(0),
                    _ if rx(0) == Some(0) => num(1),
                    _ => None,
                };
                if let Some(v) = v {
                    push(format!("tx.{name}"), Value::Number(v));
                }
            }
            "rx_smeter" => {
                if let (Some(r), Some(0), Some(dbm)) = (rx(0), rx(1), num(2)) {
                    push(format!("rx{}.meter.s", r + 1), Value::Number(dbm));
                }
            }
            "rx_sensors" => {
                if let (Some(r), Some(dbm)) = (rx(0), num(1)) {
                    push(format!("rx{}.meter.s", r + 1), Value::Number(dbm));
                }
            }
            "tx_sensors" => {
                if let (Some(0), Some(mic), Some(pw), Some(peak), Some(swr)) =
                    (rx(0), num(1), num(2), num(3), num(4))
                {
                    push("tx.meter.mic".into(), Value::Number(mic));
                    push("tx.meter.power".into(), Value::Number(pw));
                    push("tx.meter.power_peak".into(), Value::Number(peak));
                    push("tx.meter.swr".into(), Value::Number(swr));
                }
            }
            "tx_power" => {
                if let Some(w) = num(0) {
                    push("tx.meter.power".into(), Value::Number(w));
                }
            }
            "tx_swr" => {
                if let Some(s) = num(0) {
                    push("tx.meter.swr".into(), Value::Number(s));
                }
            }
            "protocol" => {
                if let Some(v) = a.get(1).and_then(|s| s.parse::<f64>().ok()) {
                    self.protocol_version = v;
                }
                push("info.protocol".into(), Value::Text(a.join(",")));
            }
            "device" => push("info.device".into(), Value::Text(a.join(","))),
            "trx_count" | "channel_count" | "receive_only" | "modulations_list" | "vfo_limits"
            | "if_limits" => {
                push(format!("info.{name}"), Value::Text(a.join(",")));
            }
            "ready" => push("info.ready".into(), Value::Bool(true)),
            _ => {}
        }
    }

    /// Encode a canonical key change into a TCI command.
    pub fn encode(&self, key: &str, value: &Value) -> Option<String> {
        let k = key.strip_prefix(&self.prefix)?;
        let b = |v: &Value| if v.as_bool() { "true" } else { "false" };
        let n = |v: &Value| v.as_f64();
        if let Some(rest) = k.strip_prefix("rx") {
            let (num, sub) = rest.split_once('.')?;
            let r = num.parse::<u32>().ok()?.checked_sub(1)?;
            if let Some((cmd, _)) = RX_FLAGS.iter().find(|(_, s)| *s == sub) {
                return Some(format!("{}:{r},{};", cmd.to_ascii_uppercase(), b(value)));
            }
            if let Some((cmd, _)) = RX_NUMBERS.iter().find(|(_, s)| *s == sub) {
                return Some(format!(
                    "{}:{r},{};",
                    cmd.to_ascii_uppercase(),
                    n(value)?.round() as i64
                ));
            }
            return match sub {
                "vfo.a.freq" | "vfo.b.freq" => {
                    let c = if sub.starts_with("vfo.a") { 0 } else { 1 };
                    Some(format!("VFO:{r},{c},{};", n(value)?.round() as i64))
                }
                "mode" => Some(format!(
                    "MODULATION:{r},{};",
                    value.to_string().to_ascii_lowercase()
                )),
                "volume" => Some(format!("RX_VOLUME:{r},0,{:.1};", amp_to_db(n(value)?))),
                "filter.low" | "filter.high" | "filter.width" => {
                    let (lo, hi) = self.filters.get(&r).copied().unwrap_or((100.0, 2900.0));
                    let v = n(value)?;
                    let (lo, hi) = match sub {
                        "filter.low" => (v, hi),
                        "filter.high" => (lo, v),
                        _ => self.resize_filter(r, lo, hi, v.max(10.0)),
                    };
                    Some(format!(
                        "RX_FILTER_BAND:{r},{},{};",
                        lo.round() as i64,
                        hi.round() as i64
                    ))
                }
                _ => None,
            };
        }
        match k {
            "volume" => Some(format!("VOLUME:{:.1};", amp_to_db(n(value)?))),
            "mute" => Some(format!("MUTE:{};", b(value))),
            "tx.ptt" => Some(format!("TRX:0,{};", b(value))),
            "tx.tune" => Some(format!("TUNE:0,{};", b(value))),
            "tx.drive" | "tx.tune_drive" => {
                let cmd = if k == "tx.drive" {
                    "DRIVE"
                } else {
                    "TUNE_DRIVE"
                };
                let v = n(value)?.round().clamp(0.0, 100.0) as i64;
                if self.protocol_version < 1.5 {
                    Some(format!("{cmd}:{v};"))
                } else {
                    Some(format!("{cmd}:0,{v};"))
                }
            }
            _ => None,
        }
    }

    /// New filter edges for a width change: the edge near the carrier stays
    /// for sideband modes, symmetric modes keep their centre.
    fn resize_filter(&self, r: u32, lo: f64, hi: f64, width: f64) -> (f64, f64) {
        let mode = self.modes.get(&r).map(String::as_str).unwrap_or("");
        match mode {
            "USB" | "DIGU" => (lo, lo + width),
            "LSB" | "DIGL" => (hi - width, hi),
            _ => {
                let c = (lo + hi) / 2.0;
                (c - width / 2.0, c + width / 2.0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_frames_with_several_commands() {
        let mut c = TciCodec::new("sdr");
        let out = c.decode("vfo:0,0,14074000;MODULATION:0,usb;rx_nr_enable:1,true;volume:-60;");
        assert_eq!(
            out,
            vec![
                (
                    "radio.sdr.rx1.vfo.a.freq".into(),
                    Value::Number(14_074_000.0)
                ),
                ("radio.sdr.rx1.mode".into(), Value::Text("USB".into())),
                ("radio.sdr.rx2.nr".into(), Value::Bool(true)),
                ("radio.sdr.volume".into(), Value::Number(0.0)),
            ]
        );
    }

    #[test]
    fn decodes_meters() {
        let mut c = TciCodec::new("sdr");
        let out = c.decode("tx_sensors:0,-5.1,47.5,52.2,1.6;rx_smeter:0,0,-72;");
        assert!(out.contains(&("radio.sdr.tx.meter.swr".into(), Value::Number(1.6))));
        assert!(out.contains(&("radio.sdr.rx1.meter.s".into(), Value::Number(-72.0))));
    }

    #[test]
    fn encodes_commands() {
        let c = TciCodec::new("sdr");
        let e = |k: &str, v: Value| c.encode(k, &v);
        assert_eq!(
            e("radio.sdr.rx1.vfo.b.freq", Value::Number(7_100_000.0)).unwrap(),
            "VFO:0,1,7100000;"
        );
        assert_eq!(
            e("radio.sdr.rx2.nr", Value::Bool(true)).unwrap(),
            "RX_NR_ENABLE:1,true;"
        );
        assert_eq!(
            e("radio.sdr.rx1.mode", Value::Text("CW".into())).unwrap(),
            "MODULATION:0,cw;"
        );
        assert_eq!(
            e("radio.sdr.volume", Value::Number(0.1)).unwrap(),
            "VOLUME:-20.0;"
        );
        assert_eq!(
            e("radio.sdr.volume", Value::Number(0.0)).unwrap(),
            "VOLUME:-60.0;"
        );
        assert_eq!(
            e("radio.sdr.tx.tune", Value::Bool(false)).unwrap(),
            "TUNE:0,false;"
        );
        assert_eq!(e("radio.other.tx.tune", Value::Bool(false)), None);
    }

    #[test]
    fn filter_width_keeps_carrier_edge() {
        let mut c = TciCodec::new("sdr");
        c.decode("modulation:0,lsb;rx_filter_band:0,-2900,-100;");
        assert_eq!(
            c.encode("radio.sdr.rx1.filter.width", &Value::Number(2000.0))
                .unwrap(),
            "RX_FILTER_BAND:0,-2100,-100;"
        );
        c.decode("modulation:0,cw;rx_filter_band:0,-250,250;");
        assert_eq!(
            c.encode("radio.sdr.rx1.filter.width", &Value::Number(200.0))
                .unwrap(),
            "RX_FILTER_BAND:0,-100,100;"
        );
    }

    #[test]
    fn thetis_drive_only_for_first_trx() {
        let mut c = TciCodec::new("sdr");
        assert_eq!(
            c.decode("drive:0,40;drive:1,0;"),
            vec![("radio.sdr.tx.drive".into(), Value::Number(40.0))]
        );
    }

    #[test]
    fn old_protocol_drive_format() {
        let mut c = TciCodec::new("sdr");
        c.decode("protocol:ExpertSDR2,1.4;");
        assert_eq!(
            c.encode("radio.sdr.tx.drive", &Value::Number(42.0))
                .unwrap(),
            "DRIVE:42;"
        );
    }
}
