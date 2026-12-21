// SPDX-License-Identifier: GPL-3.0-or-later
//! Wavelog radio interface: what is sent to `api/radio` (v1) or
//! `api/v2/radio` (v2), and how Wavelog's QSY requests
//! (`<cat_url>/<Hz>/<mode>`) are read. The network side lives in the
//! binary's `wavelog_client`.
//!
//! Keys of the endpoint (`radio.<endpoint>.…`):
//! - `assign.<radio>`: the accounts a radio reports to, a comma list
//!   (settable, e.g. `dl1abc,club`; empty = none)
//! - `account.<name>.ok`: the last update to that account worked
//! - `qsy`: the last QSY request, e.g. `ftx1 14074000 USB`

use crate::state::Value;
use serde_json::{json, Map};

/// API v2 tokens start with `wl2_`; everything else is a v1 key.
pub fn is_v2(token: &str) -> bool {
    token.starts_with("wl2_")
}

/// The API base: the Wavelog address with `/index.php`, which works with
/// and without URL rewriting.
pub fn api_base(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.ends_with("/index.php") {
        u.to_string()
    } else {
        format!("{u}/index.php")
    }
}

/// The radio status endpoint for a token.
pub fn radio_url(url: &str, token: &str) -> String {
    if is_v2(token) {
        format!("{}/api/v2/radio", api_base(url))
    } else {
        format!("{}/api/radio", api_base(url))
    }
}

/// A ShackHub mode as Wavelog expects it (Hamlib names, as WaveLogGate
/// sends them; Wavelog maps them to ADIF modes).
pub fn wavelog_mode(mode: &str) -> String {
    match mode.to_ascii_uppercase().as_str() {
        "DIGU" | "DATA-U" | "USB-D" | "PKTUSB" => "PKTUSB".into(),
        "DIGL" | "DATA-L" | "LSB-D" | "PKTLSB" => "PKTLSB".into(),
        "DIGFM" | "DATA-FM" | "PKTFM" => "PKTFM".into(),
        "CWU" | "CWL" | "CWR" | "CW-R" | "CW-U" | "CW-L" => "CW".into(),
        "SAM" | "DSB" | "AMN" => "AM".into(),
        "NFM" | "FMN" | "WFM" => "FM".into(),
        "RTTYL" | "RTTYU" | "RTTYR" | "FSK" | "FSKR" => "RTTY".into(),
        "" => String::new(),
        m => m.chars().take(10).collect(),
    }
}

/// A mode from a QSY request (`lsb`, `usb`, `cw`, `fm`, `am`, `rtty`,
/// `pkt`, `dig`, `pktlsb`, `pktusb`, `pktfm`) as a ShackHub mode.
pub fn qsy_mode(mode: &str) -> Option<String> {
    let m = match mode.to_ascii_lowercase().as_str() {
        "lsb" => "LSB",
        "usb" => "USB",
        "cw" => "CW",
        "fm" => "FM",
        "am" => "AM",
        "rtty" => "RTTY",
        "pkt" | "dig" | "pktusb" | "data" | "ft8" | "ft4" => "DIGU",
        "pktlsb" => "DIGL",
        "pktfm" => "DIGFM",
        _ => return None,
    };
    Some(m.into())
}

/// What one radio reports.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RadioStatus {
    /// TX frequency in Hz.
    pub freq: u64,
    pub mode: String,
    /// RX frequency and mode, in split only.
    pub freq_rx: Option<u64>,
    pub mode_rx: Option<String>,
    pub power: Option<f64>,
}

/// The keys of a radio endpoint that make up its status.
pub fn status_keys(radio: &str) -> [String; 4] {
    [
        format!("radio.{radio}.rx1.vfo.a.freq"),
        format!("radio.{radio}.rx1.vfo.b.freq"),
        format!("radio.{radio}.rx1.mode"),
        format!("radio.{radio}.split"),
    ]
}

