// SPDX-License-Identifier: GPL-3.0-or-later
//! Configuration model (one profile = one YAML file).
//!
//! This is a first version of the model described in
//! `docs/ARCHITECTURE.md`; it will grow with the engine.

use crate::commands::{CommandSet, CommandSpec};
use crate::curve::{Curve, Takeover};
use crate::encoder::{AccelerationConfig, RelativeEncoding, StepRange};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("YAML: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("{0}")]
    Invalid(String),
}

/// The profile format this build writes and reads. Older profiles are
/// updated on load by [`MIGRATIONS`]; newer ones are refused.
pub const PROFILE_VERSION: u32 = 1;

/// One step per format version: `MIGRATIONS[n - 1]` turns a version `n`
/// profile into version `n + 1`. Empty while there is only version 1.
type Migration = fn(&mut serde_yaml_ng::Value) -> Result<(), String>;
const MIGRATIONS: &[Migration] = &[];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// Profile format version; a profile without one is version 1.
    #[serde(default)]
    pub version: Option<u32>,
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
    /// Values copied between radios, e.g. frequency and mode.
    #[serde(default)]
    pub sync: Vec<SyncRule>,
    /// Actions run when a value changes, e.g. switch the antenna when the
    /// band changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automations: Vec<Automation>,
    #[serde(default)]
    pub server: Option<ServerConfig>,
    /// Limits that hold for every source of commands: controls, the REST
    /// API and MQTT.
    #[serde(default)]
    pub safety: Safety,
    /// Selectors: named lists of choices, one of which is active at a time,
    /// e.g. `radio: [thetis, ftx1]`. The active choice is `var.<name>`
    /// (the first entry at start), `$<name>` in keys, conditions and
    /// templates stands for it, and the `select` action switches it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub selectors: BTreeMap<String, Vec<String>>,
    /// IARU region of the station, 1 to 3 (1 if not given): which band plan
    /// the band maps show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iaru_region: Option<u8>,
    /// Login for looking up callsigns at QRZ.com.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qrz: Option<Qrz>,
    /// Which radio is connected to which port of an antenna switch.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub antenna_ports: BTreeMap<String, AntennaPort>,
    /// Memories: name → frequency, mode and filter. They work with every
    /// radio: `radio.x.rx1.memory` is the one in use, setting it recalls one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub memories: BTreeMap<String, Memory>,
    /// Web UI accounts. None: the web UI is open to everyone who can reach
    /// it. Never serialized, so password hashes do not reach the page.
    #[serde(default, skip_serializing)]
    pub users: BTreeMap<String, User>,
    /// Surfaces and endpoints switched off with `enabled: false`: they keep
    /// their mappings but are not started. Read from the entries, not a
    /// section of its own.
    #[serde(skip_deserializing, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled: BTreeSet<String>,
    /// The web panel ShackHub added itself, see `default_panel.rs`. It is
    /// not in the file.
    #[serde(skip)]
    pub builtin_panel: Option<String>,
}

/// `qrz: { username: DL1ABC, password: "…" }`. Name and locator need a
/// subscription there.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Qrz {
    pub username: String,
    /// Never serialized: no page needs it.
    #[serde(skip_serializing)]
    pub password: String,
}

/// A stored frequency: `FT8 20 m: { freq: 14074000, mode: DIGU, filter: 3000 }`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Memory {
    /// Hz.
    pub freq: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// Filter width in Hz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<f64>,
}

impl Memory {
    /// What is wrong with a memory, if anything.
    pub fn check(&self, name: &str) -> Result<(), String> {
        // Names travel through `{value}` templates.
        if name.trim() != name
            || name.is_empty()
            || name.chars().count() > 40
            || name.starts_with('=')
            || name.chars().any(|c| c.is_control() || "{}$".contains(c))
        {
            return Err(format!(
                "memory '{name}': a name has 1 to 40 characters, without {{ }} and $"
            ));
        }
        if !(self.freq.is_finite() && self.freq > 0.0) {
            return Err(format!("memory '{name}': freq must be a frequency in Hz"));
        }
        if self.filter.is_some_and(|w| !w.is_finite() || w <= 0.0) {
            return Err(format!("memory '{name}': filter must be a width in Hz"));
        }
        Ok(())
    }
}

/// A web UI account: `deti: { password: "$argon2id$…", role: admin, tx: true }`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct User {
    /// Argon2 hash (PHC string), made by `shackhub user set` or the web UI.
    pub password: String,
    #[serde(default)]
    pub role: Role,
    /// May key the radio (PTT, tune) from the web UI and the REST API.
    #[serde(default)]
    pub tx: bool,
}

/// What a web UI account may do.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Default)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Watch only: state, meters, the live monitor.
    Viewer,
    /// Operate: change radio values and press mapped buttons.
    #[default]
    Operator,
    /// Everything, including devices, mappings, the profile and accounts.
    Admin,
}

/// Copy a value from one radio to others:
///
/// ```yaml
/// sync:
///   - { from: radio.thetis.rx1.vfo.a.freq, to: radio.ftx1.rx1.vfo.a.freq }
///   - keys: [radio.thetis.rx1.mode, radio.ftx1.rx1.mode]   # both ways
///     when: var.sync                                       # only while on
///     map: { SAM: AM }                                     # value names
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SyncRule {
    /// One way: changes of `from` are copied to `to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// One key or a list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Surfaces>,
    /// Both ways: a change of any of these keys is copied to the others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
    /// Only while this condition holds; copies the current value when it
    /// becomes true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// Rename values on the way, e.g. a mode one radio lacks.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub map: BTreeMap<String, String>,
    /// Calculate the copied value, e.g. a transverter offset:
    /// `formula: "= value - 116000000"` (`value` is the source's value).
    /// One way (`from` / `to`) only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub formula: Option<String>,
}

/// Run actions when a key changes, e.g.
/// `{ on: radio.ftx1.rx1.band, is: 40m, do: [ { set: { key: ..., value: 2 } } ] }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Automation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The key to watch.
    pub on: String,
    /// Only for these values (one or a list, compared as text, case
    /// ignored); without it, every change runs the actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is: Option<Surfaces>,
    /// Only while this condition holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// What to do: the same actions as a button (no `step`).
    #[serde(rename = "do")]
    pub actions: Vec<Action>,
}

impl Automation {
    pub fn label(&self, i: usize) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("automation #{}", i + 1))
    }
}

/// Actions that may not run without a hand on a control: anything that
/// transmits, and `step` (it needs a turning control).
fn automation_action_error(a: &Action) -> Option<String> {
    let tx = |k: &str| k.ends_with(".tx.ptt") || k.ends_with(".tx.tune");
    match a {
        Action::Set { key, .. } | Action::Toggle(key) | Action::Cycle { key, .. } if tx(key) => {
            Some(format!("{key} cannot be set by an automation (transmit)"))
        }
        Action::Step { .. } => Some("step needs a control; use set".into()),
        Action::Macro(list) => list.iter().find_map(automation_action_error),
        _ => None,
    }
}

impl SyncRule {
    /// (source, targets) pairs.
    pub fn routes(&self) -> Vec<(String, Vec<String>)> {
        if let (Some(f), Some(t)) = (&self.from, &self.to) {
            return vec![(f.clone(), t.iter().map(|s| s.to_string()).collect())];
        }
        self.keys
            .iter()
            .map(|k| {
                let others = self.keys.iter().filter(|o| *o != k).cloned().collect();
                (k.clone(), others)
            })
            .collect()
    }
}

/// Transmit safety limits.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Safety {
    /// Release PTT and TUNE that the bridge keyed after this many seconds.
    /// Off when not set.
    #[serde(default)]
    pub ptt_timeout_s: Option<f64>,
    /// Ceiling for `tx.drive` and `tx.tune_drive` (0..100). Higher values
    /// are lowered to this, whichever control or topic asks for them.
    #[serde(default)]
    pub max_drive: Option<f64>,
    /// TX interlock: a radio can only be keyed while no other radio
    /// transmits, whichever control, topic or program asks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interlock: bool,
    /// How long a radio is not keyed after its antenna was switched
    /// (`antenna_ports`), for the relays. 500 ms when not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antenna_settle_ms: Option<u32>,
}

