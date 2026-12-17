// SPDX-License-Identifier: GPL-3.0-or-later
//! Command templates: map a state key to a text command and back, for
//! commands that Midi2CAT does not know, or that a radio implements in its
//! own way. Used for the built-in extra TCI commands and for the `commands:`
//! of an endpoint in the profile.
//!
//! ```yaml
//! commands:
//!   - key: "rx{rx}.apf"                          # radio.<endpoint>.rx1.apf …
//!     command: "rx_apf_enable:{rx},{value:bool}"  # sent, and parsed when received
//!   - key: "rx{rx}.nr_level"
//!     set: "rx_nr_enable_ex:{rx},true,{value:int}"
//!     update: "rx_nr_enable_ex:{rx},{_},{value:int}"
//!   - key: "apf"                                  # Kenwood/ZZ CAT
//!     set: "ZZAP{value:0}"
//!     update: "ZZAP{value:bool}"
//!     query: "ZZAP"
//! ```
//!
//! Placeholders:
//! - `{rx}`: receiver; 1-based in the key (`rx1`), 0-based in the command.
//! - `{vfo}`: VFO/channel; `a`/`b` in the key, `0`/`1` in the command.
//! - `{value}` with an optional format: `bool` (true/false), `01` (1/0),
//!   `on` (ON/OFF), `int`, `000` (zero-padded integer, as many digits as
//!   zeros), `0.0`/`0.00` (decimals), `lower`, `upper`, `db` (volume 0..1
//!   as dB, like TCI volumes). In received commands the same format tells
//!   how to read the value; without one, `true`/`false` become switches,
//!   numbers numbers, anything else text.
//! - `{_}`: any single argument in a received command (ignored).
//!
//! Commands are compared without the trailing `;`, ignoring case.

use crate::state::Value;
use regex::Regex;
use serde::{Deserialize, Serialize};

/// One user-defined command, as written in the profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    /// State key below `radio.<endpoint>.`, with `{rx}`/`{vfo}`.
    pub key: String,
    /// Shortcut for the same text in `set` and `update`.
    #[serde(default)]
    pub command: Option<String>,
    /// What to send when the key is set.
    #[serde(default)]
    pub set: Option<String>,
    /// What the radio sends when the value changes.
    #[serde(default)]
    pub update: Option<String>,
    /// What to send to ask for the value (polled CAT only).
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fmt {
    Auto,
    Bool,
    ZeroOne,
    OnOff,
    Int,
    Pad(usize),
    Dec(usize),
    Lower,
    Upper,
    Db,
}

impl Fmt {
    fn parse(spec: &str) -> Result<Self, String> {
        Ok(match spec {
            "" => Fmt::Auto,
            "bool" => Fmt::Bool,
            "01" => Fmt::ZeroOne,
            "on" => Fmt::OnOff,
            "int" => Fmt::Int,
            "lower" => Fmt::Lower,
            "upper" => Fmt::Upper,
            "db" => Fmt::Db,
            s if !s.is_empty() && s.chars().all(|c| c == '0') => Fmt::Pad(s.len()),
            s if s.starts_with("0.") && s[2..].chars().all(|c| c == '0') => Fmt::Dec(s.len() - 2),
            s => return Err(format!("unknown value format '{s}'")),
        })
    }

    fn render(self, v: &Value) -> Option<String> {
        let num = || v.as_f64();
        Some(match self {
            Fmt::Auto => match v {
                Value::Bool(b) => b.to_string(),
                Value::Number(n) if n.fract() == 0.0 => format!("{}", *n as i64),
                Value::Number(n) => n.to_string(),
                Value::Text(t) => t.clone(),
            },
            Fmt::Bool => v.as_bool().to_string(),
            Fmt::ZeroOne => (if v.as_bool() { "1" } else { "0" }).into(),
            Fmt::OnOff => (if v.as_bool() { "ON" } else { "OFF" }).into(),
            Fmt::Int => format!("{}", num()?.round() as i64),
            Fmt::Pad(w) => {
                let n = num()?.round() as i64;
                if n < 0 {
                    format!("-{:0w$}", -n, w = w.saturating_sub(1))
                } else {
                    format!("{n:0w$}")
                }
            }
            Fmt::Dec(d) => format!("{:.d$}", num()?),
            Fmt::Lower => v.to_string().to_lowercase(),
            Fmt::Upper => v.to_string().to_uppercase(),
            Fmt::Db => format!("{:.1}", crate::tci::amp_to_db(num()?)),
        })
    }

