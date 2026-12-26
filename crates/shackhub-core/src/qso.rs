// SPDX-License-Identifier: GPL-3.0-or-later
//! QSOs for Wavelog and other logging programs: from what a page and the radio say to an ADIF record,
//! the requests for both of Wavelog's APIs, and what its answers mean, or the
//! UDP datagram for a program such as N1MM Logger+. The
//! network side and the waiting list live in the binary.
//!
//! Keys of the endpoint (`radio.<endpoint>.…`), all read only:
//! - `qso.waiting`: how many QSOs are not in Wavelog yet
//! - `qso.problem`: why, or empty
//! - `qso.last`: the last QSO Wavelog took, e.g. `DL1ABC 20m SSB`

use crate::config::LogFormat;
use crate::engine::band_of;
use crate::wavelog::{api_base, is_v2, RadioStatus};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};

/// What the page sends.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NewQso {
    pub radio: String,
    pub account: String,
    /// The station location in Wavelog; 0 for another logging program.
    pub station: u32,
    pub call: String,
    pub rst_sent: String,
    pub rst_rcvd: String,
    pub name: String,
    pub grid: String,
    pub comment: String,
    /// Empty: the radio's.
    pub mode: String,
    /// How long ago it began, in seconds. (The page's clock may be wrong.)
    pub age_s: f64,
}

/// A QSO on its way to Wavelog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waiting {
    pub id: String,
    pub endpoint: String,
    pub account: String,
    /// The station location in Wavelog.
    pub station: u32,
    pub call: String,
    pub band: String,
    pub mode: String,
    /// When it began, UTC: `2026-12-26 17:50`.
    pub time: String,
    pub adif: String,
    #[serde(default)]
    pub tries: u32,
    /// Why it is still here.
    #[serde(default)]
    pub why: String,
    /// Wavelog does not want it: no more tries until someone asks for one.
    #[serde(default)]
    pub refused: bool,
}

/// ADIF mode and submode, from a radio's mode or a mode in plain words.
/// `None` where the radio can't know it (data modes).
pub fn adif_mode(mode: &str) -> Option<(&'static str, &'static str)> {
    Some(match mode.trim().to_ascii_uppercase().as_str() {
        "SSB" => ("SSB", ""),
        "USB" => ("SSB", "USB"),
        "LSB" => ("SSB", "LSB"),
        "CW" | "CWU" | "CWL" | "CWR" | "CW-R" | "CW-U" | "CW-L" => ("CW", ""),
        "AM" | "SAM" | "DSB" | "AMN" => ("AM", ""),
        "FM" | "NFM" | "FMN" | "WFM" => ("FM", ""),
        "RTTY" | "RTTYL" | "RTTYU" | "RTTYR" | "FSK" | "FSKR" => ("RTTY", ""),
        "FT8" => ("FT8", ""),
        "FT4" => ("MFSK", "FT4"),
        "JS8" => ("MFSK", "JS8"),
        "PSK31" => ("PSK", "PSK31"),
        "PSK63" => ("PSK", "PSK63"),
        "OLIVIA" => ("OLIVIA", ""),
        "SSTV" => ("SSTV", ""),
        "C4FM" => ("DIGITALVOICE", "C4FM"),
        "DMR" => ("DIGITALVOICE", "DMR"),
        "DSTAR" => ("DIGITALVOICE", "DSTAR"),
        "FREEDV" => ("DIGITALVOICE", "FREEDV"),
        _ => return None,
    })
}

/// A callsign as Wavelog takes it, in capitals.
pub fn clean_call(call: &str) -> Result<String, String> {
    let c = call.trim().to_uppercase().replace('Ø', "0");
    let ok = (3..=20).contains(&c.len())
        && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/')
        && c.bytes().any(|b| b.is_ascii_digit())
        && c.bytes().any(|b| b.is_ascii_alphabetic());
    if ok {
        Ok(c)
    } else {
        Err(format!("“{}” is not a callsign", call.trim()))
    }
}