/// A port of an antenna switch and the radio connected to it, see
/// `antenna_lock.rs`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AntennaPort {
    /// An endpoint or `$selector`.
    pub radio: String,
    /// The key that switches the port.
    pub key: String,
    /// Where the switch reports the antenna it is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shows: Option<String>,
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
    /// Elgato Stream Deck (USB HID). Keys and dials appear as MIDI notes
    /// and CCs on channel 1; see `streamdeck.rs`.
    Streamdeck {
        /// Serial number, to pick one of several Stream Decks. Without it
        /// the first one found is used.
        #[serde(default)]
        serial: Option<String>,
        /// Key brightness in percent (default 70).
        #[serde(default)]
        brightness: Option<u8>,
    },
    /// A panel in the web UI: controls on a grid, named by the user and
    /// used in mappings and feedback with `control: <name>`.
    Web {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        grid: PanelGrid,
        #[serde(default)]
        controls: BTreeMap<String, PanelControl>,
        /// Other arrangements for small screens.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        layouts: BTreeMap<PanelScreen, PanelLayout>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelScreen {
    Phone,
    Tablet,
}

/// Where the controls are on one kind of screen. Controls that are not
/// listed do not appear there.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelLayout {
    pub columns: u16,
    #[serde(default)]
    pub controls: BTreeMap<String, PanelPlace>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelPlace {
    pub at: (u16, u16),
    #[serde(default = "one_cell")]
    pub size: (u16, u16),
}

/// The grid a web panel is laid out on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelGrid {
    pub columns: u16,
}

impl Default for PanelGrid {
    fn default() -> Self {
        PanelGrid { columns: 12 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelControlType {
    /// Pressed and released.
    Button,
    /// Shows its state, each press switches it.
    Switch,
    /// Turns without end (`relative`), or over a range (`absolute`).
    Knob,
    Fader,
    /// One or two lines of text; `|` separates the lines.
    Display,
    Led,
    /// Bar meter.
    Meter,
    /// Meter with a needle and a scale.
    AnalogMeter,
    /// Frequency display.
    Frequency,
    /// One of several choices, e.g. bands or modes.
    Selector,
    /// The band with its segments and the radio's place in it.
    BandMap,
    /// Spectrum and waterfall of a radio connected over TCI.
    Spectrum,
    /// Plays a radio's receive audio in the browser.
    Audio,
    /// Sends this browser's microphone to a radio.
    Microphone,
    /// A form that logs QSOs to Wavelog.
    LogQso,
    /// A form that sends spots to DX clusters.
    SendSpot,
    /// The list of memories.
    Memories,
    /// A compass that shows and turns a rotator.
    Rotator,
    /// Radios against antennas, see `antenna_switch.rs`. Its `rows` say what
    /// it sets, so it needs no mapping.
    AntennaSwitch,
}

impl PanelControlType {
    /// Whether it can be operated, or only shows something.
    pub fn is_input(self) -> bool {
        !matches!(
            self,
            Self::Display
                | Self::Led
                | Self::Meter
                | Self::AnalogMeter
                | Self::AntennaSwitch
                | Self::Audio
                | Self::Microphone
                | Self::LogQso
                | Self::SendSpot
        )
    }

    /// Whether a mapping may read it as this kind of control.
    fn accepts(self, c: &Control) -> bool {
        match self {
            Self::Button | Self::Switch => matches!(c, Control::Button { .. }),
            Self::Knob => matches!(c, Control::Relative { .. } | Control::Absolute { .. }),
            Self::Fader => matches!(c, Control::Absolute { .. }),
            Self::Frequency => matches!(c, Control::Relative { .. }),
            Self::Selector | Self::BandMap | Self::Spectrum | Self::Memories | Self::Rotator => {
                matches!(c, Control::Choice {})
            }
            Self::Display
            | Self::Led
            | Self::Meter
            | Self::AnalogMeter
            | Self::AntennaSwitch
            | Self::Audio
            | Self::Microphone
            | Self::LogQso
            | Self::SendSpot => false,
        }
    }
}

/// One control on a web panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelControl {
    #[serde(rename = "type")]
    pub kind: PanelControlType,
    /// Column and row of the top left corner, from 0.
    pub at: (u16, u16),
    /// Width and height in grid cells.
    #[serde(default = "one_cell")]
    pub size: (u16, u16),
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Shown after the number, e.g. `W`. `dBm` on a meter shows S units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Meters: the scale is red from this value on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<f64>,
    /// The values at the two ends of a knob, fader or meter (default 0..1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<(f64, f64)>,
    /// Selectors: the values to choose from. Antenna switches: the antennas.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalars"
    )]
    pub choices: Vec<String>,
    /// Selectors: what is written on the choices, if not the values.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalars"
    )]
    pub names: Vec<String>,
    /// Buttons and switches: the key on the keyboard that works them, as
    /// browsers call it, in lower case: `space`, `f1`, `a`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
    /// Frequency, knobs, faders and selectors: the keys that turn it up (or
    /// to the next choice) and down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_up: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_down: Option<String>,
    /// Antenna switches: the radios.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<SwitchRow>,
    /// Antenna switches: the value for "no antenna", if the switch has one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "scalar"
    )]
    pub off: Option<String>,
    /// Antenna switches: an antenna may go to several radios at once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    /// Spectrum: the radio sends the frequencies the wrong way round.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mirror: bool,
    /// Spectrum: leave out the spots from DX clusters.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hide_spots: bool,
    /// Audio and microphone: how the sound travels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<SoundCodec>,
}

/// How sound travels between a page and ShackHub. Without a choice it is
/// Opus, but uncompressed on this computer itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundCodec {
    /// Little data; browsers without it get uncompressed sound.
    Opus,
    /// Uncompressed.
    Full,
}

/// One radio port of an antenna switch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchRow {
    pub name: String,
    /// The key that takes the antenna.
    pub key: String,
    /// Where the switch reports the antenna it is on, if not in `key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shows: Option<String>,
    /// The radio (or `$selector`) at this port. While it transmits, its
    /// antenna is not switched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radio: Option<String>,
}

fn scalar<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Option::<serde_json::Value>::deserialize(d)? {
        None => Ok(None),
        Some(serde_json::Value::String(s)) => Ok(Some(s)),
        Some(v @ (serde_json::Value::Number(_) | serde_json::Value::Bool(_))) => {
            Ok(Some(v.to_string()))
        }
        Some(_) => Err(serde::de::Error::custom("expected a text or a number")),
    }
}

/// A list of texts in which numbers and true/false need no quotes. (Inside
/// a tagged enum the YAML reader has settled their type already.)
fn scalars<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Vec::<serde_json::Value>::deserialize(d)?
        .into_iter()
        .map(|v| match v {
            serde_json::Value::String(s) => Ok(s),
            serde_json::Value::Number(_) | serde_json::Value::Bool(_) => Ok(v.to_string()),
            _ => Err(serde::de::Error::custom("expected a text or a number")),
        })
        .collect()
}

