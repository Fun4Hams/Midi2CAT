// SPDX-License-Identifier: GPL-3.0-or-later
//! Configuration model (one profile = one YAML file).
//!
//! This is a first version of the model described in
//! `docs/ARCHITECTURE.md`; it will grow with the engine.

use crate::curve::{Curve, Takeover};
use crate::encoder::{AccelerationConfig, RelativeEncoding, StepRange};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("YAML: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub surfaces: BTreeMap<String, Surface>,
    #[serde(default)]
    pub endpoints: BTreeMap<String, Endpoint>,
    #[serde(default)]
    pub mappings: Vec<Mapping>,
    #[serde(default)]
    pub feedback: Vec<Feedback>,
    #[serde(default)]
    pub server: Option<ServerConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Surface {
    /// MIDI port pair, matched by a substring of the port name.
    Midi {
        port: String,
        #[serde(default)]
        output_port: Option<String>,
        #[serde(default)]
        profile: Option<String>,
    },
    /// Behringer X-Touch over Ethernet (Xctl mode): the device sends to
    /// this computer on UDP port 10111; set this computer's IP as the
    /// host/DAW address on the X-Touch.
    Xctl {
        /// IP address of the X-Touch.
        address: String,
        /// Local UDP port to listen on (default 10111).
        #[serde(default)]
        port: Option<u16>,
        #[serde(default)]
        profile: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Endpoint {
    Tci {
        url: String,
    },
    /// Hamlib rigctld, e.g. `address: "127.0.0.1:4532"`.
    Rigctld {
        address: String,
        /// Poll interval while idle; 5× faster while you operate or transmit.
        #[serde(default = "default_poll_ms")]
        poll_ms: u64,
    },
    /// Kenwood-style CAT (`FA00014074000;`) over TCP or serial.
    /// `dialect: zz` speaks the Thetis/PowerSDR `ZZ` command set.
    Kenwood {
        #[serde(default)]
        address: Option<String>,
        #[serde(default)]
        serial: Option<SerialPort>,
        #[serde(default)]
        dialect: KenwoodDialect,
        #[serde(default = "default_poll_ms")]
        poll_ms: u64,
    },
    Mqtt {
        /// `mqtt://host:1883`
        url: String,
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        password: Option<String>,
        /// Topics to subscribe to; they appear as `mqtt.<endpoint>.<topic>`
        /// (with `/` turned into `.`). Wildcards `+` and `#` work.
        #[serde(default)]
        subscribe: Vec<String>,
    },
    Http {
        base_url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        /// Values polled from the device: `http.<endpoint>.<name>`.
        #[serde(default)]
        poll: Vec<HttpPoll>,
    },
}

fn default_poll_ms() -> u64 {
    500
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KenwoodDialect {
    /// Kenwood TS-2000 style, used by many transceivers.
    #[default]
    Ts2000,
    /// Thetis / PowerSDR `ZZ` commands.
    Zz,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpPoll {
    pub name: String,
    pub path: String,
    #[serde(default = "default_http_poll_ms")]
    pub interval_ms: u64,
    /// JSON pointer into the response, e.g. `/status/temperature`.
    /// Without it the whole body is the value.
    #[serde(default)]
    pub json: Option<String>,
}

fn default_http_poll_ms() -> u64 {
    2000
}

/// The bridge's own HTTP server (REST API, later the web UI).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// e.g. `127.0.0.1:8080`; use `0.0.0.0:8080` for access from the LAN.
    pub listen: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerialPort {
    pub port: String,
    pub baud: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mapping {
    #[serde(default)]
    pub name: Option<String>,
    /// Condition over state, e.g. `var.layer == "shift"` (parsed later).
    #[serde(default)]
    pub when: Option<String>,
    pub input: Input,
    pub control: Control,
    pub action: Action,
}

/// MIDI input matcher. Exactly one of `note`, `cc`, `pitch_bend`, `program`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub surface: String,
    /// MIDI channel 1..=16; `None` matches any channel.
    #[serde(default)]
    pub channel: Option<u8>,
    #[serde(default)]
    pub note: Option<u8>,
    #[serde(default)]
    pub cc: Option<u8>,
    #[serde(default)]
    pub pitch_bend: bool,
    #[serde(default)]
    pub program: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ButtonMode {
    #[default]
    Momentary,
    Latching,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PressType {
    #[default]
    Press,
    Release,
    Short,
    Long,
    Double,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Button {
        #[serde(default)]
        mode: ButtonMode,
        #[serde(default)]
        on: PressType,
        #[serde(default = "default_long_ms")]
        long_ms: u32,
    },
    Absolute {
        #[serde(default)]
        curve: Curve,
        #[serde(default)]
        takeover: Takeover,
        #[serde(default)]
        invert: bool,
        /// Output range; defaults to 0..1.
        #[serde(default)]
        range: Option<(f64, f64)>,
    },
    Relative {
        encoding: RelativeEncoding,
    },
}

fn default_long_ms() -> u32 {
    500
}

/// Step size as a number or `{ min, max, snap }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StepSpec {
    Fixed(f64),
    Range(StepRange),
}

impl StepSpec {
    pub fn range(&self) -> StepRange {
        match self {
            StepSpec::Fixed(v) => StepRange::fixed(*v),
            StepSpec::Range(r) => *r,
        }
    }
}

/// Step sizes: one for all modes, or per mode with a `default` entry.
/// Mode names match exactly first, then by family (`CW` covers CWL/CWU,
/// `DIG` covers DIGL/DIGU, `FM` covers NFM/WFM).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum StepBase {
    Single(StepSpec),
    PerMode(BTreeMap<String, StepSpec>),
}

impl StepBase {
    pub fn for_mode(&self, mode: Option<&str>) -> StepRange {
        match self {
            StepBase::Single(s) => s.range(),
            StepBase::PerMode(m) => mode
                .and_then(|md| {
                    m.get(md)
                        .or_else(|| {
                            m.iter()
                                .find(|(k, _)| k.eq_ignore_ascii_case(md))
                                .map(|(_, v)| v)
                        })
                        .or_else(|| {
                            m.iter()
                                .find(|(k, _)| mode_family(k) == mode_family(md))
                                .map(|(_, v)| v)
                        })
                })
                .or_else(|| m.get("default"))
                .map(StepSpec::range)
                .unwrap_or(StepRange::fixed(1.0)),
        }
    }
}

/// Groups mode variants: `CWL`/`CWU` → `CW`, `DIGL`/`DIGU` → `DIG`,
/// `NFM`/`WFM` → `FM`. Lets a profile say `CW` for either sideband.
pub fn mode_family(mode: &str) -> String {
    let m = mode.to_ascii_uppercase();
    match m.as_str() {
        "CWL" | "CWU" | "CWR" => "CW".into(),
        "DIGL" | "DIGU" | "DATA-L" | "DATA-U" | "PKTUSB" | "PKTLSB" => "DIG".into(),
        "NFM" | "WFM" => "FM".into(),
        _ => m,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Set {
        key: String,
        #[serde(default)]
        value: Option<String>,
    },
    Step {
        key: String,
        base: StepBase,
        /// Key holding the radio mode used for `base`, e.g. `radio.x.rx1.mode`.
        #[serde(default)]
        mode_key: Option<String>,
        #[serde(default)]
        snap: bool,
        #[serde(default)]
        acceleration: Option<AccelerationConfig>,
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
    },
    Toggle(String),
    Cycle {
        key: String,
        values: Vec<String>,
    },
    Raw {
        endpoint: String,
        command: String,
    },
    MqttPublish {
        endpoint: String,
        topic: String,
        payload: String,
        #[serde(default)]
        retain: bool,
    },
    HttpRequest {
        endpoint: String,
        #[serde(default = "default_method")]
        method: String,
        path: String,
        #[serde(default)]
        body: Option<String>,
    },
    Macro(Vec<Action>),
    Script(String),
    Layer {
        set: String,
    },
}

fn default_method() -> String {
    "POST".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feedback {
    /// State key to watch (or use `text` for a template).
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    pub output: FeedbackOutput,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackOutput {
    pub surface: String,
    #[serde(default)]
    pub channel: Option<u8>,
    #[serde(default)]
    pub led: Option<LedOutput>,
    #[serde(default)]
    pub bar: Option<BarOutput>,
    #[serde(default)]
    pub fader: Option<FaderOutput>,
    /// Channel meter of a Mackie-style surface (strip 1..8).
    #[serde(default)]
    pub meter: Option<MeterOutput>,
    /// Named display of the surface profile, e.g. `lcd` or `segments`.
    /// For two-line displays, `|` separates the lines.
    #[serde(default)]
    pub display: Option<String>,
    /// Backlight colour for displays that have one.
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedOutput {
    /// LED addressed by note number (Mackie Control, X-Touch note modes) …
    #[serde(default)]
    pub note: Option<u8>,
    /// … or by CC number (X-Touch One "CChg" modes).
    #[serde(default)]
    pub cc: Option<u8>,
    /// Light the LED while this condition holds, instead of using the
    /// truth value of `key` (e.g. `mqtt.shack.antenna == 2`).
    #[serde(default)]
    pub on_when: Option<String>,
    /// Blink while this condition holds.
    #[serde(default)]
    pub blink_when: Option<String>,
    /// Velocity / CC value sent for "on". Default 127. Colour pads use it
    /// as the colour (e.g. Launchpad palette index, APC mini colour).
    #[serde(default)]
    pub on_value: Option<u8>,
    /// Value sent for "off". Default 0 (some pads use it as a dim colour).
    #[serde(default)]
    pub off_value: Option<u8>,
    /// Value sent for "blink". Default: the surface profile's blink value
    /// (64 for the X-Touch One, 1 for Mackie Control surfaces).
    #[serde(default)]
    pub blink_value: Option<u8>,
    /// MIDI channel (1..16) used for blinking, for devices that blink on
    /// another channel (Launchpad Mini MK3: 2). Default: the output channel.
    #[serde(default)]
    pub blink_channel: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeterOutput {
    pub strip: u8,
    #[serde(default)]
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BarOutput {
    pub cc: u8,
    #[serde(default)]
    pub min: f64,
    pub max: f64,
    /// Raw values sent for `min` and `max`; default `[0, 127]`. For LED
    /// rings with a few positions, e.g. `[1, 13]` on the X-Touch Mini.
    #[serde(default)]
    pub out_range: Option<(u8, u8)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaderOutput {
    #[serde(default)]
    pub curve: Curve,
    /// Value range of the state key mapped to the full fader travel.
    #[serde(default)]
    pub range: Option<(f64, f64)>,
    /// Fader position as a 7-bit CC; without it a 14-bit pitch bend is sent.
    #[serde(default)]
    pub cc: Option<u8>,
    /// Touch-sensor note: the motor is not driven while it is held.
    #[serde(default)]
    pub touch_note: Option<u8>,
}

impl Profile {
    pub fn from_yaml(text: &str) -> Result<Self, ConfigError> {
        // Single-key maps (`{ step: {...} }`) select enum variants, which
        // reads more naturally than YAML tags.
        let de = serde_yaml_ng::Deserializer::from_str(text);
        let p: Profile = serde_yaml_ng::with::singleton_map_recursive::deserialize(de)?;
        p.validate()?;
        Ok(p)
    }

    /// Cross-checks references between sections.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut errors = Vec::new();
        for (i, m) in self.mappings.iter().enumerate() {
            let label = m
                .name
                .clone()
                .unwrap_or_else(|| format!("mapping #{}", i + 1));
            if !self.surfaces.contains_key(&m.input.surface) {
                errors.push(format!("{label}: unknown surface '{}'", m.input.surface));
            }
            let kinds = [
                m.input.note.is_some(),
                m.input.cc.is_some(),
                m.input.pitch_bend,
                m.input.program.is_some(),
            ]
            .iter()
            .filter(|b| **b)
            .count();
            if kinds != 1 {
                errors.push(format!(
                    "{label}: input needs exactly one of note, cc, pitch_bend, program"
                ));
            }
            if let Some(ch) = m.input.channel {
                if !(1..=16).contains(&ch) {
                    errors.push(format!("{label}: channel must be 1..16"));
                }
            }
            self.check_action(&label, &m.action, &mut errors);
        }
        for f in &self.feedback {
            if !self.surfaces.contains_key(&f.output.surface) {
                errors.push(format!("feedback: unknown surface '{}'", f.output.surface));
            }
            if f.key.is_none() == f.text.is_none() {
                errors.push("feedback: needs exactly one of key or text".into());
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ConfigError::Invalid(errors.join("\n")))
        }
    }

    fn check_action(&self, label: &str, a: &Action, errors: &mut Vec<String>) {
        let ep = match a {
            Action::Raw { endpoint, .. }
            | Action::MqttPublish { endpoint, .. }
            | Action::HttpRequest { endpoint, .. } => Some(endpoint),
            Action::Macro(list) => {
                for inner in list {
                    self.check_action(label, inner, errors);
                }
                None
            }
            _ => None,
        };
        if let Some(ep) = ep {
            if !self.endpoints.contains_key(ep) {
                errors.push(format!("{label}: unknown endpoint '{ep}'"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_profile_parses() {
        let text = include_str!("../../../examples/thetis-xtouch-one.yaml");
        let p = Profile::from_yaml(text).expect("example must be valid");
        assert!(!p.mappings.is_empty());
    }

    #[test]
    fn unknown_surface_is_reported() {
        let text = r#"
surfaces: {}
mappings:
  - input: { surface: nope, cc: 1 }
    control: { kind: relative, encoding: binary_offset }
    action: { toggle: "var.x" }
"#;
        let err = Profile::from_yaml(text).unwrap_err().to_string();
        assert!(err.contains("unknown surface 'nope'"), "{err}");
    }

    #[test]
    fn step_base_per_mode() {
        let yaml = r#"{ default: { min: 10, max: 5000 }, CW: { min: 1, max: 500 }, FM: { min: 12500, max: 100000 }, AM: 100 }"#;
        let b: StepBase = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(b.for_mode(Some("CWU")).min, 1.0);
        assert_eq!(b.for_mode(Some("NFM")).max, Some(100_000.0));
        assert_eq!(b.for_mode(Some("USB")).max, Some(5000.0));
        assert_eq!(b.for_mode(Some("AM")), StepRange::fixed(100.0));
        assert_eq!(b.for_mode(None).min, 10.0);
        let single: StepBase = serde_yaml_ng::from_str("50").unwrap();
        assert_eq!(single.for_mode(Some("CW")).min, 50.0);
    }
}