/// The call a callbook knows: `DL1ABC` for `EA8/DL1ABC/P`.
pub fn base_call(call: &str) -> Result<String, String> {
    let c = clean_call(call)?;
    let own = |p: &&str| {
        p.bytes().any(|b| b.is_ascii_digit()) && p.bytes().any(|b| b.is_ascii_alphabetic())
    };
    let base = c.split('/').filter(own).max_by_key(|p| p.len());
    Ok(base.unwrap_or(&c).to_string())
}

/// A Maidenhead locator (4 to 8 characters), or empty.
fn clean_grid(grid: &str) -> Result<String, String> {
    let g = grid.trim().to_ascii_uppercase();
    let ok = matches!(g.len(), 0 | 4 | 6 | 8)
        && g.bytes().enumerate().all(|(i, b)| match i / 2 {
            0 => (b'A'..=b'R').contains(&b),
            2 => (b'A'..=b'X').contains(&b),
            _ => b.is_ascii_digit(),
        });
    if ok {
        Ok(g)
    } else {
        Err(format!("“{}” is not a locator", grid.trim()))
    }
}

/// Free text in one line and without what ADIF uses to mark fields.
fn plain(text: &str, max: usize) -> String {
    let t: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '<' | '>'))
        .take(max)
        .collect();
    t.trim().to_string()
}

/// Text in ASCII, as ADIF asks for: `Jörg` becomes `Joerg`.
pub(crate) fn ascii(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let base = match c {
            c if c.is_ascii() => {
                out.push(c);
                continue;
            }
            'ä' | 'æ' => "ae",
            'ö' | 'ø' | 'œ' => "oe",
            'ü' => "ue",
            'Ä' | 'Æ' => "Ae",
            'Ö' | 'Ø' | 'Œ' => "Oe",
            'Ü' => "Ue",
            'ß' => "ss",
            'à' | 'á' | 'â' | 'ã' | 'å' | 'ą' | 'ă' => "a",
            'À' | 'Á' | 'Â' | 'Ã' | 'Å' => "A",
            'ç' | 'ć' | 'č' => "c",
            'Ç' | 'Ć' | 'Č' => "C",
            'ď' | 'đ' => "d",
            'è' | 'é' | 'ê' | 'ë' | 'ę' | 'ě' => "e",
            'È' | 'É' | 'Ê' | 'Ë' => "E",
            'ì' | 'í' | 'î' | 'ï' => "i",
            'Ì' | 'Í' | 'Î' | 'Ï' => "I",
            'ł' => "l",
            'Ł' => "L",
            'ñ' | 'ń' | 'ň' => "n",
            'Ñ' => "N",
            'ò' | 'ó' | 'ô' | 'õ' | 'ő' => "o",
            'Ò' | 'Ó' | 'Ô' | 'Õ' => "O",
            'ř' => "r",
            'Ř' => "R",
            'ś' | 'š' | 'ş' => "s",
            'Ś' | 'Š' | 'Ş' => "S",
            'ť' | 'ţ' => "t",
            'ù' | 'ú' | 'û' | 'ů' | 'ű' => "u",
            'Ù' | 'Ú' | 'Û' => "U",
            'ý' | 'ÿ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            'Ź' | 'Ż' | 'Ž' => "Z",
            '‘' | '’' => "'",
            '“' | '”' | '„' => "\"",
            '–' | '—' => "-",
            _ => "?",
        };
        out.push_str(base);
    }
    out
}

/// What to send to a logging program other than Wavelog, in one datagram.
pub fn datagram(format: LogFormat, w: &Waiting) -> String {
    match format {
        LogFormat::N1mm => format!("<command:3>Log<parameters:{}>{}", w.adif.len(), w.adif),
        LogFormat::Adif => w.adif.clone(),
    }
}