fn one_cell() -> (u16, u16) {
    (1, 1)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Endpoint {
    Tci {
        url: String,
        /// Own commands, see `commands.rs`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<CommandSpec>,
    },
    /// Hamlib rigctld, e.g. `address: "127.0.0.1:4532"`.
    Rigctld {
        address: String,
        /// Poll interval while idle; 5× faster while you operate or transmit.
        #[serde(default = "default_poll_ms")]
        poll_ms: u64,
        /// Own commands; `query` is polled, `update` reads its answer value.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<CommandSpec>,
        /// The sound device on this computer that carries the radio's audio
        /// (its USB port), by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<String>,
        /// The sound device that carries transmit audio to the radio.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_out: Option<String>,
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
        /// Own commands; `query` is polled.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        commands: Vec<CommandSpec>,
        /// The sound device on this computer that carries the radio's audio
        /// (its USB port), by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<String>,
        /// The sound device that carries transmit audio to the radio.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_out: Option<String>,
    },
    /// 4O3A Antenna Genius antenna switch (TCP API, port 9007):
    /// `port.a.band` (band name, sets the band by hand), `port.a.rx`,
    /// `port.a.tx`, `port.a.ant` (antenna numbers), `port.a.auto`;
    /// `port.b.*` for the second radio port; `antenna.<n>` names.
    AntennaGenius {
        address: String,
        #[serde(default = "default_poll_ms")]
        poll_ms: u64,
    },
    /// Any antenna switch that takes its commands over MQTT or HTTP.
    AntennaSwitch(AntennaSwitch),
    /// N1MM Logger+ / DXLog.net UDP broadcasts (read only). Keys are listed
    /// in `shackhub_core::logger`. `listen` is one address or a list; the
    /// default takes N1MM's broadcasts (12060) and rotor commands (12040).
    /// `my_locator` (e.g. JN58td) gives `last.bearing` / `entry.bearing`.
    /// `listen: off` receives nothing. With `send_to` (`host:port`), a panel's `log_qso` control can send
    /// QSOs to a logging program there.
    Logger {
        #[serde(default = "default_logger_listen")]
        listen: Surfaces,
        #[serde(default)]
        my_locator: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_to: Option<String>,
        #[serde(default, skip_serializing_if = "LogFormat::is_n1mm")]
        send_as: LogFormat,
    },
    /// DX cluster or Reverse Beacon Network over telnet. Its spots appear in the spectrum of web panels. Keys are listed in
    /// `shackhub_core::dxcluster`.
    DxCluster {
        /// `host:port`
        address: String,
        /// The callsign to log in with. A cluster takes each one only once,
        /// so next to a logger use another SSID, e.g. `DL1ABC-2`.
        call: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<String>,
        /// Sent after the login, e.g. filters.
        #[serde(default = "default_cluster_commands")]
        commands: Vec<String>,
        /// Spots disappear after this many minutes.
        #[serde(default = "default_spot_age")]
        max_age_min: u32,
        /// Operators may send spots there from a panel. Off unless set.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        send_spots: bool,
    },
    /// Hamlib rotctld (antenna rotator): `rot.az`, `rot.el` (position),
    /// `rot.target.az` / `rot.target.el` (turn to), `rot.stop`, `rot.park`,
    /// `rot.move` (CW, CCW, UP, DOWN), `rot.speed`.
    Rotctld {
        address: String,
        #[serde(default = "default_poll_ms")]
        poll_ms: u64,
        /// Limits in degrees; by default the rotator's own (from rotctld),
        /// else 0..360 and 0..90.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_az: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_az: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_el: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_el: Option<f64>,
    },
    /// CAT proxy: serves the Hamlib rigctld network protocol, so WSJT-X,
    /// Log4OM, fldigi and other programs share a radio through ShackHub.
    /// `radio` names the endpoint served, or `$var` to follow a selector.
    RigctldServer {
        #[serde(default = "default_rigctld_listen")]
        listen: String,
        radio: String,
        /// Clients may key the radio (`T 1`). Off unless set.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_ptt: bool,
        /// Client addresses allowed to connect (IPs or IPv4 networks such as
        /// `192.168.1.0/24`). Empty: any client that reaches `listen`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow: Vec<String>,
    },
    /// Wavelog: sends the frequency and mode of radios to one or more
    /// Wavelog accounts (API tokens, v1 or v2) and tunes a radio when
    /// Wavelog asks for it (QSY). Which radio goes to which account can be
    /// changed at runtime through `assign.<radio>` (a comma list). QSOs from
    /// a panel's `log_qso` control go to any of the accounts, see `qso.rs`.
    Wavelog {
        /// The Wavelog address, e.g. `https://log.example.org`
        /// (`/index.php` is added when missing).
        url: String,
        /// Accounts by name: `{ token: wl2_... }` (v2) or a v1 API key.
        accounts: BTreeMap<String, WavelogAccount>,
        /// Radios (endpoint names) and the accounts they report to.
        radios: BTreeMap<String, WavelogRadio>,
        /// Where Wavelog's page sends QSY requests (`<cat_url>/<Hz>/<mode>`).
        /// `off` turns it off.
        #[serde(default = "default_qsy_listen")]
        qsy_listen: String,
        /// The address Wavelog's page uses for QSY. Default:
        /// `http://<qsy_listen>`. With v1 tokens it is registered per radio
        /// as `<cat_url>/<radio>`; with v2 tokens enter it in Wavelog.
        #[serde(default)]
        cat_url: Option<String>,
        /// A secret the QSY path must start with (needed when `qsy_listen`
        /// is reachable from the network).
        #[serde(default)]
        qsy_secret: Option<String>,
        /// Accept a self-signed certificate on the Wavelog server.
        #[serde(default)]
        insecure: bool,
    },
    /// Icom CI-V over a serial port (the radio's USB port) or a TCP bridge
    /// that passes CI-V bytes through (ser2net, a remote CI-V box).
    Icom {
        #[serde(default)]
        address: Option<String>,
        #[serde(default)]
        serial: Option<SerialPort>,
        /// The radio's CI-V address in hex: IC-7300 `94`, IC-705 `A4`,
        /// IC-9700 `A2`, IC-7610 `98`, IC-7100 `88`, IC-905 `AC`.
        #[serde(default = "default_civ_address")]
        civ_address: String,
        /// Our own address on the bus, usually `E0`.
        #[serde(default = "default_civ_controller")]
        controller: String,
        /// Full output power in W, to show the power meter in watts.
        #[serde(default = "default_max_power")]
        max_power_w: f64,
        #[serde(default = "default_poll_ms")]
        poll_ms: u64,
        /// The sound device on this computer that carries the radio's audio
        /// (its USB port), by name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<String>,
        /// The sound device that carries transmit audio to the radio.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_out: Option<String>,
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
        /// Mirror the bridge's state to MQTT and take commands from it.
        #[serde(default)]
        bridge: Option<MqttBridge>,
    },
    Http {
        base_url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
        /// Optional HTTP Basic auth.
        #[serde(default)]
        username: Option<String>,
        #[serde(default)]
        password: Option<String>,
        /// Values polled from the device: `http.<endpoint>.<name>`.
        #[serde(default)]
        poll: Vec<HttpPoll>,
    },
}

/// Two-way link between the state store and MQTT topics.
///
/// A state key `radio.sdr.rx1.vfo.a.freq` is published on
/// `<topic>/radio/sdr/rx1/vfo/a/freq` whenever it changes, and a message
/// on `<topic>/set/radio/sdr/rx1/vfo/a/freq` sets it, if `commands`
/// allows that key. `<topic>/status` reads `online` or `offline`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MqttBridge {
    /// Base topic, e.g. `shackhub`.
    #[serde(default = "default_bridge_topic")]
    pub topic: String,
    /// State keys to publish; `*` matches any run of characters.
    #[serde(default = "default_bridge_publish")]
    pub publish: Vec<String>,
    /// State keys that MQTT messages may set (same patterns). Nothing is
    /// accepted unless listed here.
    #[serde(default)]
    pub commands: Vec<String>,
    /// Publish state as retained messages.
    #[serde(default = "default_true")]
    pub retain: bool,
    /// At most one message per key in this time; the latest value is sent
    /// when it ends (keeps meters from flooding the broker).
    #[serde(default = "default_bridge_interval")]
    pub interval_ms: u64,
}

fn default_bridge_topic() -> String {
    "shackhub".into()
}
fn default_bridge_publish() -> Vec<String> {
    vec!["radio.*".into()]
}
fn default_true() -> bool {
    true
}
fn default_bridge_interval() -> u64 {
    200
}

impl MqttBridge {
    pub fn publishes(&self, key: &str) -> bool {
        self.publish.iter().any(|p| glob_match(p, key))
    }
    pub fn accepts(&self, key: &str) -> bool {
        self.commands.iter().any(|p| glob_match(p, key))
    }
    /// Topic a state key is published on.
    pub fn state_topic(&self, key: &str) -> String {
        format!(
            "{}/{}",
            self.topic.trim_end_matches('/'),
            key.replace('.', "/")
        )
    }
    /// Topic filter for commands.
    pub fn command_filter(&self) -> String {
        format!("{}/set/#", self.topic.trim_end_matches('/'))
    }
    pub fn status_topic(&self) -> String {
        format!("{}/status", self.topic.trim_end_matches('/'))
    }
    /// The state key a command topic addresses.
    pub fn command_key(&self, topic: &str) -> Option<String> {
        let rest = topic
            .strip_prefix(self.topic.trim_end_matches('/'))?
            .strip_prefix("/set/")?;
        let key = rest.trim_matches('/').replace('/', ".");
        (!key.is_empty()).then_some(key)
    }
}

/// Simple pattern match: `*` matches any run of characters (dots too).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

fn default_qsy_listen() -> String {
    "127.0.0.1:54321".into()
}

/// A Wavelog account: its API token (`wl2_...` for API v2, else v1).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WavelogAccount {
    pub token: String,
}

/// A radio reported to Wavelog.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct WavelogRadio {
    /// Accounts this radio reports to at start.
    #[serde(default)]
    pub accounts: Vec<String>,
    /// The radio's name in Wavelog (default: the endpoint name).
    #[serde(default)]
    pub name: Option<String>,
    /// Output power in W, as a formula, e.g. `= {radio.ftx1.tx.power}`.
    #[serde(default)]
    pub power: Option<String>,
}

fn default_cluster_commands() -> Vec<String> {
    vec!["sh/dx 50".into()]
}

fn default_spot_age() -> u32 {
    30
}

