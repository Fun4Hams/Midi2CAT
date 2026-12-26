// SPDX-License-Identifier: GPL-3.0-or-later
//! An antenna switch that is told over MQTT or HTTP (`kind: antenna_switch`):
//! any number of radio ports and antennas. The profile says what to send and
//! where the switch reports; this module fills in the templates, reads the
//! reports and keeps an antenna from going to two radios.

/// Put port, antenna and its name into a topic, path or payload.
/// Antenna 0 is "none", its name is `off`.
pub fn fill(template: &str, port: usize, antenna: usize, names: &[String], url: bool) -> String {
    let name = match antenna.checked_sub(1) {
        Some(i) => names.get(i).map_or("", String::as_str),
        None => "off",
    };
    let name = if url { encode(name) } else { name.to_string() };
    // The name last: whatever is in it is not a placeholder.
    template
        .replace("{port}", &port.to_string())
        .replace("{antenna}", &antenna.to_string())
        .replace("{name}", &name)
}

pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The antenna in a report: a number, a name, or nothing (0). `json` points
/// into a JSON document. `None`: not understood.
pub fn read(text: &str, json: Option<&str>, port: usize, names: &[String]) -> Option<usize> {
    let doc = serde_json::from_str::<serde_json::Value>(text.trim()).ok();
    let found = match json {
        Some(pointer) => doc?.pointer(&fill(pointer, port, 0, names, false))?.clone(),
        None => doc.unwrap_or_else(|| text.trim().into()),
    };
    let word = match found {
        serde_json::Value::Null | serde_json::Value::Bool(false) => return Some(0),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => s.trim().to_string(),
        _ => return None,
    };
    if let Some(i) = names.iter().position(|n| n.eq_ignore_ascii_case(&word)) {
        return Some(i + 1);
    }
    if ["", "off", "none"].contains(&word.to_ascii_lowercase().as_str()) {
        return Some(0);
    }
    let n = word.parse::<f64>().ok()?;
    (n.fract() == 0.0 && (0.0..=names.len() as f64).contains(&n)).then_some(n as usize)
}

/// `port.<n>.ant` of a switch with `count` ports: the port, from 1.
pub fn port_of(suffix: &str, count: usize) -> Option<usize> {
    let n = suffix.strip_prefix("port.")?.strip_suffix(".ant")?;
    n.parse().ok().filter(|n| (1..=count).contains(n))
}

/// What is connected to each port, as reported or as last asked for.
#[derive(Debug)]
pub struct Ports {
    now: Vec<Option<usize>>,
    /// Several radios may use one antenna.
    shared: bool,
}

impl Ports {
    pub fn new(count: usize, shared: bool) -> Self {
        Ports {
            now: vec![None; count],
            shared,
        }
    }

    pub fn set(&mut self, port: usize, antenna: Option<usize>) {
        if let Some(p) = self.now.get_mut(port - 1) {
            *p = antenna;
        }
    }

    pub fn get(&self, port: usize) -> Option<usize> {
        self.now.get(port - 1).copied().flatten()
    }

    /// The port that already has this antenna.
    pub fn taken(&self, port: usize, antenna: usize) -> Option<usize> {
        if self.shared || antenna == 0 {
            return None;
        }
        let same = |(i, a): (usize, &Option<usize>)| {
            (i + 1 != port && *a == Some(antenna)).then_some(i + 1)
        };
        self.now.iter().enumerate().find_map(same)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Vec<String> {
        ["Beam", "Long wire", "Off-center"]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn templates() {
        let n = names();
        assert_eq!(fill("sw/{port}/set", 2, 1, &n, false), "sw/2/set");
        assert_eq!(fill("{antenna} {name}", 2, 2, &n, false), "2 Long wire");
        assert_eq!(fill("?a={name}", 1, 2, &n, true), "?a=Long%20wire");
        assert_eq!(fill("{name}={antenna}", 1, 0, &n, false), "off=0");
    }

    #[test]
    fn reports() {
        let n = names();
        let r = |t, j| read(t, j, 2, &n);
        assert_eq!(r("2", None), Some(2));
        assert_eq!(r(" \"3\" ", None), Some(3));
        assert_eq!(r("long WIRE", None), Some(2));
        assert_eq!(r("off", None), Some(0));
        assert_eq!(r("", None), Some(0));
        assert_eq!(r("4", None), None);
        assert_eq!(r("1.5", None), None);
        assert_eq!(
            r("{\"ports\":{\"1\":3,\"2\":1}}", Some("/ports/{port}")),
            Some(1)
        );
        assert_eq!(r("{\"ant\":null}", Some("/ant")), Some(0));
        assert_eq!(r("{\"ant\":1}", Some("/other")), None);
        assert_eq!(r("{\"ant\":1}", None), None);
    }

    #[test]
    fn one_radio_per_antenna() {
        assert_eq!(port_of("port.4.ant", 4), Some(4));
        assert_eq!(port_of("port.5.ant", 4), None);
        assert_eq!(port_of("port.0.ant", 4), None);
        assert_eq!(port_of("port.1.at", 4), None);
        let mut p = Ports::new(4, false);
        p.set(1, Some(2));
        assert_eq!(p.taken(3, 2), Some(1));
        assert_eq!(p.taken(1, 2), None);
        assert_eq!(p.taken(3, 0), None);
        p.set(1, Some(0));
        assert_eq!(p.taken(3, 2), None);
        let mut p = Ports::new(2, true);
        p.set(1, Some(2));
        assert_eq!(p.taken(2, 2), None);
    }
}