/// Date (`20261226`) and time (`175010`) of a moment, UTC.
fn utc(unix: u64) -> (String, String) {
    // Days to a date, after Howard Hinnant's `civil_from_days`.
    let z = unix / 86_400 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    let s = unix % 86_400;
    (
        format!("{y:04}{m:02}{d:02}"),
        format!("{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60),
    )
}

/// Put a QSO together: what was typed, what the radio says (`mode` is its
/// own name for it) and the time `now` (seconds since 1970).
pub fn build(
    q: &NewQso,
    id: String,
    endpoint: &str,
    radio: &RadioStatus,
    mode: &str,
    now: u64,
) -> Result<Waiting, String> {
    let wavelog = q.station != 0;
    // Other programs differ in what they make of other letters.
    let plain = |text: &str, max| {
        let t = plain(text, max);
        if wavelog {
            t
        } else {
            ascii(&t)
        }
    };
    let call = clean_call(&q.call)?;
    let grid = clean_grid(&q.grid)?;
    let band = band_of(radio.freq as f64);
    let mhz = |hz: u64| format!("{}.{:06}", hz / 1_000_000, hz % 1_000_000);
    if band.is_empty() {
        return Err(format!(
            "The radio is on {} MHz, outside the amateur bands",
            mhz(radio.freq)
        ));
    }
    let chosen = q.mode.trim();
    let wanted = if chosen.is_empty() { mode } else { chosen };
    let Some((main, mut sub)) = adif_mode(wanted) else {
        return Err(if chosen.is_empty() {
            "Choose the mode, such as FT8: the radio does not say which one it is".into()
        } else {
            format!("“{chosen}” is not a mode ShackHub knows")
        });
    };
    // "SSB" was chosen: the radio still knows the sideband.
    if let ("SSB", "", Some(("SSB", side))) = (main, sub, adif_mode(mode)) {
        sub = side;
    }
    let age = if q.age_s.is_finite() {
        q.age_s.clamp(0.0, 86_400.0) as u64
    } else {
        0
    };
    let (date, on) = utc(now.saturating_sub(age));
    let (date_off, off) = utc(now);
    let mut adif = String::new();
    let mut put = |tag: &str, v: &str| {
        if !v.is_empty() {
            // Wavelog counts characters, not bytes.
            adif.push_str(&format!("<{tag}:{}>{v} ", v.chars().count()));
        }
    };
    put("CALL", &call);
    put("QSO_DATE", &date);
    put("TIME_ON", &on);
    put("QSO_DATE_OFF", &date_off);
    if wavelog {
        // Wavelog looks for the end date under this name.
        put("DATE_OFF", &date_off);
    }
    put("TIME_OFF", &off);
    put("BAND", band);
    put("FREQ", &mhz(radio.freq));
    if let Some(f) = radio.freq_rx {
        put("FREQ_RX", &mhz(f));
        put("BAND_RX", band_of(f as f64));
    }
    put("MODE", main);
    put("SUBMODE", sub);
    put("RST_SENT", &plain(&q.rst_sent, 10));
    put("RST_RCVD", &plain(&q.rst_rcvd, 10));
    if let Some(p) = radio.power {
        put("TX_PWR", &((p * 10.0).round() / 10.0).to_string());
    }
    put("NAME", &plain(&q.name, 60));
    put("GRIDSQUARE", &grid);
    put("COMMENT", &plain(&q.comment, 200));
    adif.push_str("<EOR>");
    Ok(Waiting {
        id,
        endpoint: endpoint.into(),
        account: q.account.clone(),
        station: q.station,
        call,
        band: band.into(),
        mode: if matches!(sub, "" | "USB" | "LSB") {
            main
        } else {
            sub
        }
        .into(),
        time: format!(
            "{}-{}-{} {}:{}",
            &date[..4],
            &date[4..6],
            &date[6..],
            &on[..2],
            &on[2..4]
        ),
        adif,
        tries: 0,
        why: String::new(),
        refused: false,
    })
}

/// Address and body to log a QSO with.
pub fn log_request(url: &str, token: &str, w: &Waiting) -> (String, Json) {
    let base = api_base(url);
    if is_v2(token) {
        (
            format!("{base}/api/v2/qso"),
            json!({ "station_profile_id": w.station, "import_type": "adif", "adif": w.adif }),
        )
    } else {
        (
            format!("{base}/api/qso"),
            json!({ "key": token, "station_profile_id": w.station, "type": "adif", "string": w.adif }),
        )
    }
}

/// What Wavelog did with a QSO.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// It is in the log; also if it already was, after an answer got lost.
    Logged,
    /// Trying again would not help.
    Refused(String),
    Later(String),
}