/// How a logging program wants its QSOs, always over UDP.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// N1MM Logger+'s "Log" command around an ADIF record.
    #[default]
    N1mm,
    /// The ADIF record alone, as WSJT-X's "N1MM Logger+ Broadcasts":
    /// Log4OM, HRD Logbook and others.
    Adif,
}

impl LogFormat {
    fn is_n1mm(&self) -> bool {
        *self == Self::N1mm
    }
}

fn default_logger_listen() -> Surfaces {
    Surfaces(vec!["0.0.0.0:12060".into(), "0.0.0.0:12040".into()])
}

fn default_switch_poll_ms() -> u64 {
    1000
}

fn is_default_switch_poll(ms: &u64) -> bool {
    *ms == default_switch_poll_ms()
}

/// `port.<n>.ant` switches radio port n (from 1) to an antenna (from 1,
/// 0 = none), `port.<n>.at` is where it is, `antenna.<n>` the names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AntennaSwitch {
    /// `mqtt://host:1883`, or `http://host` of the switch itself.
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    /// Names, in the order of the switch's antenna numbers.
    pub antennas: Vec<String>,
    /// The radio on each port, in the order of the ports; empty = none of
    /// ShackHub's radios.
    pub ports: Vec<String>,
    /// Topic or path of a command, with `{port}`, `{antenna}`, `{name}`.
    pub set: String,
    /// MQTT: the antenna's number if not given. HTTP: sent as a POST, without
    /// it the command is a GET.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
    /// Topic or path where the switch reports the antenna of a port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Pointer into a JSON report, e.g. `/ports/{port}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<String>,
    /// HTTP: how often to read `state`.
    #[serde(
        default = "default_switch_poll_ms",
        skip_serializing_if = "is_default_switch_poll"
    )]
    pub poll_ms: u64,
    /// Several radios may use one antenna (receive splitter).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

impl AntennaSwitch {
    pub fn is_mqtt(&self) -> bool {
        self.url.starts_with("mqtt://")
    }

    fn check(&self) -> Vec<String> {
        let mut errors = Vec::new();
        let mut need = |ok: bool, what: &str| {
            if !ok {
                errors.push(what.to_string());
            }
        };
        let http = self.url.starts_with("http://") || self.url.starts_with("https://");
        let mqtt = self.is_mqtt();
        need(
            http || mqtt,
            "url must start with mqtt://, http:// or https://",
        );
        let named = self.antennas.iter().all(|a| !a.trim().is_empty());
        need(
            !self.antennas.is_empty() && named,
            "antennas needs a name for each antenna",
        );
        need(
            !self.ports.is_empty(),
            "ports needs an entry for each radio port",
        );
        let command = format!("{} {}", self.set, self.payload.as_deref().unwrap_or(""));
        let which = command.contains("{antenna}") || command.contains("{name}");
        // Over MQTT the number is the payload if there is none.
        let which = which || mqtt && self.payload.is_none();
        need(
            !self.set.trim().is_empty(),
            "set needs the topic or path that switches",
        );
        need(which, "set or payload must contain {antenna} or {name}");
        let several = self.ports.len() > 1;
        need(
            !several || command.contains("{port}"),
            "set or payload must contain {port}",
        );
        if let Some(state) = &self.state {
            let report = format!("{state} {}", self.json.as_deref().unwrap_or(""));
            need(
                !several || report.contains("{port}"),
                "state or json must contain {port}",
            );
            need(
                !mqtt || !state.contains(['+', '#']),
                "state must be a plain topic with {port}",
            );
        }
        need(
            !mqtt || !self.set.contains(['+', '#']),
            "set must be a plain topic",
        );
        let pointer = self.json.as_deref().is_none_or(|j| j.starts_with('/'));
        need(pointer, "json must start with /, e.g. /ports/{port}");
        errors
    }
}

fn default_poll_ms() -> u64 {
    500
}

fn default_rigctld_listen() -> String {
    "127.0.0.1:4532".into()
}

/// Whether `ip` matches an `allow` entry: an address or an IPv4 network.
pub fn ip_allowed(allow: &[String], ip: std::net::IpAddr) -> bool {
    allow.is_empty() || allow.iter().any(|a| allow_entry(a).is_some_and(|f| f(ip)))
}

fn allow_entry(a: &str) -> Option<impl Fn(std::net::IpAddr) -> bool> {
    use std::net::{IpAddr, Ipv4Addr};
    let (addr, bits) = match a.trim().split_once('/') {
        Some((x, b)) => (x, b.parse::<u32>().ok().filter(|b| *b <= 32)?),
        None => (a.trim(), 32),
    };
    let ip: IpAddr = addr.parse().ok()?;
    if ip.is_ipv6() && bits != 32 {
        return None;
    }
    Some(move |c: IpAddr| match (ip, c) {
        (IpAddr::V4(n), IpAddr::V4(c)) => {
            let mask = if bits == 0 {
                0
            } else {
                u32::MAX << (32 - bits)
            };
            u32::from(n) & mask == u32::from(c) & mask
        }
        (IpAddr::V4(n), IpAddr::V6(c)) => c.to_ipv4_mapped() == Some(n) && bits == 32,
        (IpAddr::V6(n), c) => {
            n == match c {
                IpAddr::V6(c) => c,
                IpAddr::V4(c) => Ipv4Addr::to_ipv6_mapped(&c),
            }
        }
    })
}

fn default_civ_address() -> String {
    "94".into()
}

fn default_civ_controller() -> String {
    "E0".into()
}

fn default_max_power() -> f64 {
    100.0
}

/// A CI-V address written in hex, `94`, `0x94` or `94h`.
pub fn civ_address(text: &str) -> Option<u8> {
    let t = text.trim();
    let t = t
        .strip_prefix("0x")
        .or_else(|| t.strip_prefix("0X"))
        .unwrap_or(t);
    let t = t.trim_end_matches(['h', 'H']);
    u8::from_str_radix(t, 16)
        .ok()
        .filter(|a| *a != 0 && *a < 0xF0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KenwoodDialect {
    /// Kenwood TS-2000 style, used by many transceivers.
    #[default]
    Ts2000,
    /// Thetis / PowerSDR `ZZ` commands.
    Zz,
    /// Yaesu "new CAT" (FTX-1, FT-710, FTDX10, FTDX101, FT-991A, …).
    Yaesu,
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

/// A surface name or a list of names. Written as a plain string when there
/// is only one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Surfaces(pub Vec<String>);

impl Surfaces {
    pub fn one(name: impl Into<String>) -> Self {
        Surfaces(vec![name.into()])
    }
    pub fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|s| s == name)
    }
    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.0.iter()
    }
    /// The first (for rules that were split per surface: the only) name.
    pub fn as_str(&self) -> &str {
        self.0.first().map(String::as_str).unwrap_or("")
    }
}

impl std::fmt::Display for Surfaces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join(", "))
    }
}

impl PartialEq<str> for Surfaces {
    fn eq(&self, other: &str) -> bool {
        self.0.len() == 1 && self.0[0] == other
    }
}

impl PartialEq<&str> for Surfaces {
    fn eq(&self, other: &&str) -> bool {
        self == *other
    }
}

impl Serialize for Surfaces {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0.len() == 1 {
            s.serialize_str(&self.0[0])
        } else {
            self.0.serialize(s)
        }
    }
}

impl<'de> Deserialize<'de> for Surfaces {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum OneOrMany {
            One(String),
            Many(Vec<String>),
        }
        Ok(match OneOrMany::deserialize(d)? {
            OneOrMany::One(s) => Surfaces(vec![s]),
            OneOrMany::Many(v) if !v.is_empty() => Surfaces(v),
            OneOrMany::Many(_) => {
                return Err(serde::de::Error::custom("surface: the list is empty"))
            }
        })
    }
}

/// Input matcher. Exactly one of `note`, `cc`, `pitch_bend`, `program` for
/// MIDI, or `control` for a web panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// One surface name, or a list: `surface: [xtouch_usb, xtouch_eth]`.
    pub surface: Surfaces,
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
    /// Name of a control on a web panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<String>,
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
        /// How the controller sends the movement; not used (and not needed)
        /// for web panels.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        encoding: Option<RelativeEncoding>,
    },
    /// A `selector` on a web panel; `{value}` in the action is the choice.
    Choice {},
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
        "NFM" | "WFM" | "C4FM" | "C4FMW" => "FM".into(),
        "RTTYL" | "RTTYU" => "RTTY".into(),
        "AMN" => "AM".into(),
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
        /// Key whose number replaces the slow (minimum) step of every mode,
        /// e.g. `radio.thetis_cat.tune_step` = the tune step set in Thetis.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_from: Option<String>,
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
    /// Switch a selector (see [`Profile::selectors`]): `to: next` (default),
    /// `prev`, or one of its choices, e.g. `{ select: { name: radio, to: ftx1 } }`.
    Select {
        #[serde(default = "default_selector")]
        name: String,
        #[serde(default = "default_select_to")]
        to: String,
    },
}