/// Build a radio's status from state values. VFO A is the receive VFO;
/// in split the radio transmits on VFO B, so Wavelog gets B as frequency
/// and A as frequency_rx. `None` while the frequency is unknown.
pub fn status_from(
    radio: &str,
    get: impl Fn(&str) -> Option<Value>,
    power: Option<f64>,
) -> Option<RadioStatus> {
    let [a, b, m, s] = status_keys(radio);
    let fa = get(&a).and_then(|v| v.as_f64()).filter(|f| *f > 0.0)?;
    let mode = get(&m)
        .map(|v| wavelog_mode(&v.to_string()))
        .unwrap_or_default();
    let split = get(&s).map(|v| v.as_bool()).unwrap_or(false);
    let fb = get(&b).and_then(|v| v.as_f64()).filter(|f| *f > 0.0);
    let mut st = RadioStatus {
        freq: fa.round() as u64,
        mode: mode.clone(),
        power: power.filter(|p| p.is_finite() && *p > 0.0),
        ..Default::default()
    };
    if let (true, Some(fb)) = (split, fb) {
        st.freq = fb.round() as u64;
        st.freq_rx = Some(fa.round() as u64);
        st.mode_rx = Some(mode);
    }
    Some(st)
}

/// The JSON body for the radio endpoint. v1 carries the key in the body
/// and may register a `cat_url`; v2 authenticates by header and cannot.
pub fn payload(
    st: &RadioStatus,
    name: &str,
    token: &str,
    cat_url: Option<&str>,
) -> serde_json::Value {
    let mut o = Map::new();
    o.insert("radio".into(), json!(name));
    if !is_v2(token) {
        o.insert("key".into(), json!(token));
        if let Some(u) = cat_url {
            o.insert("cat_url".into(), json!(u));
        }
    }
    o.insert("frequency".into(), json!(st.freq));
    if !st.mode.is_empty() {
        o.insert("mode".into(), json!(st.mode));
    }
    if let Some(f) = st.freq_rx {
        o.insert("frequency_rx".into(), json!(f));
    }
    if let Some(m) = st.mode_rx.as_ref().filter(|m| !m.is_empty()) {
        o.insert("mode_rx".into(), json!(m));
    }
    if let Some(p) = st.power {
        // v2 wants whole watts.
        if is_v2(token) {
            o.insert("power".into(), json!(p.round() as i64));
        } else {
            o.insert("power".into(), json!((p * 10.0).round() / 10.0));
        }
    }
    serde_json::Value::Object(o)
}

/// A comma list of account names (`assign.<radio>`), trimmed, no repeats.
pub fn parse_assign(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in text
        .split([',', ';', ' '])
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        if !out.iter().any(|x| x == a) {
            out.push(a.to_string());
        }
    }
    out
}

/// A parsed QSY request.
#[derive(Debug, Clone, PartialEq)]
pub struct Qsy {
    /// The radio named in the path, if any.
    pub radio: Option<String>,
    pub hz: u64,
    /// The ShackHub mode, if a known one was given.
    pub mode: Option<String>,
}