pub fn verdict(token: &str, code: u16, body: &str) -> Verdict {
    let j: Json = serde_json::from_str(body).unwrap_or_default();
    let list = |v: &Json| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| m.as_str().map(no_tags))
            .filter(|m| !m.is_empty())
            .collect()
    };
    let count = |v: &Json| v.as_u64().unwrap_or(0);
    let v2 = is_v2(token);
    if code == 201 {
        let (taken, says) = if v2 {
            let d = &j["data"];
            (
                count(&d["imported"]) + count(&d["skipped"]),
                list(&d["messages"]),
            )
        } else {
            (count(&j["adif_count"]), list(&j["messages"]))
        };
        return if taken > 0 {
            Verdict::Logged
        } else if j.is_object() {
            Verdict::Refused(or_else(says.join(" "), "Wavelog did not take the QSO"))
        } else {
            Verdict::Later("Wavelog gave an answer ShackHub does not understand".into())
        };
    }
    if code == 400 && j.is_object() {
        if v2 {
            let why = no_tags(j["error"]["message"].as_str().unwrap_or(""));
            return Verdict::Refused(or_else(why, "Wavelog refused the QSO"));
        }
        let says = list(&j["messages"]);
        // The words differ by language, but only a QSO that is already
        // there is reported in this form.
        if !says.is_empty() && says.iter().all(|m| m.starts_with("Date/Time: ")) {
            return Verdict::Logged;
        }
        return Verdict::Refused(or_else(says.join(" "), "Wavelog refused the QSO"));
    }
    Verdict::Later(problem(token, code, &j, "qso:write"))
}

/// Why Wavelog did not answer as hoped, in words.
pub fn problem(token: &str, code: u16, j: &Json, right: &str) -> String {
    let says = j["error"]["message"]
        .as_str()
        .or(j["reason"].as_str())
        .map(no_tags)
        .unwrap_or_default();
    let more = if says.is_empty() {
        String::new()
    } else {
        format!(" ({says})")
    };
    match code {
        401 if is_v2(token) => {
            format!("Wavelog does not accept the API key; is it expired?{more}")
        }
        401 => format!("Wavelog does not accept the API key or the station location{more}"),
        403 if is_v2(token) => {
            format!("The API key may not do this: it needs the {right} right{more}")
        }
        403 => format!("The API key may not do this: it needs read+write{more}"),
        404 => "There is no Wavelog API at this address".into(),
        429 => "Wavelog asks to slow down".into(),
        _ => format!("Wavelog answered with {code}{more}"),
    }
}

fn or_else(s: String, other: &str) -> String {
    if s.is_empty() {
        other.into()
    } else {
        s
    }
}

fn no_tags(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for c in s.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => {
                tag = false;
                out.push(' ');
            }
            c if !tag => out.push(c),
            _ => {}
        }
    }
    let line = out.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().take(300).collect()
}

/// Address to look a callsign up, and the body for API v1 (v2 is a GET).
/// `callbook`: also ask the callbook set up in Wavelog.
pub fn lookup_request(
    url: &str,
    token: &str,
    call: &str,
    band: &str,
    mode: &str,
    callbook: bool,
) -> (String, Option<Json>) {
    let base = api_base(url);
    if is_v2(token) {
        let mut u = format!(
            "{base}/api/v2/lookup?detail=full&callsign={}",
            call.replace('/', "%2F")
        );
        for (k, v) in [("band", band), ("mode", mode)] {
            if !v.is_empty() {
                u.push_str(&format!("&{k}={v}"));
            }
        }
        if callbook {
            u.push_str("&callbook=true");
        }
        return (u, None);
    }
    let mut b = json!({ "key": token, "callsign": call });
    if !band.is_empty() {
        b["band"] = json!(band);
    }
    if !mode.is_empty() {
        b["mode"] = json!(mode);
    }
    if callbook {
        b["callbook"] = json!("true");
    }
    (format!("{base}/api/private_lookup"), Some(b))
}