fn default_selector() -> String {
    "radio".into()
}
fn default_select_to() -> String {
    "next".into()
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
    /// Only active while this condition holds, e.g. `var.shift`; rules with
    /// opposite conditions can share one LED or display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    pub output: FeedbackOutput,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackOutput {
    /// One surface name, or a list; the rule is shown on each of them.
    pub surface: Surfaces,
    /// Name of a control on a web panel. It shows the key or text; `led`
    /// adds conditions (`on_when`, `blink_when`) and `fader` a curve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<String>,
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

/// Remove `enabled:` from every surface and endpoint and return the names
/// of those switched off (`enabled: false`).
fn take_disabled(value: &mut serde_yaml_ng::Value) -> Result<BTreeSet<String>, String> {
    let mut off = BTreeSet::new();
    for section in ["surfaces", "endpoints"] {
        let Some(map) = value.get_mut(section).and_then(|v| v.as_mapping_mut()) else {
            continue;
        };
        for (name, entry) in map.iter_mut() {
            let name = name.as_str().unwrap_or_default().to_string();
            let Some(e) = entry.as_mapping_mut() else {
                continue;
            };
            if let Some(v) = e.remove("enabled") {
                match v.as_bool() {
                    Some(true) => {}
                    Some(false) => {
                        off.insert(name);
                    }
                    None => return Err(format!("{name}: enabled must be true or false")),
                }
            }
        }
    }
    Ok(off)
}

impl Profile {
    pub fn from_yaml(text: &str) -> Result<Self, ConfigError> {
        // Single-key maps (`{ step: {...} }`) select enum variants, which
        // reads more naturally than YAML tags.
        // Parsing into a plain value first rejects duplicate keys (YAML
        // would otherwise keep only the last of two surfaces with one name).
        let mut value = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(text)?;
        let version = profile_version(&value)?;
        // Merge keys (`<<: *anchor`), an older format and `enabled:` all need
        // the value; reading it loses line numbers in errors, so only then.
        let p: Profile =
            if version < PROFILE_VERSION || text.contains("<<:") || text.contains("enabled") {
                if text.contains("<<:") {
                    value.apply_merge()?;
                }
                if version < PROFILE_VERSION {
                    // An older format: update it step by step.
                    migrate(&mut value, version, MIGRATIONS).map_err(ConfigError::Invalid)?;
                }
                let disabled = take_disabled(&mut value).map_err(ConfigError::Invalid)?;
                let mut p: Profile =
                    serde_yaml_ng::with::singleton_map_recursive::deserialize(value)?;
                if version < PROFILE_VERSION {
                    p.version = Some(PROFILE_VERSION);
                }
                p.disabled = disabled;
                p
            } else {
                let de = serde_yaml_ng::Deserializer::from_str(text);
                serde_yaml_ng::with::singleton_map_recursive::deserialize(de)?
            };
        p.validate()?;
        Ok(p)
    }

    /// Whether a surface or endpoint is switched on.
    pub fn is_enabled(&self, name: &str) -> bool {
        !self.disabled.contains(name)
    }

    /// The panel control a mapping or feedback rule names on this surface.
    /// `None` for other surfaces, which do not take a control name.
    pub(crate) fn panel_control(
        &self,
        surface: &str,
        control: Option<&str>,
    ) -> Result<Option<&PanelControl>, String> {
        match (self.surfaces.get(surface), control) {
            (Some(Surface::Web { controls, .. }), Some(c)) => controls
                .get(c)
                .map(Some)
                .ok_or_else(|| format!("panel '{surface}' has no control '{c}'")),
            (Some(Surface::Web { .. }), None) => Err(format!(
                "'{surface}' is a web panel: give `control: <name>`"
            )),
            (Some(_), Some(_)) => Err(format!(
                "'{surface}' is not a web panel, `control` does not work there"
            )),
            _ => Ok(None),
        }
    }

    fn check_panels(&self, errors: &mut Vec<String>) {
        for (name, s) in &self.surfaces {
            let Surface::Web {
                grid,
                controls,
                layouts,
                ..
            } = s
            else {
                continue;
            };
            if !(1..=48).contains(&grid.columns) {
                errors.push(format!("panel {name}: grid columns must be 1..48"));
            }
            for (screen, l) in layouts {
                let screen = format!("panel {name}: {screen:?} layout").to_lowercase();
                if !(1..=48).contains(&l.columns) {
                    errors.push(format!("{screen}: columns must be 1..48"));
                }
                for (c, p) in &l.controls {
                    if !controls.contains_key(c) {
                        errors.push(format!("{screen}: the panel has no control '{c}'"));
                    }
                    if p.size.0 == 0
                        || p.size.1 == 0
                        || u32::from(p.at.0) + u32::from(p.size.0) > u32::from(l.columns)
                    {
                        errors.push(format!(
                            "{screen}: control '{c}' does not fit into {} columns",
                            l.columns
                        ));
                    }
                }
            }
            let mut keys = BTreeMap::new();
            for (c, p) in controls {
                let label = format!("panel {name}: control '{c}'");
                if p.kind == PanelControlType::AntennaSwitch {
                    self.check_switch(&label, p, errors);
                } else if !p.rows.is_empty() || p.off.is_some() || p.shared {
                    errors.push(format!(
                        "{label}: only an antenna_switch has `rows`, `off` and `shared`"
                    ));
                }
                if p.kind == PanelControlType::AntennaSwitch {
                    // checked above
                } else if p.kind == PanelControlType::Selector {
                    if p.choices.is_empty() {
                        errors.push(format!("{label}: a selector needs `choices`"));
                    }
                } else if !p.choices.is_empty() {
                    errors.push(format!("{label}: only a selector has `choices`"));
                }
                if !p.names.is_empty() && p.names.len() != p.choices.len() {
                    errors.push(format!("{label}: `names` needs one name for each choice"));
                }
                if p.hotkey.is_some()
                    && !matches!(p.kind, PanelControlType::Button | PanelControlType::Switch)
                {
                    errors.push(format!("{label}: only buttons and switches have a hotkey"));
                }
                if (p.key_up.is_some() || p.key_down.is_some())
                    && !matches!(
                        p.kind,
                        PanelControlType::Frequency
                            | PanelControlType::Knob
                            | PanelControlType::Fader
                            | PanelControlType::Selector
                    )
                {
                    errors.push(format!(
                        "{label}: only frequency, knob, fader and selector have key_up and key_down"
                    ));
                }
                for k in [&p.hotkey, &p.key_up, &p.key_down].into_iter().flatten() {
                    if let Some(other) = keys.insert(k.to_lowercase(), c) {
                        errors.push(format!("{label}: hotkey {k} already belongs to '{other}'"));
                    }
                }
                if p.size.0 == 0 || p.size.1 == 0 {
                    errors.push(format!("{label}: size must be at least [1, 1]"));
                }
                if u32::from(p.at.0) + u32::from(p.size.0) > u32::from(grid.columns) {
                    errors.push(format!(
                        "{label}: reaches past the {} grid columns",
                        grid.columns
                    ));
                }
                if p.range
                    .is_some_and(|(lo, hi)| lo == hi || !lo.is_finite() || !hi.is_finite())
                {
                    errors.push(format!("{label}: range needs two different numbers"));
                }
            }
        }
    }

    fn check_switch(&self, label: &str, p: &PanelControl, errors: &mut Vec<String>) {
        if p.choices.is_empty() || p.rows.is_empty() {
            errors.push(format!(
                "{label}: an antenna_switch needs `choices` (the antennas) and `rows` (the radios)"
            ));
        }
        for (i, c) in p.choices.iter().enumerate() {
            if p.choices[..i].contains(c) || p.off.as_ref() == Some(c) {
                errors.push(format!("{label}: the value {c} is there twice"));
            }
        }
        for (i, r) in p.rows.iter().enumerate() {
            let row = format!("{label}: row '{}'", r.name);
            if r.key.trim().is_empty() {
                errors.push(format!("{row} needs a key"));
            } else if p.rows[..i].iter().any(|o| o.key == r.key) {
                errors.push(format!("{row} needs its own key"));
            }
            if crate::engine::is_tx_key(&r.key) {
                errors.push(format!("{row}: {} would transmit", r.key));
            }
            if let Some(radio) = &r.radio {
                if !self.has_radio(radio) {
                    errors.push(format!("{row}: there is no radio '{radio}'"));
                }
            }
        }
    }

    /// Whether this endpoint or `$selector` exists.
    fn has_radio(&self, radio: &str) -> bool {
        match radio.strip_prefix('$') {
            Some(s) => self.selectors.contains_key(s),
            None => self.endpoints.contains_key(radio),
        }
    }

    fn check_antenna_ports(&self, errors: &mut Vec<String>) {
        for (name, p) in &self.antenna_ports {
            let label = format!("antenna port '{name}'");
            if p.key.trim().is_empty() {
                errors.push(format!("{label} needs the key that switches it"));
            }
            if crate::engine::is_tx_key(&p.key) {
                errors.push(format!("{label}: {} would transmit", p.key));
            }
            if !self.has_radio(&p.radio) {
                errors.push(format!("{label}: there is no radio '{}'", p.radio));
            }
        }
    }

    /// Cross-checks references between sections.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut errors = Vec::new();
        if self.iaru_region.is_some_and(|r| !(1..=3).contains(&r)) {
            errors.push("iaru_region must be 1, 2 or 3".into());
        }
        self.check_antenna_ports(&mut errors);
        errors.extend(self.memories.iter().filter_map(|(n, m)| m.check(n).err()));
        for (i, m) in self.mappings.iter().enumerate() {
            let label = m
                .name
                .clone()
                .unwrap_or_else(|| format!("mapping #{}", i + 1));
            for sf in m.input.surface.iter() {
                if !self.surfaces.contains_key(sf) {
                    errors.push(format!("{label}: unknown surface '{sf}'"));
                }
            }
            let kinds = [
                m.input.note.is_some(),
                m.input.cc.is_some(),
                m.input.pitch_bend,
                m.input.program.is_some(),
                m.input.control.is_some(),
            ]
            .iter()
            .filter(|b| **b)
            .count();
            if kinds != 1 {
                errors.push(format!(
                    "{label}: input needs exactly one of note, cc, pitch_bend, program (or control, for a web panel)"
                ));
            }
            for sf in m.input.surface.iter() {
                match self.panel_control(sf, m.input.control.as_deref()) {
                    Err(e) => errors.push(format!("{label}: {e}")),
                    Ok(Some(c)) if !c.kind.is_input() => errors.push(format!(
                        "{label}: control '{}' only shows something, it cannot be operated",
                        m.input.control.as_deref().unwrap_or_default()
                    )),
                    Ok(Some(c)) if !c.kind.accepts(&m.control) => errors.push(format!(
                        "{label}: control '{}' does not fit this mapping: use kind button for buttons and switches, absolute for faders, relative for frequency displays, either of the two for knobs, choice for selectors, band maps and memories",
                        m.input.control.as_deref().unwrap_or_default()
                    )),
                    Ok(_) => {}
                }
            }
            if matches!(m.control, Control::Relative { encoding: None })
                && m.input.control.is_none()
            {
                errors.push(format!("{label}: a relative control needs its encoding"));
            }
            if let Some(ch) = m.input.channel {
                if !(1..=16).contains(&ch) {
                    errors.push(format!("{label}: channel must be 1..16"));
                }
            }
            self.check_action(&label, &m.action, &mut errors);
            if let Some(w) = &m.when {
                self.check_vars(&label, w, &mut errors);
                check_formula(&label, w, &mut errors);
            }
        }
        self.check_panels(&mut errors);
        for (name, choices) in &self.selectors {
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                errors.push(format!(
                    "selectors: '{name}': use letters, digits, '_' and '-'"
                ));
            }
            if choices.is_empty() {
                errors.push(format!("selectors: {name} needs at least one choice"));
            }
        }
        for (name, e) in &self.endpoints {
            if let Endpoint::Tci { commands, .. }
            | Endpoint::Rigctld { commands, .. }
            | Endpoint::Kenwood { commands, .. } = e
            {
                if let Err(err) = CommandSet::compile(commands) {
                    errors.push(format!("endpoint {name}: commands: {err}"));
                }
            }
            if let Endpoint::Icom {
                address,
                serial,
                civ_address: a,
                controller,
                ..
            } = e
            {
                for (what, v) in [("civ_address", a), ("controller", controller)] {
                    if civ_address(v).is_none() {
                        errors.push(format!(
                            "endpoint {name}: {what} '{v}' is not a CI-V address (hex, e.g. 94)"
                        ));
                    }
                }
                if address.is_none() == serial.is_none() {
                    errors.push(format!(
                        "endpoint {name}: give either `address` (TCP) or `serial`"
                    ));
                }
            }
        }
        for f in &self.feedback {
            for sf in f.output.surface.iter() {
                if !self.surfaces.contains_key(sf) {
                    errors.push(format!("feedback: unknown surface '{sf}'"));
                }
            }
            for sf in f.output.surface.iter() {
                if let Err(e) = self.panel_control(sf, f.output.control.as_deref()) {
                    errors.push(format!("feedback: {e}"));
                }
            }
            if f.key.is_none() == f.text.is_none() {
                errors.push("feedback: needs exactly one of key or text".into());
            }
            let led = f.output.led.as_ref();
            let texts = [
                f.key.as_ref(),
                f.text.as_ref(),
                f.when.as_ref(),
                led.and_then(|l| l.on_when.as_ref()),
                led.and_then(|l| l.blink_when.as_ref()),
            ];
            for t in texts.into_iter().flatten() {
                self.check_vars("feedback", t, &mut errors);
                check_formula("feedback", t, &mut errors);
            }
            if let Some(t) = &f.text {
                if let Err(e) = crate::expr::check_template(t) {
                    errors.push(format!("feedback: formula in '{t}': {e}"));
                }
            }
        }
        for (i, r) in self.sync.iter().enumerate() {
            let label = format!("sync #{}", i + 1);
            let one_way = r.from.is_some() || r.to.is_some();
            if one_way && !r.keys.is_empty() {
                errors.push(format!("{label}: use either from/to or keys, not both"));
            } else if one_way && (r.from.is_none() || r.to.is_none()) {
                errors.push(format!("{label}: needs both from and to"));
            } else if !one_way && r.keys.len() < 2 {
                errors.push(format!("{label}: keys needs at least two keys"));
            }
            for (src, targets) in r.routes() {
                for k in std::iter::once(&src).chain(targets.iter()) {
                    if k.ends_with(".tx.ptt") || k.ends_with(".tx.tune") {
                        errors.push(format!("{label}: {k} cannot be synced (transmit)"));
                    }
                }
                if targets.contains(&src) {
                    errors.push(format!("{label}: {src} is copied to itself"));
                }
            }
            if let Some(f) = &r.formula {
                if !r.keys.is_empty() {
                    errors.push(format!(
                        "{label}: a formula works one way only; use from/to (and a second rule for the way back)"
                    ));
                }
                if crate::formula::is_formula(f) {
                    check_formula(&label, f, &mut errors);
                } else {
                    errors.push(format!(
                        "{label}: formula must start with '=', e.g. \"= value + 1000\""
                    ));
                }
            }
            if let Some(w) = &r.when {
                check_formula(&label, w, &mut errors);
            }
        }
        for (i, a) in self.automations.iter().enumerate() {
            let label = a.label(i);
            if a.actions.is_empty() {
                errors.push(format!("{label}: `do` has no actions"));
            }
            for e in a.actions.iter().filter_map(automation_action_error) {
                errors.push(format!("{label}: {e}"));
            }
            self.check_vars("automation", &a.on, &mut errors);
            if let Some(w) = &a.when {
                self.check_vars("automation", w, &mut errors);
                check_formula(&label, w, &mut errors);
            }
            for act in &a.actions {
                if let Action::Set { value: Some(v), .. } = act {
                    check_formula(&label, v, &mut errors);
                }
            }
        }
        if let Some(t) = self.safety.ptt_timeout_s {
            if t <= 0.0 {
                errors.push("safety: ptt_timeout_s must be above 0".into());
            }
        }
        if let Some(d) = self.safety.max_drive {
            if !(0.0..=100.0).contains(&d) {
                errors.push("safety: max_drive must be 0..100".into());
            }
        }
        let mut proxy_ports: BTreeMap<String, &str> = BTreeMap::new();
        for (name, e) in &self.endpoints {
            if let Endpoint::RigctldServer {
                listen,
                radio,
                allow,
                ..
            } = e
            {
                let label = format!("endpoint {name}");
                if listen.parse::<std::net::SocketAddr>().is_err() {
                    errors.push(format!(
                        "{label}: listen must be an address and port, e.g. 127.0.0.1:4532"
                    ));
                }
                let port = listen.rsplit(':').next().unwrap_or("").to_string();
                if let Some(other) = proxy_ports.get(&port) {
                    errors.push(format!(
                        "{label}: port {port} is already used by endpoint {other}"
                    ));
                } else {
                    proxy_ports.insert(port, name);
                }
                if radio.trim().is_empty() {
                    errors.push(format!("{label}: radio is missing"));
                } else if !radio.starts_with('$') {
                    match self.endpoints.get(radio) {
                        None => errors.push(format!("{label}: unknown radio '{radio}'")),
                        Some(Endpoint::RigctldServer { .. }) => {
                            errors.push(format!("{label}: radio '{radio}' is itself a server"))
                        }
                        _ => {}
                    }
                }
                for a in allow {
                    if allow_entry(a).is_none() {
                        errors.push(format!(
                            "{label}: allow entry '{a}' is not an address or IPv4 network"
                        ));
                    }
                }
            }
        }
        for (name, e) in &self.endpoints {
            if let Endpoint::AntennaSwitch(s) = e {
                let label = format!("endpoint {name}");
                errors.extend(s.check().iter().map(|e| format!("{label}: {e}")));
                for r in s.ports.iter().filter(|r| !r.is_empty()) {
                    if r == name || !self.has_radio(r) {
                        errors.push(format!("{label}: there is no radio '{r}'"));
                    }
                }
            }
        }
        // A poll's name becomes part of a key: catch a path typed in its place.
        for (name, e) in &self.endpoints {
            if let Endpoint::Http { poll, .. } = e {
                for p in poll {
                    if p.name.is_empty()
                        || !p
                            .name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
                    {
                        errors.push(format!(
                            "endpoint {name}: read value name '{}' must be a plain name (letters, digits, _ - .), not a path; the line is: name path [json pointer] [every ms]",
                            p.name
                        ));
                    }
                }
            }
        }
        for (name, e) in &self.endpoints {
            if let Endpoint::DxCluster { address, call, .. } = e {
                if !crate::dxcluster::is_call(call) {
                    errors.push(format!("endpoint {name}: call must be your callsign"));
                }
                let port = address.rsplit_once(':').map(|(_, p)| p.parse::<u16>());
                if !matches!(port, Some(Ok(_))) {
                    errors.push(format!("endpoint {name}: address must be host:port"));
                }
            }
        }
        // Each Wavelog entry needs its own QSY port.
        let mut qsy_ports: BTreeMap<String, &str> = BTreeMap::new();
        for (name, e) in &self.endpoints {
            if let Endpoint::Wavelog { qsy_listen, .. } = e {
                if qsy_listen == "off" {
                    continue;
                }
                let port = qsy_listen.rsplit(':').next().unwrap_or("").to_string();
                if let Some(other) = qsy_ports.get(&port) {
                    errors.push(format!(
                        "endpoint {name}: QSY port {port} is already used by endpoint {other}; give each Wavelog entry its own port"
                    ));
                } else {
                    qsy_ports.insert(port, name);
                }
            }
        }
        for (name, e) in &self.endpoints {
            if let Endpoint::Wavelog {
                url,
                accounts,
                radios,
                ..
            } = e
            {
                let label = format!("endpoint {name}");
                if !url.starts_with("http://") && !url.starts_with("https://") {
                    errors.push(format!("{label}: url must start with http:// or https://"));
                }
                if accounts.is_empty() {
                    errors.push(format!("{label}: needs at least one account"));
                }
                for (a, acc) in accounts {
                    if acc.token.trim().is_empty() {
                        errors.push(format!("{label}: account {a} has no token"));
                    }
                    if a.contains([',', ' ']) {
                        errors.push(format!(
                            "{label}: account name '{a}' may not contain , or spaces"
                        ));
                    }
                }
                for (r, cfg) in radios {
                    if r == name || !self.endpoints.contains_key(r) {
                        errors.push(format!("{label}: radios: unknown endpoint '{r}'"));
                    }
                    for a in &cfg.accounts {
                        if !accounts.contains_key(a) {
                            errors.push(format!("{label}: radio {r}: unknown account '{a}'"));
                        }
                    }
                    if let Some(p) = &cfg.power {
                        check_formula(&format!("{label}: radio {r}: power"), p, &mut errors);
                    }
                }
            }
            if let Endpoint::Mqtt {
                bridge: Some(b), ..
            } = e
            {
                let t = b.topic.trim_matches('/');
                if t.is_empty() || t.contains(['+', '#']) {
                    errors.push(format!(
                        "endpoint {name}: bridge.topic must be a plain topic like 'shackhub'"
                    ));
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ConfigError::Invalid(errors.join("\n")))
        }
    }

    /// `$name` must name a selector.
    fn check_vars(&self, label: &str, text: &str, errors: &mut Vec<String>) {
        for v in crate::expr::selector_vars(text) {
            if !self.selectors.contains_key(&v) {
                errors.push(format!(
                    "{label}: '${v}' is not a selector; add `selectors: {{ {v}: [...] }}`"
                ));
            }
        }
    }

    fn check_action(&self, label: &str, a: &Action, errors: &mut Vec<String>) {
        if let Action::Set { value: Some(v), .. } = a {
            check_formula(label, v, errors);
        }
        match a {
            Action::Set { key, .. } | Action::Toggle(key) | Action::Cycle { key, .. } => {
                self.check_vars(label, key, errors)
            }
            Action::Step {
                key,
                mode_key,
                min_from,
                ..
            } => {
                for k in [Some(key), mode_key.as_ref(), min_from.as_ref()]
                    .into_iter()
                    .flatten()
                {
                    self.check_vars(label, k, errors);
                }
            }
            Action::Select { name, to } => match self.selectors.get(name) {
                None => errors.push(format!(
                    "{label}: select: no selector '{name}' (add it under `selectors:`)"
                )),
                Some(list)
                    if !matches!(to.as_str(), "next" | "prev" | "previous" | "{value}")
                        && !list.iter().any(|c| c == to) =>
                {
                    errors.push(format!(
                        "{label}: select: '{to}' is not one of {name}: {}",
                        list.join(", ")
                    ))
                }
                _ => {}
            },
            _ => {}
        }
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
            if ep.contains('$') {
                self.check_vars(label, ep, errors);
            } else if !self.endpoints.contains_key(ep) {
                errors.push(format!("{label}: unknown endpoint '{ep}'"));
            }
        }
    }
}

