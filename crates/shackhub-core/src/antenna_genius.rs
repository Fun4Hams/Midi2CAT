// SPDX-License-Identifier: GPL-3.0-or-later
//! 4O3A Antenna Genius TCP API (port 9007): commands `C<seq>|<command>`,
//! answers `R<seq>|<hex code>|<message>`, status `S0|<message>`.
//!
//! State keys (under `radio.<name>.`), port `a` = radio port 1, `b` = 2:
//! - `port.a.band`: band name (`20m`, as the Antenna Genius calls it) or id;
//!   setting it selects that band by hand, so its antennas are chosen.
//! - `port.a.rx`, `port.a.tx`: antenna number (0 = none); `port.a.ant`
//!   sets both.
//! - `port.a.auto`: true = the band comes from the radio's band data.
//! - `port.a.tx_on`, `port.a.inhibit`: read only.
//! - `antenna.<n>`: the name of antenna n (read only).

use crate::state::Value;
use std::collections::BTreeMap;

/// Band id → name, from `band list`.
pub type Bands = BTreeMap<u32, String>;

fn port_letter(id: &str) -> Option<&'static str> {
    match id {
        "1" => Some("a"),
        "2" => Some("b"),
        _ => None,
    }
}

fn port_id(letter: &str) -> Option<u8> {
    match letter {
        "a" => Some(1),
        "b" => Some(2),
        _ => None,
    }
}

/// `key=value` pairs of a message.
fn fields(msg: &str) -> BTreeMap<&str, &str> {
    msg.split_whitespace()
        .filter_map(|w| w.split_once('='))
        .collect()
}

/// The message part of an answer or status line: `R5|0|port 1 ...` or
/// `S0|port 1 ...` → `port 1 ...`. `None` for an error answer.
pub fn message(line: &str) -> Option<&str> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix('S') {
        return rest.split_once('|').map(|(_, m)| m);
    }
    let rest = line.strip_prefix('R').or_else(|| line.strip_prefix('C'))?;
    let mut parts = rest.splitn(3, '|');
    let _seq = parts.next()?;
    let code = parts.next()?;
    if u32::from_str_radix(code.trim(), 16).ok()? != 0 {
        return None;
    }
    Some(parts.next().unwrap_or(""))
}

/// The sequence number and the error code of an answer line.
pub fn answer_of(line: &str) -> Option<(u32, u32)> {
    let rest = line.trim().strip_prefix('R')?;
    let mut parts = rest.splitn(3, '|');
    let seq = parts.next()?.parse().ok()?;
    let code = u32::from_str_radix(parts.next()?.trim(), 16).ok()?;
    Some((seq, code))
}

/// State from a message: a `port …` line, a `band …` line (stored in
/// `bands`) or an `antenna …` line.
pub fn decode(msg: &str, bands: &mut Bands) -> Vec<(String, Value)> {
    let mut words = msg.split_whitespace();
    let (Some(what), Some(id)) = (words.next(), words.next()) else {
        return Vec::new();
    };
    let f = fields(msg);
    let mut out = Vec::new();
    match what {
        "port" => {
            let Some(p) = port_letter(id) else {
                return out;
            };
            let num = |k: &str| f.get(k).and_then(|v| v.parse::<f64>().ok());
            if let Some(b) = f.get("band").and_then(|v| v.parse::<u32>().ok()) {
                let name = bands.get(&b).cloned().unwrap_or_else(|| {
                    if b == 0 {
                        String::new()
                    } else {
                        b.to_string()
                    }
                });
                out.push((format!("port.{p}.band"), Value::Text(name)));
            }
            for (k, key) in [("rxant", "rx"), ("txant", "tx")] {
                if let Some(n) = num(k) {
                    out.push((format!("port.{p}.{key}"), Value::Number(n)));
                }
            }
            for (k, key) in [("auto", "auto"), ("tx", "tx_on"), ("inhibit", "inhibit")] {
                if let Some(n) = num(k) {
                    out.push((format!("port.{p}.{key}"), Value::Bool(n != 0.0)));
                }
            }
        }
        "band" => {
            if let (Ok(id), Some(name)) = (id.parse::<u32>(), f.get("name")) {
                bands.insert(id, name.to_string());
            }
        }
        "antenna" => {
            if let Some(name) = f.get("name") {
                out.push((format!("antenna.{id}"), Value::Text(name.replace('_', " "))));
            }
        }
        _ => {}
    }
    out
}