/// What Wavelog knows about a station.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Known {
    pub call: String,
    pub country: String,
    pub continent: String,
    pub name: String,
    pub grid: String,
    pub worked: bool,
    pub worked_band: bool,
    pub worked_band_mode: bool,
    pub confirmed: bool,
    pub country_confirmed: bool,
}

pub fn known(token: &str, body: &Json) -> Option<Known> {
    let d = if is_v2(token) { &body["data"] } else { body };
    let text = |v: &Json| v.as_str().unwrap_or("").trim().to_string();
    let yes = |k: &str| d[k].as_bool().unwrap_or(false);
    let call = text(&d["callsign"]);
    if call.is_empty() {
        return None;
    }
    let book = &d["callbook"];
    Some(Known {
        call,
        country: text(&d["dxcc"]),
        continent: text(&d["cont"]),
        name: or_else(text(&d["name"]), &text(&book["name"])),
        grid: or_else(text(&d["gridsquare"]), &text(&book["gridsquare"])),
        worked: yes("call_worked"),
        worked_band: yes("call_worked_band"),
        worked_band_mode: yes("call_worked_band_mode"),
        confirmed: yes("call_confirmed"),
        country_confirmed: yes("dxcc_confirmed"),
    })
}

/// A station location set up in Wavelog.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Station {
    pub id: u32,
    pub name: String,
    pub call: String,
    pub grid: String,
    pub active: bool,
}

pub fn stations_url(url: &str, token: &str) -> String {
    let base = api_base(url);
    if is_v2(token) {
        format!("{base}/api/v2/station")
    } else {
        format!("{base}/api/station_info/{token}")
    }
}

