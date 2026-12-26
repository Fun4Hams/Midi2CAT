// SPDX-License-Identifier: GPL-3.0-or-later
//! The Hamlib `rigctld` network protocol, served by ShackHub (CAT proxy).
//!
//! Programs such as WSJT-X, Log4OM or fldigi connect as if to Hamlib's
//! `rigctld` ("Hamlib NET rigctl", model 2). Reads are answered from the
//! state ShackHub already has; writes become canonical keys that the engine
//! sends to the radio, with its safety rules. No radio driver lives here:
//! the radio itself is reached through one of ShackHub's endpoints.

use crate::rigctl::{from_hamlib_mode, to_hamlib_mode};
use crate::state::Value;

/// What the server knows about the radio it serves.
pub trait RadioView {
    /// A canonical key of the radio, e.g. `rx1.vfo.a.freq`.
    fn get(&self, suffix: &str) -> Option<Value>;
    /// Whether the radio must not be keyed now: another one transmits (TX
    /// interlock), or its antenna is being switched.
    fn tx_locked(&self) -> bool;
}

/// The answer to one command line.
#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Text to send back (may be empty).
    pub reply: String,
    /// Keys to set on the radio (suffixes after `radio.<name>.`).
    pub sets: Vec<(String, Value)>,
    /// The client asked to end the connection.
    pub close: bool,
}

/// Hamlib error codes (sent negated in `RPRT`).
const EINVAL: i32 = 1;
const ERJCTED: i32 = 9;
const ENAVAIL: i32 = 11;

/// Per-connection state.
#[derive(Debug, Default)]
pub struct Session {
    /// `\chk_vfo` was asked: `\dump_state` then adds the protocol 1 fields.
    chk_vfo: bool,
}

struct Cmd {
    long: &'static str,
    /// Labels of the values a get returns (extended mode), or of the
    /// arguments of a set.
    labels: &'static [&'static str],
}

