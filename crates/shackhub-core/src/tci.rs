// SPDX-License-Identifier: GPL-3.0-or-later
//! TCI (Transceiver Control Interface, Expert Electronics) ↔ canonical
//! state keys. Protocol: text commands over WebSocket, `NAME:arg,arg;`,
//! case-insensitive. The server pushes every change to all clients.
//! Reference: TCI protocol 1.6.
//!
//! TCI receiver `n` maps to `rx{n+1}`, channel 0/1 to VFO `a`/`b`.

use crate::commands::{CommandSet, CommandSpec};
use crate::state::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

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

/// Further commands of TCI servers, as `(key, set, update)` templates (see
/// `commands.rs`). Sources: TCI 1.6, Thetis (mi0bot), AetherSDR, Zeus
/// station-engine. Servers ignore the commands they do not know.
const EXTRAS: &[(&str, Option<&str>, Option<&str>)] = &[
    // AGC (all)
    (
        "rx{rx}.agc",
        Some("agc_mode:{rx},{value:lower}"),
        Some("agc_mode:{rx},{value:lower}"),
    ),
    (
        "rx{rx}.agc_gain",
        Some("agc_gain:{rx},{value:int}"),
        Some("agc_gain:{rx},{value}"),
    ),
    // Thetis: AGC auto, NR/NB with level, attenuators, CTUN, FM deviation
    (
        "rx{rx}.agc_auto",
        Some("agc_auto_ex:{rx},{value:bool}"),
        Some("agc_auto_ex:{rx},{value:bool}"),
    ),
    (
        "rx{rx}.nr_level",
        Some("rx_nr_enable_ex:{rx},{value:bool},{value:int}"),
        Some("rx_nr_enable_ex:{rx},{_},{value}"),
    ),
    (
        "rx{rx}.nb_level",
        Some("rx_nb_enable_ex:{rx},{value:bool},{value:int}"),
        Some("rx_nb_enable_ex:{rx},{_},{value}"),
    ),
    (
        "rx{rx}.att",
        Some("rx_step_att_ex:{rx},{value:int}"),
        Some("rx_step_att_ex:{rx},{value}"),
    ),
    (
        "rx{rx}.att_enable",
        Some("rx_step_att_enabled_ex:{rx},{value:bool}"),
        Some("rx_step_att_enabled_ex:{rx},{value:bool}"),
    ),
    (
        "rx{rx}.preamp_att",
        Some("rx_preamp_att_ex:{rx},{value}"),
        Some("rx_preamp_att_ex:{rx},{value}"),
    ),
    (
        "rx{rx}.ctun",
        Some("rx_ctun_ex:{rx},{value:bool}"),
        Some("rx_ctun_ex:{rx},{value:bool}"),
    ),
    (
        "rx{rx}.fm_deviation",
        Some("fm_deviation_ex:{rx},{value:int}"),
        Some("fm_deviation_ex:{rx},{value}"),
    ),
    (
        "vfo.sync",
        Some("vfo_sync_ex:{value:bool}"),
        Some("vfo_sync_ex:{value:bool}"),
    ),
    ("vfo.swap", Some("vfo_swap_ex"), None),
    (
        "tx.profile",
        Some("tx_profile_ex:{value}"),
        Some("tx_profile_ex:{value}"),
    ),
    ("tx.filter.low", None, Some("tx_filter_band_ex:{value},{_}")),
    (
        "tx.filter.high",
        None,
        Some("tx_filter_band_ex:{_},{value}"),
    ),
    // Locks, balance, TX state (TCI 1.6)
    (
        "rx{rx}.lock",
        Some("lock:{rx},{value:bool}"),
        Some("lock:{rx},{value:bool}"),
    ),
    (
        "rx{rx}.vfo.{vfo}.lock",
        Some("vfo_lock:{rx},{vfo},{value:bool}"),
        Some("vfo_lock:{rx},{vfo},{value:bool}"),
    ),
    (
        "rx{rx}.vfo.{vfo}.balance",
        Some("rx_balance:{rx},{vfo},{value:0.0}"),
        Some("rx_balance:{rx},{vfo},{value}"),
    ),
    (
        "rx{rx}.tx_enable",
        None,
        Some("tx_enable:{rx},{value:bool}"),
    ),
    ("tx.freq", None, Some("tx_frequency:{value}")),
    // Monitor, CW, digital offsets (TCI 1.6)
    (
        "tx.monitor",
        Some("mon_enable:{value:bool}"),
        Some("mon_enable:{value:bool}"),
    ),
    (
        "tx.monitor_volume",
        Some("mon_volume:{value:db}"),
        Some("mon_volume:{value:db}"),
    ),
    (
        "cw.speed",
        Some("cw_keyer_speed:{value:int}"),
        Some("cw_keyer_speed:{value}"),
    ),
    (
        "cw.macro_speed",
        Some("cw_macros_speed:{value:int}"),
        Some("cw_macros_speed:{value}"),
    ),
    ("cw.macro_stop", Some("cw_macros_stop"), None),
    (
        "digl_offset",
        Some("digl_offset:{value:int}"),
        Some("digl_offset:{value}"),
    ),
    (
        "digu_offset",
        Some("digu_offset:{value:int}"),
        Some("digu_offset:{value}"),
    ),
    // Meters (Thetis): level, average and peak per receiver
    (
        "rx{rx}.meter.s",
        None,
        Some("rx_channel_sensors:{rx},0,{value}"),
    ),
    (
        "rx{rx}.meter.s",
        None,
        Some("rx_channel_sensors_ex:{rx},0,{value},{_},{_}"),
    ),
    (
        "rx{rx}.meter.s_avg",
        None,
        Some("rx_channel_sensors_ex:{rx},0,{_},{value},{_}"),
    ),
    (
        "rx{rx}.meter.s_peak",
        None,
        Some("rx_channel_sensors_ex:{rx},0,{_},{_},{value}"),
    ),
    // AetherSDR
    (
        "rx{rx}.nb_param",
        Some("rx_nb_param:{rx},0,{value:int}"),
        Some("rx_nb_param:{rx},0,{value}"),
    ),
    (
        "tx.mic_level",
        Some("mic_level:{value:int}"),
        Some("mic_level:{value}"),
    ),
    (
        "tx.gain",
        Some("tx_gain:{value:int}"),
        Some("tx_gain:{value}"),
    ),
    // Zeus station-engine
    (
        "rx{rx}.nb2",
        Some("rx_nb2_enable:{rx},{value:bool}"),
        Some("rx_nb2_enable:{rx},{value:bool}"),
    ),
    (
        "rx{rx}.preamp",
        Some("preamp:{rx},{value:bool}"),
        Some("preamp:{rx},{value:bool}"),
    ),
    (
        "rx{rx}.attenuator",
        Some("attenuator:{rx},{value:int}"),
        Some("attenuator:{rx},{value}"),
    ),
    (
        "rx{rx}.antenna",
        Some("rx_antenna:{rx},{value:int}"),
        Some("rx_antenna:{rx},{value}"),
    ),
];