/// A band given as a name (`20m`, case ignored) or as an id. Empty (a
/// radio tuned outside the bands) is `None`: the last band stays.
fn band_id(v: &Value, bands: &Bands) -> Option<u32> {
    let t = v.to_string();
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    bands
        .iter()
        .find(|(_, n)| n.eq_ignore_ascii_case(t))
        .map(|(id, _)| *id)
        .or_else(|| t.parse::<u32>().ok().filter(|id| *id <= 15))
}

/// The command (without `C<seq>|`) for a state change.
pub fn encode(suffix: &str, value: &Value, bands: &Bands) -> Option<String> {
    let rest = suffix.strip_prefix("port.")?;
    let (p, what) = rest.split_once('.')?;
    let id = port_id(p)?;
    let n = || value.as_f64().map(|n| n.max(0.0).round() as u32);
    match what {
        "band" => Some(format!(
            "port set {id} auto=0 source=MANUAL band={}",
            band_id(value, bands)?
        )),
        "rx" => Some(format!("port set {id} rxant={}", n()?)),
        "tx" => Some(format!("port set {id} txant={}", n()?)),
        "ant" => {
            let a = n()?;
            Some(format!("port set {id} rxant={a} txant={a}"))
        }
        "auto" => Some(format!(
            "port set {id} auto={}",
            if value.as_bool() { 1 } else { 0 }
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bands() -> Bands {
        let mut b = Bands::new();
        decode("band 3 name=40m freq_start=7.0 freq_stop=7.3", &mut b);
        decode("band 5 name=20m freq_start=14.0 freq_stop=14.35", &mut b);
        b
    }

    #[test]
    fn reads_port_status() {
        let mut b = bands();
        let m = message("R15|0|port 1 auto=1 source=AUTO band=5 rxant=2 txant=3 tx=0 inhibit=0")
            .unwrap();
        let s = decode(m, &mut b);
        assert!(s.contains(&("port.a.band".into(), Value::Text("20m".into()))));
        assert!(s.contains(&("port.a.rx".into(), Value::Number(2.0))));
        assert!(s.contains(&("port.a.tx".into(), Value::Number(3.0))));
        assert!(s.contains(&("port.a.auto".into(), Value::Bool(true))));
        let m = message("S0|port 2 band=0 rxant=0 txant=0").unwrap();
        assert!(decode(m, &mut b).contains(&("port.b.band".into(), Value::Text(String::new()))));
        assert_eq!(message("R3|31|unknown command"), None);
        assert_eq!(answer_of("R3|31|x"), Some((3, 0x31)));
    }

    #[test]
    fn writes_commands() {
        let b = bands();
        assert_eq!(
            encode("port.a.band", &Value::Text("40M".into()), &b).as_deref(),
            Some("port set 1 auto=0 source=MANUAL band=3")
        );
        assert_eq!(
            encode("port.b.band", &Value::Number(5.0), &b).as_deref(),
            Some("port set 2 auto=0 source=MANUAL band=5")
        );
        assert_eq!(encode("port.a.band", &Value::Text("2m".into()), &b), None);
        assert_eq!(
            encode("port.a.ant", &Value::Number(4.0), &b).as_deref(),
            Some("port set 1 rxant=4 txant=4")
        );
        assert_eq!(
            encode("port.a.auto", &Value::Bool(true), &b).as_deref(),
            Some("port set 1 auto=1")
        );
        assert_eq!(encode("port.c.rx", &Value::Number(1.0), &b), None);
    }

    #[test]
    fn reads_antenna_names() {
        let mut b = Bands::new();
        let s = decode("antenna 2 name=Yagi_20-10 tx=1", &mut b);
        assert_eq!(
            s,
            vec![("antenna.2".into(), Value::Text("Yagi 20-10".into()))]
        );
    }
}