/// A text that starts with `=` must be a valid formula.
fn check_formula(label: &str, text: &str, errors: &mut Vec<String>) {
    if crate::formula::is_formula(text) {
        if let Err(e) = crate::formula::check(text) {
            errors.push(format!("{label}: formula '{}': {e}", text.trim()));
        }
    }
}

/// The `version:` of a profile value: 1 when missing; an error when it is
/// newer than this build understands.
fn profile_version(v: &serde_yaml_ng::Value) -> Result<u32, ConfigError> {
    let Some(x) = v.get("version") else {
        return Ok(1);
    };
    let n = x
        .as_u64()
        .filter(|n| *n >= 1)
        .ok_or_else(|| ConfigError::Invalid("version: must be a whole number from 1".into()))?;
    if n > PROFILE_VERSION as u64 {
        return Err(ConfigError::Invalid(format!(
            "this profile is format version {n}, made by a newer ShackHub; this one reads up to version {PROFILE_VERSION}. Please update ShackHub."
        )));
    }
    Ok(n as u32)
}

/// Run the steps from `from` up to the newest version.
fn migrate(value: &mut serde_yaml_ng::Value, from: u32, steps: &[Migration]) -> Result<(), String> {
    for (i, step) in steps.iter().enumerate().skip(from as usize - 1) {
        step(value).map_err(|e| format!("updating the profile from version {}: {e}", i + 1))?;
    }
    if let Some(m) = value.as_mapping_mut() {
        m.insert("version".into(), (steps.len() as u64 + 1).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_profile_parses() {
        let text = include_str!("../../../examples/thetis-xtouch-one.yaml");
        let p = Profile::from_yaml(text).expect("example must be valid");
        assert!(!p.mappings.is_empty());
        let text = include_str!("../../../examples/two-radios-xtouch-one.yaml");
        let p = Profile::from_yaml(text).expect("example must be valid");
        assert_eq!(p.selectors["radio"], ["thetis", "ftx1"]);
    }

    #[test]
    fn antenna_switches_are_checked() {
        let check = |more: &str| {
            let y = format!("endpoints:\n  sdr: {{ kind: tci, url: \"ws://x\" }}\n  sw: {{ kind: antenna_switch, antennas: [A, B], {more} }}\n");
            Profile::from_yaml(&y).map_or_else(|e| e.to_string(), |_| String::new())
        };
        let two = r#"url: "mqtt://x", ports: [sdr, ""]"#;
        assert_eq!(check(&format!(r#"{two}, set: "a/{{port}}""#)), "");
        assert_eq!(
            check(r#"url: "http://x", ports: [sdr], set: "/{antenna}", state: "/s""#),
            ""
        );
        for (more, why) in [
            (format!(r#"{two}, set: "a""#), "must contain {port}"),
            (
                format!(r#"{two}, set: "a/{{port}}", state: "s""#),
                "state or json",
            ),
            (
                format!(r#"{two}, set: "a/{{port}}", state: "+/{{port}}""#),
                "plain topic",
            ),
            (
                r#"url: "http://x", ports: [sdr], set: "/on""#.into(),
                "{antenna} or {name}",
            ),
            (
                r#"url: "mqtt://x", ports: [ftx], set: "a""#.into(),
                "no radio 'ftx'",
            ),
            (r#"url: "x", ports: [], set: "a""#.into(), "url must start"),
        ] {
            assert!(check(&more).contains(why), "{more}: {}", check(&more));
        }
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let err = Profile::from_yaml(
            "name: x\nsurfaces:\n  a: { kind: midi, port: p }\n  a: { kind: midi, port: q }\n",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("duplicate"), "{err}");
    }

    #[test]
    fn surface_lists() {
        let p = Profile::from_yaml(
            r#"name: x
surfaces:
  a: { kind: midi, port: p }
  b: { kind: midi, port: q }
mappings:
  - input: { surface: [a, b], cc: 1 }
    control: { kind: button }
    action: { toggle: var.x }
feedback:
  - key: var.x
    output: { surface: [a, b], led: { cc: 1 } }
"#,
        )
        .unwrap();
        assert!(p.mappings[0].input.surface.contains("b"));
        let err = Profile::from_yaml(
            "name: x\nsurfaces:\n  a: { kind: midi, port: p }\nmappings:\n  - input: { surface: [a, c], cc: 1 }\n    control: { kind: button }\n    action: { toggle: var.x }\n",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("unknown surface 'c'"), "{err}");
    }

    #[test]
    fn merge_keys_reuse_a_block() {
        let p = Profile::from_yaml(
            r#"
name: t
surfaces: { x: { kind: midi, port: X } }
mappings:
  - input: { surface: x, cc: 1 }
    control: { kind: relative, encoding: twos_complement }
    action: { step: &s { key: "radio.r.rx1.vfo.a.freq", base: 10, snap: true } }
  - input: { surface: x, cc: 2 }
    control: { kind: relative, encoding: twos_complement }
    action: { step: { <<: *s, key: "radio.r.rx1.vfo.b.freq" } }
"#,
        )
        .unwrap();
        match &p.mappings[1].action {
            Action::Step { key, snap, .. } => {
                assert_eq!(key, "radio.r.rx1.vfo.b.freq");
                assert!(*snap);
            }
            _ => panic!(),
        }
    }

    #[test]
    fn wavelog_qsy_ports_must_differ() {
        let y = |second: &str| {
            format!(
                r#"
endpoints:
  rig: {{ kind: tci, url: "ws://127.0.0.1:50001" }}
  wl1: {{ kind: wavelog, url: "https://a.org", accounts: {{ me: {{ token: x }} }}, radios: {{ rig: {{ accounts: [me] }} }} }}
  wl2: {{ kind: wavelog, url: "https://b.org", accounts: {{ me: {{ token: y }} }}, radios: {{ rig: {{ accounts: [me] }} }}{second} }}
"#
            )
        };
        let err = Profile::from_yaml(&y("")).unwrap_err().to_string();
        assert!(
            err.contains("QSY port 54321 is already used by endpoint wl1"),
            "{err}"
        );
        assert!(Profile::from_yaml(&y(", qsy_listen: \"127.0.0.1:54322\"")).is_ok());
        assert!(Profile::from_yaml(&y(", qsy_listen: \"off\"")).is_ok());
    }

    #[test]
    fn profile_versions() {
        // No version: format 1, as all profiles before versioning.
        assert!(Profile::from_yaml("name: a").is_ok());
        assert!(Profile::from_yaml("version: 1\nname: a").is_ok());
        let err = Profile::from_yaml("version: 99\nname: a")
            .unwrap_err()
            .to_string();
        assert!(err.contains("newer ShackHub"), "{err}");
        assert!(Profile::from_yaml("version: 0").is_err());
    }

    #[test]
    fn migrations_run_in_order() {
        fn rename(v: &mut serde_yaml_ng::Value) -> Result<(), String> {
            let m = v.as_mapping_mut().ok_or("not a map")?;
            if let Some(x) = m.remove("title") {
                m.insert("name".into(), x);
            }
            Ok(())
        }
        fn shout(v: &mut serde_yaml_ng::Value) -> Result<(), String> {
            let n = v
                .get("name")
                .and_then(|n| n.as_str())
                .ok_or("no name")?
                .to_uppercase();
            v.as_mapping_mut().unwrap().insert("name".into(), n.into());
            Ok(())
        }
        let mut v: serde_yaml_ng::Value = serde_yaml_ng::from_str("title: shack").unwrap();
        migrate(&mut v, 1, &[rename, shout]).unwrap();
        assert_eq!(v.get("name").unwrap().as_str(), Some("SHACK"));
        assert_eq!(v.get("version").unwrap().as_u64(), Some(3));
        // From version 2 only the second step runs.
        let mut v: serde_yaml_ng::Value = serde_yaml_ng::from_str("name: shack").unwrap();
        migrate(&mut v, 2, &[rename, shout]).unwrap();
        assert_eq!(v.get("name").unwrap().as_str(), Some("SHACK"));
    }

    #[test]
    fn rigctld_server_checks() {
        let base = r#"
name: t
surfaces: {}
endpoints:
  rig: { kind: rigctld, address: "127.0.0.1:4532" }
  proxy: { kind: rigctld_server, listen: "127.0.0.1:4540", radio: rig, allow: ["192.168.1.0/24", "::1"] }
mappings: []
"#;
        assert!(Profile::from_yaml(base).is_ok());
        let bad = base
            .replace("radio: rig", "radio: nope")
            .replace("192.168.1.0/24", "192.168.1.0/40");
        let err = Profile::from_yaml(&bad).unwrap_err().to_string();
        assert!(err.contains("unknown radio 'nope'"), "{err}");
        assert!(err.contains("allow entry"), "{err}");
        // A selector variable is fine.
        assert!(Profile::from_yaml(&base.replace("radio: rig", "radio: $radio")).is_ok());
    }

    #[test]
    fn allow_lists() {
        let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
        let allow = vec!["192.168.1.0/24".to_string(), "10.0.0.5".into()];
        assert!(ip_allowed(&allow, ip("192.168.1.77")));
        assert!(ip_allowed(&allow, ip("10.0.0.5")));
        assert!(ip_allowed(&allow, ip("::ffff:10.0.0.5")));
        assert!(!ip_allowed(&allow, ip("192.168.2.1")));
        assert!(ip_allowed(&[], ip("8.8.8.8")));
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

    #[test]
    fn http_poll_name_must_not_be_a_path() {
        let y = |name: &str| {
            format!(
                "name: t\nendpoints:\n  home: {{ kind: http, base_url: \"http://x\", poll: [{{ name: \"{name}\", path: /0/value }}] }}\nmappings: []\n"
            )
        };
        let err = Profile::from_yaml(&y("/admin/item.json?item_path=A.B")).unwrap_err();
        assert!(err.to_string().contains("must be a plain name"), "{err}");
        assert!(Profile::from_yaml(&y("licht3")).is_ok());
    }

    #[test]
    fn switched_off_devices() {
        let p = Profile::from_yaml(
            "surfaces:\n  a: { kind: midi, port: A, enabled: false }\n  b: { kind: midi, port: B, enabled: true }\nendpoints:\n  r: { kind: tci, url: \"ws://x\", enabled: false }\nmappings:\n  - input: { surface: a, cc: 1 }\n    control: { kind: button }\n    action: { set: { key: radio.r.volume, value: \"1\" } }\n",
        )
        .unwrap();
        assert!(!p.is_enabled("a") && p.is_enabled("b") && !p.is_enabled("r"));
        assert_eq!(p.surfaces.len(), 2);
        let e = Profile::from_yaml("surfaces:\n  a: { kind: midi, port: A, enabled: maybe }\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("true or false"), "{e}");
    }
}