fn extras() -> &'static CommandSet {
    static SET: OnceLock<CommandSet> = OnceLock::new();
    SET.get_or_init(|| {
        let specs: Vec<CommandSpec> = EXTRAS
            .iter()
            .map(|(k, set, update)| CommandSpec {
                key: k.to_string(),
                command: None,
                set: set.map(String::from),
                update: update.map(String::from),
                query: None,
            })
            .collect();
        CommandSet::compile(&specs).expect("built-in TCI commands")
    })
}

/// Commands that change often and are not worth keeping when unknown.
const NOISY: &[&str] = &[
    "audio_stream",
    "iq_stream",
    "spot",
    "clicked_on_spot",
    "rx_clicked_on_spot",
    // Meters of the second channel come many times a second.
    "rx_channel_sensors",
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
    custom: CommandSet,
}

impl TciCodec {
    /// `endpoint` is the endpoint name used in state keys (`radio.<endpoint>.…`).
    pub fn new(endpoint: &str) -> Self {
        Self {
            prefix: format!("radio.{endpoint}."),
            filters: HashMap::new(),
            modes: HashMap::new(),
            protocol_version: 1.6,
            custom: CommandSet::default(),
        }
    }

    /// With the endpoint's own `commands:` from the profile; they take
    /// precedence over the built-in ones.
    pub fn with_commands(endpoint: &str, specs: &[CommandSpec]) -> Result<Self, String> {
        let mut c = Self::new(endpoint);
        c.custom = CommandSet::compile(specs)?;
        Ok(c)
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
        let text = if a.is_empty() {
            name.to_string()
        } else {
            format!("{name}:{}", a.join(","))
        };
        let custom = self.custom.decode(&text);
        if !custom.is_empty() {
            out.extend(
                custom
                    .into_iter()
                    .map(|(k, v)| (format!("{}{k}", self.prefix), v)),
            );
            return;
        }
        if self.decode_builtin(name, a, out) {
            return;
        }
        let extra = extras().decode(&text);
        if !extra.is_empty() {
            out.extend(
                extra
                    .into_iter()
                    .map(|(k, v)| (format!("{}{k}", self.prefix), v)),
            );
            return;
        }
        // Unknown: keep it as `tci.<name>` or, when the first argument is a
        // receiver number, `tci.<name>.<n>`, with the remaining arguments.
        if NOISY.iter().any(|n| name.starts_with(n)) {
            return;
        }
        let read = |s: &str| {
            if s.eq_ignore_ascii_case("true") {
                Value::Bool(true)
            } else if s.eq_ignore_ascii_case("false") {
                Value::Bool(false)
            } else if let Ok(n) = s.parse::<f64>() {
                Value::Number(n)
            } else {
                Value::Text(s.to_string())
            }
        };
        let p = &self.prefix;
        match a {
            [] => out.push((format!("{p}tci.{name}"), Value::Bool(true))),
            [v] => out.push((format!("{p}tci.{name}"), read(v))),
            [n, rest @ ..] if n.parse::<u32>().is_ok() => {
                let v = if rest.len() == 1 {
                    read(rest[0])
                } else {
                    Value::Text(rest.join(","))
                };
                out.push((format!("{p}tci.{name}.{n}"), v));
            }
            _ => out.push((format!("{p}tci.{name}"), Value::Text(a.join(",")))),
        }
    }