fn lookup(word: &str) -> Option<(char, Cmd)> {
    let w = word.strip_prefix('\\').unwrap_or(word);
    const TABLE: &[(char, &str, &[&str])] = &[
        ('f', "get_freq", &["Frequency"]),
        ('F', "set_freq", &["Frequency"]),
        ('m', "get_mode", &["Mode", "Passband"]),
        ('M', "set_mode", &["Mode", "Passband"]),
        ('v', "get_vfo", &["VFO"]),
        ('V', "set_vfo", &["VFO"]),
        ('t', "get_ptt", &["PTT"]),
        ('T', "set_ptt", &["PTT"]),
        ('s', "get_split_vfo", &["Split", "TX VFO"]),
        ('S', "set_split_vfo", &["Split", "TX VFO"]),
        ('i', "get_split_freq", &["TX Frequency"]),
        ('I', "set_split_freq", &["TX Frequency"]),
        ('x', "get_split_mode", &["TX Mode", "TX Passband"]),
        ('X', "set_split_mode", &["TX Mode", "TX Passband"]),
        ('l', "get_level", &["Level Value"]),
        ('L', "set_level", &["Level", "Level Value"]),
        ('u', "get_func", &["Func Status"]),
        ('U', "set_func", &["Func", "Func Status"]),
        ('q', "quit", &[]),
        ('Q', "quit", &[]),
    ];
    const LONG_ONLY: &[(char, &str, &[&str])] = &[
        ('1', "dump_caps", &[]),
        ('\u{1}', "dump_state", &[]),
        ('\u{2}', "chk_vfo", &["ChkVFO"]),
        ('\u{3}', "get_powerstat", &["Power Status"]),
        ('\u{4}', "set_powerstat", &["Power Status"]),
        ('\u{5}', "get_lock_mode", &["Locked"]),
        (
            '\u{6}',
            "get_vfo_info",
            &["Freq", "Mode", "Width", "Split", "SatMode"],
        ),
    ];
    let mk = |&(c, long, labels): &(char, &'static str, &'static [&'static str])| {
        (c, Cmd { long, labels })
    };
    if w.chars().count() == 1 && !word.starts_with('\\') {
        let c = w.chars().next()?;
        return TABLE.iter().find(|t| t.0 == c).map(mk);
    }
    TABLE.iter().chain(LONG_ONLY).find(|t| t.1 == w).map(mk)
}

/// rigctld's levels and their canonical keys: (Hamlib name, key, scale).
/// The value Hamlib sees is `key value × scale`.
const LEVELS: &[(&str, &str, f64)] = &[
    ("AF", "volume", 1.0),
    ("RF", "rx1.rf_gain", 1.0),
    ("RFPOWER", "tx.drive", 0.01),
    ("RFPOWER_METER_WATTS", "tx.meter.power", 1.0),
    ("SWR", "tx.meter.swr", 1.0),
];
/// Levels that can be set.
const SET_LEVELS: &[&str] = &["AF", "RF", "RFPOWER"];
const FUNCS: &[(&str, &str)] = &[
    ("NR", "rx1.nr"),
    ("NB", "rx1.nb"),
    ("ANF", "rx1.anf"),
    ("MUTE", "mute"),
    ("LOCK", "rx1.lock"),
];

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn fmt_num(n: f64) -> String {
    if (n - n.round()).abs() < 1e-9 {
        format!("{}", n.round() as i64)
    } else {
        let s = format!("{n:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

impl Session {
    /// Handle one line from the client. `allow_ptt` is the server's
    /// setting; PTT is refused without it, and while another radio
    /// transmits.
    pub fn handle(&mut self, line: &str, radio: &dyn RadioView, allow_ptt: bool) -> Outcome {
        let line = line.trim_end_matches(['\r', '\n']).trim_start();
        if line.is_empty() {
            return Outcome::default();
        }
        // Extended response mode: a punctuation prefix picks the separator.
        let (ext, rest) = match line.chars().next() {
            Some(c @ ('+' | ';' | '|' | ',')) => {
                (Some(if c == '+' { '\n' } else { c }), &line[1..])
            }
            _ => (None, line),
        };
        let mut words = rest.split_whitespace();
        let Some(word) = words.next() else {
            return Outcome::default();
        };
        // Single-letter commands may run on: `F14074000`.
        let (word, glued) = if !word.starts_with('\\') && word.len() > 1 {
            (&word[..1], Some(&word[1..]))
        } else {
            (word, None)
        };
        let args: Vec<&str> = glued.into_iter().chain(words).collect();
        let mut out = Outcome::default();
        let Some((short, cmd)) = lookup(word) else {
            out.reply = rprt(ext, word, &args, -ENAVAIL);
            return out;
        };
        let result = self.run(short, &cmd, &args, radio, allow_ptt, &mut out);
        out.reply = match result {
            Ok(values) if values.is_empty() => rprt(ext, cmd.long, &args, 0),
            Ok(values) => match ext {
                None => values.iter().map(|v| format!("{v}\n")).collect(),
                Some(sep) => {
                    let mut s = format!("{}:", cmd.long);
                    for a in &args {
                        s.push(' ');
                        s.push_str(a);
                    }
                    s.push(sep);
                    for (i, v) in values.iter().enumerate() {
                        let label = cmd.labels.get(i).copied().unwrap_or("Value");
                        s.push_str(&format!("{label}: {v}{sep}"));
                    }
                    s.push_str("RPRT 0\n");
                    s
                }
            },
            Err(code) => {
                out.sets.clear();
                rprt(ext, cmd.long, &args, -code)
            }
        };
        out
    }

    fn run(
        &mut self,
        short: char,
        cmd: &Cmd,
        args: &[&str],
        radio: &dyn RadioView,
        allow_ptt: bool,
        out: &mut Outcome,
    ) -> Result<Vec<String>, i32> {
        let get = |k: &str| radio.get(k);
        let need = |k: &str| get(k).ok_or(ENAVAIL);
        let arg = |i: usize| args.get(i).copied().ok_or(EINVAL);
        let arg_num = |i: usize| arg(i)?.parse::<f64>().map_err(|_| EINVAL);
        let split = get("rx1.split").map(|v| v.as_bool()).unwrap_or(false);
        match (short, cmd.long) {
            ('f', _) => Ok(vec![fmt_num(num(&need("rx1.vfo.a.freq")?).ok_or(EINVAL)?)]),
            ('F', _) => {
                out.sets
                    .push(("rx1.vfo.a.freq".into(), Value::Number(arg_num(0)?.round())));
                Ok(vec![])
            }
            ('m', _) => {
                let mode = to_hamlib_mode(&need("rx1.mode")?.to_string());
                let width = get("rx1.filter.width").and_then(|v| num(&v)).unwrap_or(0.0);
                Ok(vec![mode, fmt_num(width)])
            }
            ('M', _) => {
                let mode = arg(0)?;
                out.sets
                    .push(("rx1.mode".into(), Value::Text(from_hamlib_mode(mode))));
                // -1: no change, 0: the radio's default.
                if let Some(w) = args.get(1).and_then(|w| w.parse::<f64>().ok()) {
                    if w > 0.0 {
                        out.sets.push(("rx1.filter.width".into(), Value::Number(w)));
                    }
                }
                Ok(vec![])
            }
            ('v', _) => Ok(vec!["VFOA".into()]),
            ('V', _) => match arg(0)? {
                "VFOA" | "currVFO" | "Main" | "MainA" => Ok(vec![]),
                _ => Err(ENAVAIL),
            },
            ('t', _) => Ok(vec![if get("tx.ptt").is_some_and(|v| v.as_bool()) {
                "1"
            } else {
                "0"
            }
            .into()]),
            ('T', _) => {
                let on = arg_num(0)? != 0.0;
                if on && (!allow_ptt || radio.tx_locked()) {
                    return Err(ERJCTED);
                }
                out.sets.push(("tx.ptt".into(), Value::Bool(on)));
                Ok(vec![])
            }
            ('s', _) => Ok(vec![
                if split { "1" } else { "0" }.into(),
                if split { "VFOB" } else { "VFOA" }.into(),
            ]),
            ('S', _) => {
                out.sets
                    .push(("rx1.split".into(), Value::Bool(arg_num(0)? != 0.0)));
                Ok(vec![])
            }
            ('i', _) => {
                let k = if split {
                    "rx1.vfo.b.freq"
                } else {
                    "rx1.vfo.a.freq"
                };
                Ok(vec![fmt_num(num(&need(k)?).ok_or(EINVAL)?)])
            }
            ('I', _) => {
                out.sets
                    .push(("rx1.vfo.b.freq".into(), Value::Number(arg_num(0)?.round())));
                Ok(vec![])
            }
            ('x', _) => {
                let mode = to_hamlib_mode(&need("rx1.mode")?.to_string());
                let width = get("rx1.filter.width").and_then(|v| num(&v)).unwrap_or(0.0);
                Ok(vec![mode, fmt_num(width)])
            }
            // One mode for RX and TX: the TX mode follows the RX mode.
            ('X', _) => Ok(vec![]),
            ('l', _) => {
                let name = arg(0)?;
                if name == "STRENGTH" {
                    // dBm → dB relative to S9
                    let dbm = num(&need("rx1.meter.s")?).ok_or(EINVAL)?;
                    return Ok(vec![fmt_num((dbm + 73.0).round())]);
                }
                if name == "RFPOWER_METER" {
                    let w = num(&need("tx.meter.power")?).ok_or(EINVAL)?;
                    let max = get("tx.power")
                        .and_then(|v| num(&v))
                        .filter(|m| *m > 0.0)
                        .unwrap_or(100.0);
                    return Ok(vec![fmt_num((w / max).clamp(0.0, 1.0))]);
                }
                let (_, key, scale) = LEVELS.iter().find(|l| l.0 == name).ok_or(ENAVAIL)?;
                Ok(vec![fmt_num(num(&need(key)?).ok_or(EINVAL)? * scale)])
            }
            ('L', _) => {
                let name = arg(0)?;
                let v = arg_num(1)?;
                if !SET_LEVELS.contains(&name) {
                    return Err(ENAVAIL);
                }
                let (_, key, scale) = LEVELS.iter().find(|l| l.0 == name).ok_or(ENAVAIL)?;
                let value = if *scale == 0.01 {
                    (v * 100.0).round()
                } else {
                    v
                };
                out.sets.push((key.to_string(), Value::Number(value)));
                Ok(vec![])
            }
            ('u', _) => {
                let (_, key) = FUNCS
                    .iter()
                    .find(|f| f.0 == arg(0).unwrap_or(""))
                    .ok_or(ENAVAIL)?;
                Ok(vec![if need(key)?.as_bool() { "1" } else { "0" }.into()])
            }
            ('U', _) => {
                let (_, key) = FUNCS
                    .iter()
                    .find(|f| f.0 == arg(0).unwrap_or(""))
                    .ok_or(ENAVAIL)?;
                out.sets
                    .push((key.to_string(), Value::Bool(arg_num(1)? != 0.0)));
                Ok(vec![])
            }
            ('q' | 'Q', _) => {
                out.close = true;
                Ok(vec![])
            }
            (_, "chk_vfo") => {
                self.chk_vfo = true;
                Ok(vec!["0".into()])
            }
            (_, "dump_state") => Ok(vec![dump_state(self.chk_vfo).trim_end().to_string()]),
            (_, "get_powerstat") => Ok(vec!["1".into()]),
            (_, "set_powerstat") => Ok(vec![]),
            (_, "get_lock_mode") => Ok(vec!["0".into()]),
            (_, "get_vfo_info") => {
                let f = num(&need("rx1.vfo.a.freq")?).ok_or(EINVAL)?;
                let mode = to_hamlib_mode(&need("rx1.mode")?.to_string());
                let width = get("rx1.filter.width").and_then(|v| num(&v)).unwrap_or(0.0);
                Ok(vec![
                    fmt_num(f),
                    mode,
                    fmt_num(width),
                    if split { "1" } else { "0" }.into(),
                    "0".into(),
                ])
            }
            _ => Err(ENAVAIL),
        }
    }
}

fn rprt(ext: Option<char>, name: &str, args: &[&str], code: i32) -> String {
    match ext {
        None => format!("RPRT {code}\n"),
        Some(sep) => {
            let mut s = format!("{name}:");
            for a in args {
                s.push(' ');
                s.push_str(a);
            }
            s.push(sep);
            s.push_str(&format!("RPRT {code}\n"));
            s
        }
    }
}

/// Modes this server offers (Hamlib bits): AM CW USB LSB RTTY FM WFM CWR
/// RTTYR PKTLSB PKTUSB PKTFM.
const MODES: &str = "0x1dff";

/// The capabilities a Hamlib client reads first. Model 2 ("NET rigctl"),
/// HF to 70 cm, one VFO plus split.
pub fn dump_state(protocol1: bool) -> String {
    let mut s = String::new();
    s.push_str("1\n2\n0\n");
    s.push_str(&format!(
        "100000.000000 1300000000.000000 {MODES} -1 -1 0x3 0x1\n"
    ));
    s.push_str("0 0 0 0 0 0 0\n");
    s.push_str(&format!(
        "100000.000000 1300000000.000000 {MODES} 5000 100000 0x3 0x1\n"
    ));
    s.push_str("0 0 0 0 0 0 0\n");
    s.push_str(&format!("{MODES} 1\n{MODES} 0\n0 0\n"));
    s.push_str(&format!("{MODES} 2400\n{MODES} 500\n{MODES} 0\n0 0\n"));
    s.push_str("9999\n9999\n0\n0\n\n\n");
    // has_get_func, has_set_func (NB ANF NR LOCK MUTE), has_get_level (AF
    // RF RFPOWER SWR STRENGTH RFPOWER_METER RFPOWER_METER_WATTS),
    // has_set_level (AF RF RFPOWER), get and set parms (none).
    s.push_str("0x30302\n0x30302\n0x8150001018\n0x1018\n0x0\n0x0\n");
    if protocol1 {
        s.push_str("vfo_ops=0x0\nptt_type=0x1\ntargetable_vfo=0x0\n");
        s.push_str("has_set_vfo=1\nhas_get_vfo=1\nhas_set_freq=1\nhas_get_freq=1\n");
        s.push_str("has_set_conf=0\nhas_get_conf=0\nhas_power2mW=0\nhas_mW2power=0\n");
        s.push_str("has_get_ant=0\nhas_set_ant=0\ntimeout=0\nrig_model=2\n");
        s.push_str("rigctld_version=ShackHub\nhamlib_version=ShackHub\ndone\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Radio(HashMap<&'static str, Value>, bool);
    impl RadioView for Radio {
        fn get(&self, k: &str) -> Option<Value> {
            self.0.get(k).cloned()
        }
        fn tx_locked(&self) -> bool {
            self.1
        }
    }
    fn radio() -> Radio {
        Radio(
            HashMap::from([
                ("rx1.vfo.a.freq", Value::Number(14_074_000.0)),
                ("rx1.vfo.b.freq", Value::Number(14_076_000.0)),
                ("rx1.mode", Value::Text("DIGU".into())),
                ("rx1.filter.width", Value::Number(3000.0)),
                ("tx.ptt", Value::Bool(false)),
                ("tx.drive", Value::Number(50.0)),
                ("rx1.meter.s", Value::Number(-83.0)),
                ("rx1.nr", Value::Bool(true)),
            ]),
            false,
        )
    }

    fn ask(s: &mut Session, line: &str, r: &Radio, ptt: bool) -> Outcome {
        s.handle(line, r, ptt)
    }

    #[test]
    fn reads_come_from_the_state() {
        let (mut s, r) = (Session::default(), radio());
        assert_eq!(ask(&mut s, "f", &r, false).reply, "14074000\n");
        assert_eq!(ask(&mut s, "\\get_freq", &r, false).reply, "14074000\n");
        assert_eq!(ask(&mut s, "m", &r, false).reply, "PKTUSB\n3000\n");
        assert_eq!(ask(&mut s, "t", &r, false).reply, "0\n");
        assert_eq!(ask(&mut s, "v", &r, false).reply, "VFOA\n");
        assert_eq!(ask(&mut s, "s", &r, false).reply, "0\nVFOA\n");
        assert_eq!(ask(&mut s, "l RFPOWER", &r, false).reply, "0.5\n");
        assert_eq!(ask(&mut s, "l STRENGTH", &r, false).reply, "-10\n");
        assert_eq!(ask(&mut s, "u NR", &r, false).reply, "1\n");
        assert_eq!(ask(&mut s, "\\get_powerstat", &r, false).reply, "1\n");
    }

    #[test]
    fn extended_mode_labels_the_values() {
        let (mut s, r) = (Session::default(), radio());
        assert_eq!(
            ask(&mut s, "+f", &r, false).reply,
            "get_freq:\nFrequency: 14074000\nRPRT 0\n"
        );
        assert_eq!(
            ask(&mut s, "+\\get_mode", &r, false).reply,
            "get_mode:\nMode: PKTUSB\nPassband: 3000\nRPRT 0\n"
        );
        assert_eq!(
            ask(&mut s, "+F 7074000", &r, false).reply,
            "set_freq: 7074000\nRPRT 0\n"
        );
    }

    #[test]
    fn writes_become_keys() {
        let (mut s, r) = (Session::default(), radio());
        let o = ask(&mut s, "F 7074000", &r, false);
        assert_eq!(o.reply, "RPRT 0\n");
        assert_eq!(
            o.sets,
            vec![("rx1.vfo.a.freq".into(), Value::Number(7_074_000.0))]
        );
        let o = ask(&mut s, "F7074000.4", &r, false);
        assert_eq!(
            o.sets,
            vec![("rx1.vfo.a.freq".into(), Value::Number(7_074_000.0))]
        );
        let o = ask(&mut s, "M PKTUSB -1", &r, false);
        assert_eq!(
            o.sets,
            vec![("rx1.mode".into(), Value::Text("DIGU".into()))]
        );
        let o = ask(&mut s, "M USB 2400", &r, false);
        assert_eq!(o.sets.len(), 2);
        let o = ask(&mut s, "L RFPOWER 0.25", &r, false);
        assert_eq!(o.sets, vec![("tx.drive".into(), Value::Number(25.0))]);
        let o = ask(&mut s, "S 1 VFOB", &r, false);
        assert_eq!(o.sets, vec![("rx1.split".into(), Value::Bool(true))]);
    }

    #[test]
    fn ptt_needs_permission_and_a_free_interlock() {
        let (mut s, mut r) = (Session::default(), radio());
        let o = ask(&mut s, "T 1", &r, false);
        assert_eq!(o.reply, "RPRT -9\n");
        assert!(o.sets.is_empty());
        let o = ask(&mut s, "T 1", &r, true);
        assert_eq!(o.sets, vec![("tx.ptt".into(), Value::Bool(true))]);
        r.1 = true;
        assert_eq!(ask(&mut s, "T 1", &r, true).reply, "RPRT -9\n");
        // Releasing is always allowed.
        let o = ask(&mut s, "T 0", &r, false);
        assert_eq!(o.sets, vec![("tx.ptt".into(), Value::Bool(false))]);
    }

    #[test]
    fn unknown_and_missing() {
        let (mut s, r) = (Session::default(), radio());
        assert_eq!(
            ask(&mut s, "\\set_ctcss_tone 885", &r, false).reply,
            "RPRT -11\n"
        );
        assert_eq!(ask(&mut s, "l KEYSPD", &r, false).reply, "RPRT -11\n");
        assert_eq!(ask(&mut s, "F", &r, false).reply, "RPRT -1\n");
        let empty = Radio(HashMap::new(), false);
        assert_eq!(ask(&mut s, "f", &empty, false).reply, "RPRT -11\n");
        assert!(ask(&mut s, "q", &r, false).close);
    }

    #[test]
    fn dump_state_shape() {
        let (mut s, r) = (Session::default(), radio());
        assert_eq!(ask(&mut s, "\\chk_vfo", &r, false).reply, "0\n");
        let d = ask(&mut s, "\\dump_state", &r, false).reply;
        assert!(d.starts_with("1\n2\n0\n"));
        assert!(d.ends_with("done\n"));
        // Without chk_vfo: the old format, no key=value lines.
        let d = Session::default().handle("\\dump_state", &r, false).reply;
        assert!(!d.contains("done"));
    }
}
