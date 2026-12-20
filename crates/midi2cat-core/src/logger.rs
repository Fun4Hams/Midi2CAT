// SPDX-License-Identifier: GPL-3.0-or-later
//! Contest and station loggers that broadcast N1MM+-style XML over UDP
//! (N1MM Logger+, DXLog.net and others that copy the format).
//!
//! State keys (under `radio.<name>.`):
//! - `radio1.freq`, `radio1.tx_freq` (Hz), `radio1.mode`, `radio1.running`,
//!   `radio1.transmitting`, `radio1.split`, `radio1.antenna`, `radio1.op`
//!   from `<RadioInfo>`; `radio2.*` for the second radio (SO2R / SO2V);
//!   `active_radio`, `focus_radio`.
//! - `last.call`, `last.band`, `last.mode`, `last.grid`, `last.prefix`,
//!   `last.continent`, `last.bearing`, `last.run` from a logged QSO
//!   (`<contactinfo>`); `qsos` counts them since the start.
//! - `entry.call`, `entry.grid`, `entry.prefix`, `entry.bearing` from
//!   `<lookupinfo>` (the call being entered).
//! - `rotor.az` (where the logger wants the antenna, `<N1MMRotor>`),
//!   `rotor.name`, `rotor.stop`.

use crate::state::Value;