    /// The commands ShackHub translates itself. Returns false when unknown.
    fn decode_builtin(&mut self, name: &str, a: &[&str], out: &mut Vec<(String, Value)>) -> bool {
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
            return true;
        }
        if let Some((_, suffix)) = RX_NUMBERS.iter().find(|(c, _)| *c == name) {
            if let (Some(r), Some(n)) = (rx(0), num(1)) {
                push(format!("rx{}.{suffix}", r + 1), Value::Number(n));
            }
            return true;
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
            _ => return false,
        }
        true
    }

    /// Encode a canonical key change into a TCI command.
    pub fn encode(&self, key: &str, value: &Value) -> Option<String> {
        let k = key.strip_prefix(&self.prefix)?;
        if let Some(c) = self.custom.encode(k, value) {
            return Some(format!("{c};"));
        }
        if let Some(c) = self.encode_builtin(k, value) {
            return Some(c);
        }
        if let Some(c) = extras().encode(k, value) {
            return Some(format!("{c};"));
        }
        // `tci.<name>` / `tci.<name>.<n>`: send as is.
        let rest = k.strip_prefix("tci.")?;
        let v = match value {
            Value::Bool(b) => b.to_string(),
            Value::Number(n) if n.fract() == 0.0 => format!("{}", *n as i64),
            other => other.to_string(),
        };
        Some(match rest.split_once('.') {
            Some((name, n)) => format!("{name}:{n},{v};"),
            None => format!("{rest}:{v};"),
        })
    }

    fn encode_builtin(&self, k: &str, value: &Value) -> Option<String> {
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
    fn known_commands_of_thetis_aether_zeus() {
        let mut c = TciCodec::new("t");
        let out = c.decode(
            "agc_mode:0,normal;rx_nr_enable_ex:1,true,2;rx_step_att_ex:0,12;\
             mon_enable:true;cw_keyer_speed:25;vfo_lock:0,1,true;rx_nb2_enable:0,true;\
             rx_channel_sensors_ex:0,0,-80.5,-82.0,-60.0;",
        );
        let get = |k: &str| out.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
        assert_eq!(get("radio.t.rx1.agc"), Some(Value::Text("normal".into())));
        assert_eq!(get("radio.t.rx2.nr_level"), Some(Value::Number(2.0)));
        assert_eq!(get("radio.t.rx1.att"), Some(Value::Number(12.0)));
        assert_eq!(get("radio.t.tx.monitor"), Some(Value::Bool(true)));
        assert_eq!(get("radio.t.cw.speed"), Some(Value::Number(25.0)));
        assert_eq!(get("radio.t.rx1.vfo.b.lock"), Some(Value::Bool(true)));
        assert_eq!(get("radio.t.rx1.nb2"), Some(Value::Bool(true)));
        assert_eq!(get("radio.t.rx1.meter.s"), Some(Value::Number(-80.5)));
        assert_eq!(get("radio.t.rx1.meter.s_peak"), Some(Value::Number(-60.0)));
        let e = |k: &str, v: Value| c.encode(&format!("radio.t.{k}"), &v);
        assert_eq!(
            e("rx1.agc", Value::Text("FAST".into())).as_deref(),
            Some("agc_mode:0,fast;")
        );
        assert_eq!(
            e("cw.speed", Value::Number(30.0)).as_deref(),
            Some("cw_keyer_speed:30;")
        );
        assert_eq!(
            e("vfo.swap", Value::Bool(true)).as_deref(),
            Some("vfo_swap_ex;")
        );
        assert_eq!(
            e("rx2.nr_level", Value::Number(3.0)).as_deref(),
            Some("rx_nr_enable_ex:1,true,3;")
        );
        // Built-in commands still win.
        assert_eq!(
            e("rx1.nr", Value::Bool(true)).as_deref(),
            Some("RX_NR_ENABLE:0,true;")
        );
    }

    #[test]
    fn unknown_commands_both_ways() {
        let mut c = TciCodec::new("t");
        let out = c.decode(
            "rx_fancy_enable:1,true;app_theme:dark;rx_thing:0,1,2;rx_channel_sensors_ex:0,1,-90,-91,-80;",
        );
        assert_eq!(
            out,
            vec![
                ("radio.t.tci.rx_fancy_enable.1".into(), Value::Bool(true)),
                ("radio.t.tci.app_theme".into(), Value::Text("dark".into())),
                ("radio.t.tci.rx_thing.0".into(), Value::Text("1,2".into())),
            ]
        );
        assert_eq!(
            c.encode("radio.t.tci.rx_fancy_enable.1", &Value::Bool(false))
                .as_deref(),
            Some("rx_fancy_enable:1,false;")
        );
        assert_eq!(
            c.encode("radio.t.tci.app_theme", &Value::Text("light".into()))
                .as_deref(),
            Some("app_theme:light;")
        );
    }

    #[test]
    fn custom_commands_override() {
        let specs: Vec<CommandSpec> = serde_json::from_value(serde_json::json!([
            { "key": "rx{rx}.nr", "command": "rx_nr_enable_ex:{rx},{value:bool},1" },
            { "key": "rx{rx}.apf", "command": "rx_apf_enable:{rx},{value:bool}" }
        ]))
        .unwrap();
        let mut c = TciCodec::with_commands("t", &specs).unwrap();
        assert_eq!(
            c.encode("radio.t.rx1.nr", &Value::Bool(true)).as_deref(),
            Some("rx_nr_enable_ex:0,true,1;")
        );
        assert_eq!(
            c.decode("rx_apf_enable:0,true;"),
            vec![("radio.t.rx1.apf".into(), Value::Bool(true))]
        );
    }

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