pub fn stations(token: &str, body: &Json) -> Option<Vec<Station>> {
    let v2 = is_v2(token);
    let list = if v2 { &body["data"] } else { body }.as_array()?;
    let text = |v: &Json| match v {
        Json::String(s) => s.trim().to_string(),
        Json::Number(n) => n.to_string(),
        _ => String::new(),
    };
    let key = |k: &str| {
        if v2 {
            k.to_string()
        } else {
            format!("station_{k}")
        }
    };
    Some(
        list.iter()
            .filter_map(|s| {
                Some(Station {
                    id: text(&s[key("id")]).parse().ok()?,
                    name: text(&s[if v2 { "name" } else { "station_profile_name" }]),
                    call: text(&s[key("callsign")]),
                    grid: text(&s[key("gridsquare")]),
                    active: s[key("active")].as_bool() == Some(true)
                        || text(&s[key("active")]) == "1",
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_798_307_410; // 2026-12-26 17:50:10 UTC

    fn typed() -> NewQso {
        NewQso {
            radio: "rig".into(),
            account: "me".into(),
            station: 3,
            call: " dl1abc/p ".into(),
            rst_sent: "59".into(),
            rst_rcvd: "57".into(),
            name: "Jörg".into(),
            grid: "jn58td".into(),
            comment: "nice <EOR> signal\n".into(),
            age_s: 70.0,
            ..Default::default()
        }
    }
    fn on(hz: u64) -> RadioStatus {
        RadioStatus {
            freq: hz,
            power: Some(50.04),
            ..Default::default()
        }
    }

    #[test]
    fn a_qso_becomes_adif() {
        let w = build(&typed(), "1".into(), "wl", &on(14_205_000), "USB", NOW).unwrap();
        assert_eq!(
            w.adif,
            "<CALL:8>DL1ABC/P <QSO_DATE:8>20261226 <TIME_ON:6>174900 \
             <QSO_DATE_OFF:8>20261226 <DATE_OFF:8>20261226 <TIME_OFF:6>175010 \
             <BAND:3>20m <FREQ:9>14.205000 <MODE:3>SSB <SUBMODE:3>USB \
             <RST_SENT:2>59 <RST_RCVD:2>57 <TX_PWR:2>50 <NAME:4>Jörg \
             <GRIDSQUARE:6>JN58TD <COMMENT:15>nice EOR signal <EOR>"
        );
        assert_eq!((w.band.as_str(), w.mode.as_str()), ("20m", "SSB"));
        assert_eq!(w.time, "2026-12-26 17:49");
    }

    #[test]
    fn for_other_logging_programs() {
        let q = NewQso {
            station: 0,
            comment: "Grüße, 73 €".into(),
            ..typed()
        };
        let w = build(&q, "1".into(), "n1mm", &on(14_205_000), "USB", NOW).unwrap();
        assert!(w.adif.contains("<NAME:5>Joerg "), "{}", w.adif);
        assert!(w.adif.contains("<COMMENT:13>Gruesse, 73 ? "));
        assert!(!w.adif.contains("<DATE_OFF"));
        assert_eq!(datagram(LogFormat::Adif, &w), w.adif);
        let n1mm = datagram(LogFormat::N1mm, &w);
        let len = w.adif.len();
        assert_eq!(n1mm, format!("<command:3>Log<parameters:{len}>{}", w.adif));
    }

    #[test]
    fn calls_for_the_callbook() {
        for c in ["dl1abc", "DL1ABC/P", "EA8/DL1ABC", "EA8/DL1ABC/QRP"] {
            assert_eq!(base_call(c).unwrap(), "DL1ABC");
        }
        assert!(base_call("?").is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(utc(0), ("19700101".into(), "000000".into()));
        assert_eq!(utc(951_782_400).0, "20000229");
        assert_eq!(utc(1_798_761_599), ("20261231".into(), "235959".into()));
        assert_eq!(utc(1_798_761_600).0, "20270101");
    }

    #[test]
    fn modes_and_what_is_refused() {
        let make = |q: &NewQso, hz, mode| build(q, "1".into(), "wl", &on(hz), mode, NOW);
        // A data mode has to be named.
        assert!(make(&typed(), 14_074_000, "DIGU").is_err());
        let ft4 = NewQso {
            mode: "FT4".into(),
            ..typed()
        };
        let w = make(&ft4, 14_080_000, "DIGU").unwrap();
        assert!(w.adif.contains("<MODE:4>MFSK <SUBMODE:3>FT4"));
        assert_eq!(w.mode, "FT4");
        let ssb = NewQso {
            mode: "SSB".into(),
            ..typed()
        };
        let w = make(&ssb, 7_100_000, "LSB").unwrap();
        assert!(w.adif.contains("<SUBMODE:3>LSB"));
        assert!(make(&typed(), 13_000_000, "USB").is_err());
        for (call, grid) in [("DL", ""), ("HELLO", ""), ("DL1<A", ""), ("DL1ABC", "XX99")] {
            let q = NewQso {
                call: call.into(),
                grid: grid.into(),
                ..typed()
            };
            assert!(make(&q, 14_205_000, "USB").is_err(), "{call} {grid}");
        }
        // Split: heard on another frequency.
        let split = RadioStatus {
            freq_rx: Some(14_195_000),
            ..on(14_200_000)
        };
        let w = build(&typed(), "1".into(), "wl", &split, "USB", NOW).unwrap();
        assert!(w
            .adif
            .contains("<FREQ:9>14.200000 <FREQ_RX:9>14.195000 <BAND_RX:3>20m"));
    }

    #[test]
    fn answers_of_api_v1() {
        let v = |code, body| verdict("abc", code, body);
        assert_eq!(
            v(
                201,
                r#"{"status":"created","adif_count":1,"adif_errors":0,"messages":[""]}"#
            ),
            Verdict::Logged
        );
        // Sent twice, because the first answer got lost.
        assert_eq!(
            v(
                400,
                r#"{"status":"abort","messages":["","Date/Time: 2026-12-26 17:49:00 Callsign: DL1ABC Band: 20m Duplikat für DK1XX<br>"]}"#
            ),
            Verdict::Logged
        );
        assert_eq!(
            v(
                400,
                r#"{"status":"abort","messages":["","QSO on x: invalid CALL.<br>"]}"#
            ),
            Verdict::Refused("QSO on x: invalid CALL.".into())
        );
        for (code, body) in [
            (401, r#"{"status":"failed","reason":"wrong api key"}"#),
            (500, "<html>"),
            (400, "Bad Request from a proxy"),
            (201, "<html>"),
            // Redirected to a page, or an answer from something else.
            (200, "<html>"),
        ] {
            assert!(matches!(v(code, body), Verdict::Later(_)), "{code} {body}");
        }
    }

    #[test]
    fn answers_of_api_v2() {
        let v = |code, body: &str| verdict("wl2_x", code, body);
        let data = |i, s| {
            format!(r#"{{"data":{{"parsed":1,"imported":{i},"skipped":{s},"messages":[]}}}}"#)
        };
        assert_eq!(v(201, &data(1, 0)), Verdict::Logged);
        assert_eq!(v(201, &data(0, 1)), Verdict::Logged);
        assert!(matches!(v(201, &data(0, 0)), Verdict::Refused(_)));
        assert_eq!(
            v(
                400,
                r#"{"error":{"code":"validation_error","message":"Band 'x' unknown"}}"#
            ),
            Verdict::Refused("Band 'x' unknown".into())
        );
        let Verdict::Later(why) = v(
            403,
            r#"{"error":{"code":"forbidden","message":"Missing scope"}}"#,
        ) else {
            panic!()
        };
        assert!(why.contains("qso:write") && why.contains("Missing scope"));
    }

    #[test]
    fn requests() {
        let w = build(&typed(), "1".into(), "wl", &on(14_205_000), "USB", NOW).unwrap();
        let (u, b) = log_request("https://x.org/", "k", &w);
        assert_eq!(u, "https://x.org/index.php/api/qso");
        assert_eq!(
            (&b["key"], &b["station_profile_id"]),
            (&json!("k"), &json!(3))
        );
        let (u, b) = log_request("https://x.org", "wl2_k", &w);
        assert_eq!(u, "https://x.org/index.php/api/v2/qso");
        assert!(b.get("key").is_none());
        let (u, b) = lookup_request("https://x.org", "wl2_k", "DL1ABC/P", "20m", "SSB", true);
        assert_eq!(u, "https://x.org/index.php/api/v2/lookup?detail=full&callsign=DL1ABC%2FP&band=20m&mode=SSB&callbook=true");
        assert!(b.is_none());
        // API v1 takes any value of `callbook` for yes.
        let (_, b) = lookup_request("https://x.org", "k", "DL1ABC", "", "", false);
        assert_eq!(b, Some(json!({ "key": "k", "callsign": "DL1ABC" })));
    }

    #[test]
    fn stations_and_lookups() {
        let v1 = json!([{ "station_id": "4", "station_profile_name": "Home", "station_callsign": "DK1XX",
            "station_gridsquare": "JN58", "station_active": "1" }]);
        let v2 = json!({ "data": [{ "id": 4, "name": "Home", "callsign": "DK1XX", "gridsquare": "JN58", "active": true }] });
        let home = Station {
            id: 4,
            name: "Home".into(),
            call: "DK1XX".into(),
            grid: "JN58".into(),
            active: true,
        };
        assert_eq!(stations("k", &v1), Some(vec![home.clone()]));
        assert_eq!(stations("wl2_k", &v2), Some(vec![home]));
        assert_eq!(stations("k", &json!({ "status": "failed" })), None);

        let d = json!({ "callsign": "DL1ABC", "dxcc": "GERMANY", "cont": "EU", "name": null, "gridsquare": "",
            "call_worked": true, "callbook": { "name": "Max", "gridsquare": "JO62" } });
        let k = known("k", &d).unwrap();
        assert_eq!((k.name.as_str(), k.grid.as_str()), ("Max", "JO62"));
        assert!(k.worked && !k.worked_band);
        assert_eq!(known("wl2_k", &json!({ "data": d })), Some(k));
        // No country found.
        let none = json!({ "callsign": "X1X", "dxcc": false });
        assert_eq!(known("k", &none).unwrap().country, "");
        assert_eq!(known("k", &json!({ "error": "x" })), None);
    }
}