/// Read a QSY path: `[/<secret>][/<radio>]/<Hz>[/<mode>]`.
pub fn parse_qsy_path(path: &str, secret: Option<&str>) -> Result<Qsy, String> {
    let path = path.split('?').next().unwrap_or("");
    let mut parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        if parts.first() != Some(&sec) {
            return Err("wrong or missing secret".into());
        }
        parts.remove(0);
    }
    let idx = parts
        .iter()
        .position(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        .ok_or("no frequency in the path")?;
    if idx > 1 {
        return Err("expected /<radio>/<Hz>/<mode>".into());
    }
    let hz: u64 = parts[idx].parse().map_err(|_| "bad frequency")?;
    if !(1_000..=300_000_000_000).contains(&hz) {
        return Err("frequency out of range".into());
    }
    if parts.len() > idx + 2 {
        return Err("expected /<radio>/<Hz>/<mode>".into());
    }
    Ok(Qsy {
        radio: (idx == 1).then(|| parts[0].to_string()),
        hz,
        mode: parts.get(idx + 1).and_then(|m| qsy_mode(m)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn urls_and_tokens() {
        assert!(is_v2("wl2_abc"));
        assert!(!is_v2("abc123"));
        assert_eq!(
            api_base("https://log.example.org/"),
            "https://log.example.org/index.php"
        );
        assert_eq!(
            api_base("https://x.org/wl/index.php"),
            "https://x.org/wl/index.php"
        );
        assert_eq!(
            radio_url("https://x.org", "wl2_k"),
            "https://x.org/index.php/api/v2/radio"
        );
        assert_eq!(
            radio_url("https://x.org", "k"),
            "https://x.org/index.php/api/radio"
        );
    }

    #[test]
    fn modes_both_ways() {
        assert_eq!(wavelog_mode("DIGU"), "PKTUSB");
        assert_eq!(wavelog_mode("CWR"), "CW");
        assert_eq!(wavelog_mode("usb"), "USB");
        assert_eq!(qsy_mode("pktusb").as_deref(), Some("DIGU"));
        assert_eq!(qsy_mode("LSB").as_deref(), Some("LSB"));
        assert_eq!(qsy_mode("xyz"), None);
    }

    fn state(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn status_and_payload() {
        let s = state(&[
            ("radio.ftx1.rx1.vfo.a.freq", Value::Number(14_074_000.0)),
            ("radio.ftx1.rx1.vfo.b.freq", Value::Number(14_076_000.0)),
            ("radio.ftx1.rx1.mode", Value::Text("DIGU".into())),
        ]);
        let st = status_from("ftx1", |k| s.get(k).cloned(), Some(50.0)).unwrap();
        assert_eq!(st.freq, 14_074_000);
        assert_eq!(st.mode, "PKTUSB");
        assert_eq!(st.freq_rx, None);
        let v1 = payload(&st, "FTX-1", "abc", Some("http://127.0.0.1:54321/ftx1"));
        assert_eq!(v1["key"], "abc");
        assert_eq!(v1["cat_url"], "http://127.0.0.1:54321/ftx1");
        assert_eq!(v1["frequency"], 14_074_000);
        let v2 = payload(&st, "FTX-1", "wl2_x", Some("http://x"));
        assert!(v2.get("key").is_none() && v2.get("cat_url").is_none());
        assert_eq!(v2["power"], 50);

        // Split: TX on B, RX on A.
        let mut s2 = s.clone();
        s2.insert("radio.ftx1.split".into(), Value::Bool(true));
        let st = status_from("ftx1", |k| s2.get(k).cloned(), None).unwrap();
        assert_eq!((st.freq, st.freq_rx), (14_076_000, Some(14_074_000)));
        // No frequency yet: nothing to send.
        assert!(status_from("other", |k| s.get(k).cloned(), None).is_none());
    }

    #[test]
    fn qsy_paths() {
        let q = parse_qsy_path("/14074000/pktusb", None).unwrap();
        assert_eq!(
            q,
            Qsy {
                radio: None,
                hz: 14_074_000,
                mode: Some("DIGU".into())
            }
        );
        let q = parse_qsy_path("/ftx1/7030000/cw", None).unwrap();
        assert_eq!(q.radio.as_deref(), Some("ftx1"));
        assert_eq!(q.mode.as_deref(), Some("CW"));
        let q = parse_qsy_path("/s3cret/ftx1/7030000", Some("s3cret")).unwrap();
        assert_eq!((q.hz, q.mode), (7_030_000, None));
        assert!(parse_qsy_path("/ftx1/7030000", Some("s3cret")).is_err());
        assert!(parse_qsy_path("/a/b/7030000", None).is_err());
        assert!(parse_qsy_path("/", None).is_err());
        assert!(parse_qsy_path("/12", None).is_err());
    }

    #[test]
    fn assign_lists() {
        assert_eq!(
            parse_assign(" dl1abc, club,dl1abc "),
            vec!["dl1abc", "club"]
        );
        assert!(parse_assign("").is_empty());
    }
}