    fn read(self, s: &str) -> Option<Value> {
        let s = s.trim();
        let truthy =
            |s: &str| matches!(s.to_ascii_lowercase().as_str(), "true" | "1" | "on" | "yes");
        Some(match self {
            Fmt::Auto => {
                if s.eq_ignore_ascii_case("true") {
                    Value::Bool(true)
                } else if s.eq_ignore_ascii_case("false") {
                    Value::Bool(false)
                } else if let Ok(n) = s.parse::<f64>() {
                    Value::Number(n)
                } else {
                    Value::Text(s.to_string())
                }
            }
            Fmt::Bool | Fmt::ZeroOne | Fmt::OnOff => Value::Bool(truthy(s)),
            Fmt::Int | Fmt::Pad(_) | Fmt::Dec(_) => Value::Number(s.parse().ok()?),
            Fmt::Lower => Value::Text(s.to_lowercase()),
            Fmt::Upper => Value::Text(s.to_uppercase()),
            Fmt::Db => Value::Number(crate::tci::db_to_amp(s.parse().ok()?)),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Part {
    Lit(String),
    Rx,
    Vfo,
    Value(Fmt),
    Any,
}

fn parse_template(t: &str) -> Result<Vec<Part>, String> {
    let t = t.trim().trim_end_matches(';');
    let mut parts = Vec::new();
    let mut rest = t;
    while let Some(start) = rest.find('{') {
        if start > 0 {
            parts.push(Part::Lit(rest[..start].to_string()));
        }
        let end = rest[start..]
            .find('}')
            .ok_or_else(|| format!("'{t}': missing '}}'"))?
            + start;
        let inner = &rest[start + 1..end];
        let (name, fmt) = inner.split_once(':').unwrap_or((inner, ""));
        parts.push(match name {
            "rx" => Part::Rx,
            "vfo" => Part::Vfo,
            "_" => Part::Any,
            "value" => Part::Value(Fmt::parse(fmt)?),
            other => return Err(format!("'{t}': unknown placeholder {{{other}}}")),
        });
        rest = &rest[end + 1..];
    }
    if !rest.is_empty() {
        parts.push(Part::Lit(rest.to_string()));
    }
    Ok(parts)
}

/// A template turned into a regular expression, with the order of its
/// captures.
#[derive(Debug, Clone)]
struct Matcher {
    re: Regex,
    vars: Vec<Part>,
}

impl Matcher {
    fn new(parts: &[Part], key: bool) -> Result<Self, String> {
        let mut re = String::from("(?i)^");
        let mut vars = Vec::new();
        for p in parts {
            match p {
                Part::Lit(l) => re.push_str(&regex::escape(l)),
                Part::Rx => {
                    re.push_str(r"(\d+)");
                    vars.push(p.clone());
                }
                Part::Vfo => {
                    re.push_str(if key { "([ab])" } else { r"(\d+)" });
                    vars.push(p.clone());
                }
                Part::Value(_) => {
                    // In a key there is no value; in a command, anything up
                    // to the next separator (or the end).
                    re.push_str(r"([^,;]*)");
                    vars.push(p.clone());
                }
                Part::Any => re.push_str(r"[^,;]*"),
            }
        }
        re.push('$');
        Ok(Self {
            re: Regex::new(&re).map_err(|e| e.to_string())?,
            vars,
        })
    }
}

/// Receiver and VFO found in a key or a command (0-based).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Where {
    rx: Option<u32>,
    vfo: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Command {
    key_parts: Vec<Part>,
    key: Matcher,
    set: Option<Vec<Part>>,
    update: Option<Matcher>,
    query: Option<String>,
}

impl Command {
    pub fn compile(spec: &CommandSpec) -> Result<Self, String> {
        let key_parts = parse_template(&spec.key)?;
        if key_parts
            .iter()
            .any(|p| matches!(p, Part::Value(_) | Part::Any))
        {
            return Err(format!(
                "key '{}': only {{rx}} and {{vfo}} are allowed",
                spec.key
            ));
        }
        let set = spec.set.as_ref().or(spec.command.as_ref());
        let update = spec.update.as_ref().or(spec.command.as_ref());
        if set.is_none() && update.is_none() {
            return Err(format!("key '{}': needs command, set or update", spec.key));
        }
        let set = set.map(|s| parse_template(s)).transpose()?;
        let update = match update {
            Some(u) => {
                let parts = parse_template(u)?;
                if !parts.iter().any(|p| matches!(p, Part::Value(_))) {
                    return Err(format!("update '{u}': needs {{value}}"));
                }
                Some(Matcher::new(&parts, false)?)
            }
            None => None,
        };
        Ok(Self {
            key: Matcher::new(&key_parts, true)?,
            key_parts,
            set,
            update,
            query: spec.query.clone(),
        })
    }

    /// Commands to poll (CAT): the query with `{rx}`/`{vfo}` not supported.
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// The command for a key change, if the key is this command's.
    /// `key` is relative to `radio.<endpoint>.`.
    pub fn encode(&self, key: &str, value: &Value) -> Option<String> {
        let set = self.set.as_ref()?;
        let caps = self.key.re.captures(key)?;
        let mut w = Where::default();
        for (i, v) in self.key.vars.iter().enumerate() {
            let s = caps.get(i + 1)?.as_str();
            match v {
                Part::Rx => w.rx = Some(s.parse::<u32>().ok()?.checked_sub(1)?),
                Part::Vfo => w.vfo = Some(if s.eq_ignore_ascii_case("a") { 0 } else { 1 }),
                _ => {}
            }
        }
        let mut out = String::new();
        for p in set {
            match p {
                Part::Lit(l) => out.push_str(l),
                Part::Rx => out.push_str(&w.rx.unwrap_or(0).to_string()),
                Part::Vfo => out.push_str(&w.vfo.unwrap_or(0).to_string()),
                Part::Value(f) => out.push_str(&f.render(value)?),
                Part::Any => {}
            }
        }
        Some(out)
    }

    /// The key and value for one received command (without `;`).
    pub fn decode(&self, cmd: &str) -> Option<(String, Value)> {
        let m = self.update.as_ref()?;
        let caps = m.re.captures(cmd.trim())?;
        let mut w = Where::default();
        let mut value = None;
        for (i, v) in m.vars.iter().enumerate() {
            let s = caps.get(i + 1)?.as_str();
            match v {
                Part::Rx => w.rx = Some(s.trim().parse().ok()?),
                Part::Vfo => w.vfo = Some(s.trim().parse().ok()?),
                Part::Value(f) => value = Some(f.read(s)?),
                _ => {}
            }
        }
        let mut key = String::new();
        for p in &self.key_parts {
            match p {
                Part::Lit(l) => key.push_str(l),
                Part::Rx => key.push_str(&(w.rx.unwrap_or(0) + 1).to_string()),
                Part::Vfo => key.push_str(if w.vfo.unwrap_or(0) == 0 { "a" } else { "b" }),
                _ => {}
            }
        }
        Some((key, value?))
    }
}

/// A set of commands; the first one that fits wins.
#[derive(Debug, Clone, Default)]
pub struct CommandSet(Vec<Command>);

impl CommandSet {
    pub fn compile(specs: &[CommandSpec]) -> Result<Self, String> {
        specs
            .iter()
            .map(Command::compile)
            .collect::<Result<Vec<_>, _>>()
            .map(CommandSet)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn encode(&self, key: &str, value: &Value) -> Option<String> {
        self.0.iter().find_map(|c| c.encode(key, value))
    }

    /// All keys and values a received command sets (several commands may
    /// read different arguments of one message).
    pub fn decode(&self, cmd: &str) -> Vec<(String, Value)> {
        self.0.iter().filter_map(|c| c.decode(cmd)).collect()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Command> {
        self.0.iter()
    }

    pub fn queries(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(Command::query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(key: &str, set: Option<&str>, update: Option<&str>) -> CommandSpec {
        CommandSpec {
            key: key.into(),
            command: None,
            set: set.map(Into::into),
            update: update.map(Into::into),
            query: None,
        }
    }

    #[test]
    fn tci_style_two_way() {
        let c = Command::compile(&CommandSpec {
            key: "rx{rx}.apf".into(),
            command: Some("rx_apf_enable:{rx},{value:bool};".into()),
            set: None,
            update: None,
            query: None,
        })
        .unwrap();
        assert_eq!(
            c.encode("rx2.apf", &Value::Bool(true)).as_deref(),
            Some("rx_apf_enable:1,true")
        );
        assert_eq!(c.encode("rx2.nr", &Value::Bool(true)), None);
        assert_eq!(
            c.decode("RX_APF_ENABLE:0,false"),
            Some(("rx1.apf".into(), Value::Bool(false)))
        );
        assert_eq!(c.decode("rx_apf_enable:0"), None);
    }

    #[test]
    fn vfo_and_wildcards() {
        let c = Command::compile(&spec(
            "rx{rx}.vfo.{vfo}.lock",
            Some("vfo_lock:{rx},{vfo},{value:bool}"),
            Some("vfo_lock:{rx},{vfo},{value}"),
        ))
        .unwrap();
        assert_eq!(
            c.encode("rx1.vfo.b.lock", &Value::Bool(true)).as_deref(),
            Some("vfo_lock:0,1,true")
        );
        assert_eq!(
            c.decode("vfo_lock:1,0,true"),
            Some(("rx2.vfo.a.lock".into(), Value::Bool(true)))
        );
        let c = Command::compile(&spec(
            "rx{rx}.nr_level",
            Some("rx_nr_enable_ex:{rx},true,{value:int}"),
            Some("rx_nr_enable_ex:{rx},{_},{value:int}"),
        ))
        .unwrap();
        assert_eq!(
            c.decode("rx_nr_enable_ex:0,false,2"),
            Some(("rx1.nr_level".into(), Value::Number(2.0)))
        );
        assert_eq!(
            c.encode("rx1.nr_level", &Value::Number(3.2)).as_deref(),
            Some("rx_nr_enable_ex:0,true,3")
        );
    }

    #[test]
    fn cat_style_formats() {
        let c = Command::compile(&CommandSpec {
            key: "apf".into(),
            command: None,
            set: Some("ZZAP{value:01}".into()),
            update: Some("ZZAP{value:bool}".into()),
            query: Some("ZZAP;".into()),
        })
        .unwrap();
        assert_eq!(
            c.encode("apf", &Value::Bool(true)).as_deref(),
            Some("ZZAP1")
        );
        assert_eq!(c.decode("ZZAP0"), Some(("apf".into(), Value::Bool(false))));
        assert_eq!(c.query(), Some("ZZAP;"));
        let c =
            Command::compile(&spec("power", Some("PC{value:000}"), Some("PC{value:int}"))).unwrap();
        assert_eq!(
            c.encode("power", &Value::Number(50.0)).as_deref(),
            Some("PC050")
        );
        assert_eq!(
            c.decode("PC100"),
            Some(("power".into(), Value::Number(100.0)))
        );
        let c = Command::compile(&spec("x", Some("X:{value:0.0}"), None)).unwrap();
        assert_eq!(
            c.encode("x", &Value::Number(-2.54)).as_deref(),
            Some("X:-2.5")
        );
    }

    #[test]
    fn several_readers_of_one_message() {
        let set = CommandSet::compile(&[
            spec(
                "rx{rx}.meter.s",
                None,
                Some("rx_channel_sensors_ex:{rx},0,{value},{_},{_}"),
            ),
            spec(
                "rx{rx}.meter.s_avg",
                None,
                Some("rx_channel_sensors_ex:{rx},0,{_},{value},{_}"),
            ),
        ])
        .unwrap();
        let out = set.decode("rx_channel_sensors_ex:0,0,-80.5,-82.0,-60.0");
        assert_eq!(
            out,
            vec![
                ("rx1.meter.s".into(), Value::Number(-80.5)),
                ("rx1.meter.s_avg".into(), Value::Number(-82.0)),
            ]
        );
    }

    #[test]
    fn bad_specs_are_reported() {
        assert!(Command::compile(&spec("x", None, None)).is_err());
        assert!(Command::compile(&spec("x{value}", Some("a"), None)).is_err());
        assert!(Command::compile(&spec("x", Some("a:{nope}"), None)).is_err());
        assert!(Command::compile(&spec("x", None, Some("a:1"))).is_err());
        assert!(Command::compile(&spec("x", Some("a:{value:xyz}"), None)).is_err());
    }
}