/// The root element and the text of each child element (one level, flat;
/// nested children are flattened by their own names).
pub fn parse_xml(text: &str) -> Option<(String, Vec<(String, String)>)> {
    let mut rest = text.trim_start_matches('\u{feff}').trim();
    // Skip `<?xml …?>` and comments.
    while rest.starts_with("<?") || rest.starts_with("<!--") {
        let end = if rest.starts_with("<?") { "?>" } else { "-->" };
        rest = rest[rest.find(end)? + end.len()..].trim_start();
    }
    let root_end = rest.find('>')?;
    let root = rest
        .get(1..root_end)?
        .split_whitespace()
        .next()?
        .trim_end_matches('/')
        .to_string();
    let mut out = Vec::new();
    let mut s = &rest[root_end + 1..];
    while let Some(open) = s.find('<') {
        s = &s[open + 1..];
        if s.starts_with('/') || s.starts_with('?') || s.starts_with('!') {
            continue;
        }
        let close = s.find('>')?;
        let tag_full = &s[..close];
        if tag_full.ends_with('/') {
            // `<tag/>`: empty.
            let tag = tag_full.trim_end_matches('/').split_whitespace().next()?;
            out.push((tag.to_string(), String::new()));
            s = &s[close + 1..];
            continue;
        }
        let tag = tag_full.split_whitespace().next()?.to_string();
        let body = &s[close + 1..];
        // A leaf: text up to its closing tag without another element.
        let end_tag = format!("</{tag}>");
        match (body.find(&end_tag), body.find('<')) {
            (Some(e), Some(lt)) if lt == e => {
                out.push((tag, unescape(body[..e].trim())));
                s = &body[e + end_tag.len()..];
            }
            _ => {
                // A parent: record it (for e.g. `<stop>`), go inside.
                out.push((tag, String::new()));
                s = body;
            }
        }
    }
    Some((root, out))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Maidenhead locator (4, 6 or 8 characters) → (latitude, longitude) of
/// the square's centre, in degrees.
pub fn locator_to_latlon(loc: &str) -> Option<(f64, f64)> {
    let c: Vec<char> = loc.trim().to_ascii_uppercase().chars().collect();
    if c.len() < 4 || !c.len().is_multiple_of(2) || c.len() > 8 {
        return None;
    }
    let letter =
        |ch: char, max: char| (('A'..=max).contains(&ch)).then(|| (ch as u8 - b'A') as f64);
    let digit = |ch: char| ch.to_digit(10).map(f64::from);
    let mut lon = letter(c[0], 'R')? * 20.0 - 180.0;
    let mut lat = letter(c[1], 'R')? * 10.0 - 90.0;
    lon += digit(c[2])? * 2.0;
    lat += digit(c[3])?;
    let (mut w, mut h) = (2.0, 1.0);
    if c.len() >= 6 {
        w /= 24.0;
        h /= 24.0;
        lon += letter(c[4], 'X')? * w;
        lat += letter(c[5], 'X')? * h;
    }
    if c.len() == 8 {
        w /= 10.0;
        h /= 10.0;
        lon += digit(c[6])? * w;
        lat += digit(c[7])? * h;
    }
    Some((lat + h / 2.0, lon + w / 2.0))
}

/// Great-circle bearing in degrees (0..360) from one locator to another.
pub fn bearing(from: &str, to: &str) -> Option<f64> {
    let (la1, lo1) = locator_to_latlon(from)?;
    let (la2, lo2) = locator_to_latlon(to)?;
    let (la1, la2, dlo) = (la1.to_radians(), la2.to_radians(), (lo2 - lo1).to_radians());
    let y = dlo.sin() * la2.cos();
    let x = la1.cos() * la2.sin() - la1.sin() * la2.cos() * dlo.cos();
    let b = y.atan2(x).to_degrees();
    Some((b + 360.0) % 360.0)
}

fn truthy(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes")
}

/// State from one UDP datagram. `my_locator` gives bearings to the other
/// station's grid square.
pub fn decode(text: &str, my_locator: Option<&str>) -> Vec<(String, Value)> {
    let Some((root, fields)) = parse_xml(text) else {
        return Vec::new();
    };
    let get = |name: &str| {
        fields
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    let num = |name: &str| get(name).and_then(|v| v.trim().parse::<f64>().ok());
    let text_of = |name: &str| get(name).map(|v| Value::Text(v.to_string()));
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut put = |k: String, v: Option<Value>| {
        if let Some(v) = v {
            out.push((k, v));
        }
    };
    match root.to_ascii_lowercase().as_str() {
        "radioinfo" => {
            let n = num("RadioNr").unwrap_or(1.0) as i64;
            let p = format!("radio{n}");
            // N1MM sends frequencies in tens of Hz.
            put(
                format!("{p}.freq"),
                num("Freq").map(|f| Value::Number(f * 10.0)),
            );
            put(
                format!("{p}.tx_freq"),
                num("TXFreq").map(|f| Value::Number(f * 10.0)),
            );
            put(format!("{p}.mode"), text_of("Mode"));
            put(format!("{p}.op"), text_of("OpCall"));
            put(format!("{p}.antenna"), num("Antenna").map(Value::Number));
            for (tag, key) in [
                ("IsRunning", "running"),
                ("IsTransmitting", "transmitting"),
                ("IsSplit", "split"),
            ] {
                put(
                    format!("{p}.{key}"),
                    get(tag).map(|v| Value::Bool(truthy(v))),
                );
            }
            put(
                "active_radio".into(),
                num("ActiveRadioNr").map(Value::Number),
            );
            put("focus_radio".into(), num("FocusRadioNr").map(Value::Number));
        }
        "contactinfo" | "contactreplace" => {
            let grid = get("gridsquare").unwrap_or("").trim().to_string();
            put("last.call".into(), text_of("call"));
            put("last.band".into(), get("band").map(band_name));
            put("last.mode".into(), text_of("mode"));
            // A new QSO without a locator clears the old one; an edit that
            // leaves the field out keeps it.
            if root.eq_ignore_ascii_case("contactinfo") || get("gridsquare").is_some() {
                put("last.grid".into(), Some(Value::Text(grid.clone())));
            }
            put("last.prefix".into(), text_of("countryprefix"));
            put("last.continent".into(), text_of("continent"));
            put(
                "last.run".into(),
                get("IsRunQSO").map(|v| Value::Bool(truthy(v))),
            );
            if let Some(b) = my_locator.and_then(|m| bearing(m, &grid)) {
                put("last.bearing".into(), Some(Value::Number(b.round())));
            }
        }
        "lookupinfo" => {
            let grid = get("gridsquare").unwrap_or("").trim().to_string();
            put("entry.call".into(), text_of("call"));
            put("entry.grid".into(), Some(Value::Text(grid.clone())));
            put("entry.prefix".into(), text_of("countryprefix"));
            if let Some(b) = my_locator.and_then(|m| bearing(m, &grid)) {
                put("entry.bearing".into(), Some(Value::Number(b.round())));
            }
        }
        "n1mmrotor" => {
            put("rotor.name".into(), text_of("rotor"));
            if get("stop").is_some() {
                put("rotor.stop".into(), Some(Value::Bool(true)));
            } else if let Some(az) = num("goazi") {
                // `offset` is the antenna's mounting offset, added by N1MM's
                // own rotor program; the target heading is goazi.
                let az = if (0.0..360.0).contains(&az) {
                    az
                } else {
                    az.rem_euclid(360.0)
                };
                put(
                    "rotor.az".into(),
                    Some(Value::Number((az * 10.0).round() / 10.0)),
                );
                put("rotor.stop".into(), Some(Value::Bool(false)));
            }
        }
        _ => {}
    }
    out
}

/// N1MM gives the band in MHz (`3.5`, `14`); name it like the radios do.
fn band_name(v: &str) -> Value {
    let name = match v.trim() {
        "1.8" => "160m",
        "3.5" => "80m",
        "5" | "5.3" => "60m",
        "7" => "40m",
        "10" => "30m",
        "14" => "20m",
        "18" => "17m",
        "21" => "15m",
        "24" => "12m",
        "28" => "10m",
        "50" => "6m",
        "70" => "4m",
        "144" => "2m",
        "420" | "432" => "70cm",
        "1240" | "1296" => "23cm",
        other => other,
    };
    Value::Text(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RADIO: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<RadioInfo>
  <app>N1MM</app>
  <StationName>SHACK</StationName>
  <RadioNr>1</RadioNr>
  <Freq>1402500</Freq>
  <TXFreq>1402500</TXFreq>
  <Mode>CW</Mode>
  <OpCall>DL1ABC</OpCall>
  <IsRunning>True</IsRunning>
  <FocusEntry>0</FocusEntry>
  <Antenna>2</Antenna>
  <Rotors></Rotors>
  <FocusRadioNr>1</FocusRadioNr>
  <IsStereo>False</IsStereo>
  <IsSplit>False</IsSplit>
  <ActiveRadioNr>1</ActiveRadioNr>
  <IsTransmitting>False</IsTransmitting>
</RadioInfo>"#;

    fn has(v: &[(String, Value)], k: &str, want: Value) -> bool {
        v.iter().any(|(key, val)| key == k && *val == want)
    }

    #[test]
    fn reads_radio_info() {
        let s = decode(RADIO, None);
        assert!(has(&s, "radio1.freq", Value::Number(14_025_000.0)));
        assert!(has(&s, "radio1.mode", Value::Text("CW".into())));
        assert!(has(&s, "radio1.running", Value::Bool(true)));
        assert!(has(&s, "radio1.antenna", Value::Number(2.0)));
        assert!(has(&s, "active_radio", Value::Number(1.0)));
    }

    #[test]
    fn reads_a_logged_qso_with_bearing() {
        let x = "<?xml version=\"1.0\"?><contactinfo><app>N1MM</app><band>14</band><mode>CW</mode><call>W1AW</call><countryprefix>K</countryprefix><continent>NA</continent><gridsquare>FN31</gridsquare><IsRunQSO>True</IsRunQSO></contactinfo>";
        let s = decode(x, Some("JN58"));
        assert!(has(&s, "last.call", Value::Text("W1AW".into())));
        assert!(has(&s, "last.band", Value::Text("20m".into())));
        // From Munich to Connecticut: about 295°.
        let b = s
            .iter()
            .find(|(k, _)| k == "last.bearing")
            .unwrap()
            .1
            .as_f64()
            .unwrap();
        assert!((290.0..300.0).contains(&b), "{b}");
        // Without a grid square: no bearing.
        let s = decode(
            "<contactinfo><call>X</call><gridsquare></gridsquare></contactinfo>",
            Some("JN58"),
        );
        assert!(!s.iter().any(|(k, _)| k == "last.bearing"));
    }

    #[test]
    fn reads_rotor_commands() {
        let s = decode("<N1MMRotor><rotor>Beam</rotor><goazi>123.4</goazi><offset>0.0</offset><bidirectional>0</bidirectional><freqband>14</freqband></N1MMRotor>", None);
        assert!(has(&s, "rotor.az", Value::Number(123.4)));
        assert!(has(&s, "rotor.name", Value::Text("Beam".into())));
        let s = decode(
            "<N1MMRotor><stop><rotor>Beam</rotor><freqband>14</freqband></stop></N1MMRotor>",
            None,
        );
        assert!(has(&s, "rotor.stop", Value::Bool(true)));
    }

    #[test]
    fn locators() {
        let (lat, lon) = locator_to_latlon("JN58td").unwrap();
        assert!(
            (lat - 48.15).abs() < 0.05 && (lon - 11.625).abs() < 0.05,
            "{lat} {lon}"
        );
        assert!(locator_to_latlon("ZZ00").is_none());
        assert!(locator_to_latlon("JN5").is_none());
        // Due east along the equator.
        let b = bearing("JJ00", "JJ10").unwrap();
        assert!((b - 90.0).abs() < 1.0, "{b}");
    }

    #[test]
    fn an_edit_keeps_fields_it_leaves_out() {
        let v = decode(
            "<contactreplace><call>W1AW</call><band>14</band></contactreplace>",
            Some("JN58td"),
        );
        assert!(!v.iter().any(|(k, _)| k == "last.grid"));
        let v = decode("<contactinfo><call>W1AW</call></contactinfo>", None);
        assert!(v.iter().any(|(k, _)| k == "last.grid"));
    }
}
