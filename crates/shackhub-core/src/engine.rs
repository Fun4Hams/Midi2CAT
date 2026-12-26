// SPDX-License-Identifier: GPL-3.0-or-later
//! The mapping engine: MIDI in → actions → state changes → feedback.
//!
//! The engine is pure logic. It is fed MIDI messages, state updates from
//! endpoints and clock ticks, and returns [`Effect`]s for the I/O layer to
//! carry out. Times are monotonic milliseconds supplied by the caller,
//! which makes the engine fully testable.

use crate::antenna_lock::{Lock, Verdict};
use crate::config::mode_family;
use crate::config::{
    Action, ButtonMode, Control, Endpoint, Feedback, Input, Mapping, MqttBridge, PanelControlType,
    PressType, Profile, Surface, Surfaces,
};
use crate::curve::{Takeover, TakeoverState};
#[cfg(test)]
use crate::encoder::StepRange;
use crate::encoder::{snap, AccelerationConfig, Accelerator, RelativeDecoder};
use crate::expr::{
    condition_keys, eval_condition, format_value, render_template, resolve_vars, selector_vars,
    template_keys,
};
use crate::midi::MidiMessage;
use crate::state::{StateStore, Value};
use crate::streamdeck;
use crate::xtouch::{self, LcdColor};
use std::collections::{HashMap, HashSet};

/// Something the I/O layer has to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// Send raw MIDI bytes to a surface.
    Midi { surface: String, bytes: Vec<u8> },
    /// Set a canonical key on an endpoint (`key` is the full state key).
    Set {
        endpoint: String,
        key: String,
        value: Value,
    },
    /// Show something on a control of a web panel: an object with `value`,
    /// `text`, `on`, `blink`, `pos` (0..1) and `color`, as far as they apply.
    Panel {
        surface: String,
        control: String,
        show: serde_json::Value,
    },
    /// Send a raw protocol command to an endpoint.
    Raw { endpoint: String, command: String },
    MqttPublish {
        endpoint: String,
        topic: String,
        payload: String,
        retain: bool,
    },
    Http {
        endpoint: String,
        method: String,
        path: String,
        body: Option<String>,
    },
    /// Something worth showing in the monitor.
    Log(String),
    /// A bridge-internal key (`var.*`, e.g. the selected radio) changed;
    /// nothing to send, but the web UI shows it.
    Local { key: String, value: Value },
}

/// After the engine changes a key, read-backs that differ are ignored for
/// this long, so stale echoes cannot pull a jog wheel or fader back.
pub const ECHO_HOLD_MS: f64 = 300.0;
/// Motor faders are not moved for this long after their own movement.
pub const FADER_HOLD_MS: f64 = 500.0;
const DOUBLE_PRESS_MS: f64 = 350.0;

#[derive(Default)]
struct MappingRt {
    decoder: Option<RelativeDecoder>,
    accel: Option<Accelerator>,
    takeover: TakeoverState,
    pressed_at: Option<f64>,
    long_fired: bool,
    last_press: Option<f64>,
    /// Transmit keys this held button keyed: its release ends exactly
    /// these, also when a selector points to another radio by then.
    keyed: Vec<String>,
}

/// What a control on a web panel sends.
#[derive(Debug, Clone, PartialEq)]
pub enum PanelInput {
    Press(bool),
    /// Position of a fader or knob, 0..1.
    Value(f64),
    /// Steps of a knob, positive = up.
    Turn(i32),
    /// Change the value by exactly this much, e.g. one digit of a frequency.
    Add(f64),
    /// One of a selector's choices.
    Choose(String),
}

/// What the matched control delivered.
#[derive(Debug, Clone, Copy, Default)]
struct Hit {
    raw: u8,
    norm: f64,
    pressed: Option<bool>,
    /// Steps, from a control that needs no decoding.
    ticks: Option<i32>,
    add: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Ctx {
    pressed: bool,
    value: Option<f64>,
    ticks: i32,
    /// `step`: change by this instead of ticks × step size.
    add: Option<f64>,
    now: f64,
}

struct FeedbackRt {
    rule: Feedback,
    deps: Vec<String>,
}

pub struct Engine {
    profile: Profile,
    state: StateStore,
    rt: Vec<MappingRt>,
    feedback: Vec<FeedbackRt>,
    local_set_ms: HashMap<String, f64>,
    /// Per sync rule: was its `when` condition true at the last change.
    sync_on: Vec<bool>,
    /// Guards against sync rules feeding each other without end.
    sync_depth: u8,
    /// Which surface last changed a key: only that surface's motor fader is
    /// held back; the same fader on another surface follows at once.
    local_src: HashMap<String, String>,
    /// The surface whose MIDI message is being handled.
    current_surface: Option<String>,
    out_cache: HashMap<String, Vec<u8>>,
    touched: HashSet<(String, u8)>,
    /// Scribble strip colours per surface (MC mode sends all 8 at once).
    strip_colors: std::cell::RefCell<HashMap<String, [u8; 8]>>,
    /// MQTT endpoints that mirror the state store.
    bridges: Vec<BridgeRt>,
    /// PTT/TUNE keys the bridge keyed, and since when.
    keyed_since: HashMap<String, f64>,
    /// False while an input runs that may not key a transmitter.
    tx_allowed: bool,
    /// Something was refused because of that.
    tx_refused: bool,
    /// True while a button is released that was not allowed to transmit:
    /// it must not end somebody else's transmission.
    tx_untouched: bool,
    /// Where each receiver last was on a band: (`radio.x.rx1`, band).
    band_spots: HashMap<(String, &'static str), BandSpot>,
    /// Filters still to be set after a recall: receiver → memory, when.
    late_filters: HashMap<String, (String, f64)>,
    /// Keeps transmitters and antenna switches apart.
    antennas: Lock,
    /// Why the last key was not set, for whoever asked.
    refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct BandSpot {
    hz: f64,
    mode: Option<String>,
}

struct BridgeRt {
    endpoint: String,
    cfg: MqttBridge,
    /// Key → (time, value) of the last message.
    sent: HashMap<String, (f64, Value)>,
    /// Keys that changed while throttled.
    pending: HashSet<String>,
}

/// `radio.x.rx1.band` for `radio.x.rx1.vfo.a.freq` (VFO A sets the band).
fn band_key(key: &str) -> Option<String> {
    let base = key.strip_suffix(".vfo.a.freq")?;
    let rx = base.rsplit('.').next()?;
    (key.starts_with("radio.") && rx.starts_with("rx")).then(|| format!("{base}.band"))
}

/// `radio.x.rx1` for `radio.x.rx1.<name>`.
fn receiver_of<'a>(key: &'a str, name: &str) -> Option<&'a str> {
    let base = key.strip_suffix(name)?.strip_suffix('.')?;
    let rx = base.rsplit('.').next()?;
    (key.starts_with("radio.") && rx.starts_with("rx")).then_some(base)
}

/// How long a radio gets to change its mode before the filter is set.
const FILTER_AFTER_MODE_MS: f64 = 400.0;

/// Where to start on a band nobody has been on yet: a voice frequency that is
/// inside the band in all three IARU regions, or CW where there is no voice.
fn band_start(band: &str) -> Option<(&'static str, f64)> {
    const START: &[(&str, f64)] = &[
        ("2200m", 136_500.0),
        ("630m", 475_000.0),
        ("160m", 1_850_000.0),
        ("80m", 3_700_000.0),
        ("60m", 5_354_000.0),
        ("40m", 7_100_000.0),
        ("30m", 10_120_000.0),
        ("20m", 14_200_000.0),
        ("17m", 18_130_000.0),
        ("15m", 21_250_000.0),
        ("12m", 24_950_000.0),
        ("10m", 28_500_000.0),
        ("6m", 50_150_000.0),
        ("4m", 70_200_000.0),
        ("2m", 144_300_000.0),
        ("70cm", 432_200_000.0),
        ("23cm", 1_296_200_000.0),
    ];
    let want = band.trim().to_ascii_lowercase().replace(' ', "");
    START.iter().find(|(b, _)| *b == want).copied()
}

/// The amateur band of a frequency in Hz, "" outside them. The edges cover
/// all three IARU regions.
pub fn band_of(hz: f64) -> &'static str {
    const BANDS: &[(f64, f64, &str)] = &[
        (135_700.0, 137_800.0, "2200m"),
        (472_000.0, 479_000.0, "630m"),
        (1_800_000.0, 2_000_000.0, "160m"),
        (3_500_000.0, 4_000_000.0, "80m"),
        (5_250_000.0, 5_450_000.0, "60m"),
        (7_000_000.0, 7_300_000.0, "40m"),
        (10_100_000.0, 10_150_000.0, "30m"),
        (14_000_000.0, 14_350_000.0, "20m"),
        (18_068_000.0, 18_168_000.0, "17m"),
        (21_000_000.0, 21_450_000.0, "15m"),
        (24_890_000.0, 24_990_000.0, "12m"),
        (28_000_000.0, 29_700_000.0, "10m"),
        (50_000_000.0, 54_000_000.0, "6m"),
        (70_000_000.0, 71_000_000.0, "4m"),
        (144_000_000.0, 148_000_000.0, "2m"),
        (420_000_000.0, 450_000_000.0, "70cm"),
        (1_240_000_000.0, 1_300_000_000.0, "23cm"),
    ];
    BANDS
        .iter()
        .find(|(lo, hi, _)| (*lo..=*hi).contains(&hz))
        .map_or("", |b| b.2)
}

/// A key that keys the transmitter (PTT or tune).
pub fn is_tx_key(key: &str) -> bool {
    key.starts_with("radio.") && (key.ends_with(".tx.ptt") || key.ends_with(".tx.tune"))
}

/// `radio.x` for a key that keys its transmitter.
fn keyed_radio(key: &str) -> Option<&str> {
    let radio = key
        .strip_suffix(".tx.ptt")
        .or(key.strip_suffix(".tx.tune"))?;
    is_tx_key(key).then_some(radio)
}

fn is_drive_key(key: &str) -> bool {
    key.starts_with("radio.") && (key.ends_with(".tx.drive") || key.ends_with(".tx.tune_drive"))
}

impl Engine {
    pub fn new(profile: Profile) -> Self {
        let antennas = Lock::new(&profile);
        let rt = profile
            .mappings
            .iter()
            .map(|m| {
                let mut r = MappingRt::default();
                if let Control::Relative {
                    encoding: Some(encoding),
                } = &m.control
                {
                    r.decoder = Some(RelativeDecoder::new(encoding.clone()));
                }
                if let Some(cfg) = find_acceleration(&m.action) {
                    r.accel = Some(Accelerator::new(cfg));
                }
                r
            })
            .collect();
        // A rule for several surfaces becomes one rule per surface.
        let feedback = profile
            .feedback
            .iter()
            .flat_map(|f| {
                f.output.surface.iter().map(move |sf| {
                    let mut f = f.clone();
                    f.output.surface = Surfaces::one(sf.clone());
                    f
                })
            })
            .map(|f| {
                let mut deps = Vec::new();
                if let Some(k) = &f.key {
                    deps.push(k.clone());
                }
                if let Some(t) = &f.text {
                    deps.extend(template_keys(t));
                }
                if let Some(cond) = &f.when {
                    deps.extend(condition_keys(cond));
                }
                if let Some(led) = &f.output.led {
                    for cond in [&led.blink_when, &led.on_when].into_iter().flatten() {
                        deps.extend(condition_keys(cond));
                    }
                }
                // `radio.$radio.…` follows the selector: render again when
                // it switches.
                let vars: Vec<String> = deps
                    .iter()
                    .chain(f.when.iter())
                    .flat_map(|d| selector_vars(d))
                    .map(|v| format!("var.{v}"))
                    .collect();
                for v in vars {
                    if !deps.contains(&v) {
                        deps.push(v);
                    }
                }
                FeedbackRt { rule: f, deps }
            })
            .collect();
        let bridges = profile
            .endpoints
            .iter()
            .filter_map(|(name, e)| match e {
                Endpoint::Mqtt {
                    bridge: Some(b), ..
                } => Some(BridgeRt {
                    endpoint: name.clone(),
                    cfg: b.clone(),
                    sent: HashMap::new(),
                    pending: HashSet::new(),
                }),
                _ => None,
            })
            .collect();
        let n_sync = profile.sync.len();
        // Every selector starts at its first choice.
        let mut state = StateStore::default();
        for (name, choices) in &profile.selectors {
            if let Some(first) = choices.first() {
                state.set(format!("var.{name}"), Value::Text(first.clone()));
            }
        }
        // The step size chosen on a web panel starts at "Auto".
        if profile
            .mappings
            .iter()
            .any(|m| matches!(&m.action, Action::Step { min_from: Some(k), .. } if k == "var.step"))
        {
            state.set("var.step", Value::Number(0.0));
        }
        Self {
            bridges,
            keyed_since: HashMap::new(),
            tx_allowed: true,
            tx_refused: false,
            tx_untouched: false,
            band_spots: HashMap::new(),
            late_filters: HashMap::new(),
            antennas,
            refusal: None,
            profile,
            state,
            rt,
            feedback,
            local_set_ms: HashMap::new(),
            sync_on: vec![false; n_sync],
            sync_depth: 0,
            local_src: HashMap::new(),
            current_surface: None,
            out_cache: HashMap::new(),
            strip_colors: Default::default(),
            touched: HashSet::new(),
        }
    }

    pub fn state(&self) -> &StateStore {
        &self.state
    }

    /// Fill in a value without running feedback or actions (used when the
    /// profile is reloaded; call `refresh_all` afterwards).
    pub fn seed_state(&mut self, key: &str, value: Value) {
        self.state.set(key, value);
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Render every feedback rule once (startup, reconnect of a surface).
    pub fn refresh_all(&mut self, surface: Option<&str>, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        for i in 0..self.feedback.len() {
            if surface.is_some_and(|s| self.feedback[i].rule.output.surface != s) {
                continue;
            }
            self.render_feedback(i, now, true, &mut fx);
        }
        fx
    }

    /// A MIDI message arrived from `surface`.
    pub fn handle_midi(&mut self, surface: &str, msg: &MidiMessage, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.track_touch(surface, msg, now, &mut fx);
        self.current_surface = Some(surface.to_string());
        for idx in 0..self.profile.mappings.len() {
            let m = &self.profile.mappings[idx];
            if let Some(hit) = match_input(&m.input, surface, msg) {
                self.run_hit(idx, hit, now, &mut fx);
            }
        }
        self.current_surface = None;
        fx
    }

    /// A control on a web panel was operated.
    pub fn handle_panel(
        &mut self,
        surface: &str,
        control: &str,
        input: PanelInput,
        now: f64,
    ) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.current_surface = Some(surface.to_string());
        for idx in 0..self.profile.mappings.len() {
            let m = &self.profile.mappings[idx];
            if m.input.control.as_deref() != Some(control) || !m.input.surface.contains(surface) {
                continue;
            }
            if let (Control::Choice {}, PanelInput::Choose(choice)) = (&m.control, &input) {
                if !self.offers(surface, control, choice) {
                    continue;
                }
                if let Some(cond) = &m.when {
                    if !eval_condition(&resolve_vars(cond, &self.state), &self.state) {
                        continue;
                    }
                }
                let action = chosen(&m.action, choice);
                let ctx = Ctx {
                    pressed: true,
                    value: choice.parse().ok(),
                    now,
                    ..Default::default()
                };
                self.run_action(idx, &action, ctx, &mut fx);
                continue;
            }
            let hit = match (&m.control, input.clone()) {
                (Control::Button { .. }, PanelInput::Press(p)) => Hit {
                    raw: if p { 127 } else { 0 },
                    norm: if p { 1.0 } else { 0.0 },
                    pressed: Some(p),
                    ..Default::default()
                },
                (Control::Absolute { .. }, PanelInput::Value(v)) if v.is_finite() => Hit {
                    norm: v.clamp(0.0, 1.0),
                    ..Default::default()
                },
                (Control::Relative { .. }, PanelInput::Turn(n)) => Hit {
                    ticks: Some(n),
                    ..Default::default()
                },
                (Control::Relative { .. }, PanelInput::Add(x)) if x.is_finite() && x != 0.0 => {
                    Hit {
                        ticks: Some(if x > 0.0 { 1 } else { -1 }),
                        add: Some(x),
                        ..Default::default()
                    }
                }
                _ => continue,
            };
            self.run_hit(idx, hit, now, &mut fx);
        }
        self.current_surface = None;
        fx
    }

    /// Whether a selector has this choice.
    fn offers(&self, surface: &str, control: &str, choice: &str) -> bool {
        let c = self.profile.panel_control(surface, Some(control));
        let Ok(Some(c)) = c else {
            return false;
        };
        match c.kind {
            PanelControlType::BandMap => choice.parse().is_ok_and(|hz| !band_of(hz).is_empty()),
            PanelControlType::Spectrum => choice
                .parse()
                .is_ok_and(|hz: f64| (10_000.0..=300e9).contains(&hz)),
            PanelControlType::Memories => self.profile.memories.contains_key(choice),
            PanelControlType::Rotator => {
                choice == "stop"
                    || choice
                        .parse()
                        .is_ok_and(|deg: f64| (0.0..=360.0).contains(&deg))
            }
            _ => c.choices.iter().any(|x| x == choice),
        }
    }

    /// Run `f` for someone who may (or may not) key a transmitter. Without
    /// that right, keying and raw commands (which could key it, there is no
    /// telling) are left out. Also returns whether something was refused.
    pub fn with_tx_right<T>(&mut self, allowed: bool, f: impl FnOnce(&mut Self) -> T) -> (T, bool) {
        self.tx_allowed = allowed;
        self.tx_refused = false;
        let r = f(self);
        self.tx_allowed = true;
        (r, std::mem::take(&mut self.tx_refused))
    }

    /// Run a mapping whose input matched, if its `when` allows it.
    fn run_hit(&mut self, idx: usize, hit: Hit, now: f64, fx: &mut Vec<Effect>) {
        let m = &self.profile.mappings[idx];
        // The release of a button that is held always counts: SHIFT let go
        // before PTT must not leave the radio transmitting.
        let releases = matches!(m.control, Control::Button { .. })
            && !hit.pressed.unwrap_or(hit.raw >= 64)
            && self.rt[idx].pressed_at.is_some();
        if let Some(cond) = m.when.as_ref().filter(|_| !releases) {
            if !eval_condition(&resolve_vars(cond, &self.state), &self.state) {
                return;
            }
        }
        let m = m.clone();
        self.run_mapping(idx, &m, hit, now, fx);
    }

    /// Run a momentary button's action and keep track of what it keys.
    fn run_momentary(&mut self, idx: usize, action: &Action, ctx: Ctx, fx: &mut Vec<Effect>) {
        if !ctx.pressed && !self.tx_allowed {
            self.tx_untouched = true;
            self.run_action(idx, action, ctx, fx);
            self.tx_untouched = false;
            return;
        }
        let start = fx.len();
        self.run_action(idx, action, ctx, fx);
        let sets = |fx: &[Effect], on: bool| -> Vec<String> {
            fx[start..]
                .iter()
                .filter_map(|e| match e {
                    Effect::Set { key, value, .. } if is_tx_key(key) && value.as_bool() == on => {
                        Some(key.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        if ctx.pressed {
            self.rt[idx].keyed = sets(fx, true);
        } else {
            let done = sets(fx, false);
            for key in std::mem::take(&mut self.rt[idx].keyed) {
                if !done.contains(&key) {
                    self.set_key(&key, Value::Bool(false), ctx.now, fx);
                }
            }
        }
    }

    /// A state update arrived from an endpoint (or from MQTT/HTTP).
    pub fn handle_state(&mut self, key: &str, value: Value, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        // Only numbers are held back: for modes and switches the radio's
        // answer wins (it may e.g. turn "CW" into "CWL").
        if let (Some(t), Value::Number(_)) = (self.local_set_ms.get(key), &value) {
            if now - t < ECHO_HOLD_MS && self.state.get(key) != Some(&value) {
                return fx;
            }
        }
        let known = self.state.get(key).is_some();
        if self.state.set(key, value) {
            self.antenna_reported(key, known, now, &mut fx);
            for (i, m) in self.profile.mappings.iter().enumerate() {
                if action_key(&m.action).is_some_and(|k| resolve_vars(k, &self.state) == key) {
                    self.rt[i].takeover.value_changed_externally();
                }
            }
            self.state_changed(key, now, &mut fx);
        }
        fx
    }

    /// A command arrived from the MQTT bridge of `endpoint`. It is carried
    /// out like a control's action, if the bridge accepts that key.
    pub fn remote_set(&mut self, endpoint: &str, key: &str, value: Value, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        let accepted = self
            .bridges
            .iter()
            .any(|b| b.endpoint == endpoint && b.cfg.accepts(key));
        if !accepted {
            fx.push(Effect::Log(format!(
                "[{endpoint}] command for {key} ignored: not listed in bridge.commands"
            )));
            return fx;
        }
        self.set_key(key, value, now, &mut fx);
        fx
    }

    /// Publish every bridged key of `endpoint` (after it connected).
    pub fn bridge_snapshot(&mut self, endpoint: &str, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        for b in self.bridges.iter_mut().filter(|b| b.endpoint == endpoint) {
            b.pending.clear();
            b.sent.clear();
            for (k, v) in self.state.iter() {
                if bridge_wants(b, k) {
                    publish(b, k, v, now, &mut fx);
                }
            }
        }
        fx
    }

    /// Bridge outputs and safety bookkeeping for a changed key, then
    /// feedback.
    /// Transmitting ended: power and SWR go back to rest. Most radios are
    /// only asked for them while transmitting, so the last reading would stay
    /// on every display. An answer still on its way is held back like an echo.
    fn rest_tx_meters(&mut self, tx_key: &str, now: f64, fx: &mut Vec<Effect>) {
        let Some(tx) = tx_key.strip_suffix("ptt").or(tx_key.strip_suffix("tune")) else {
            return;
        };
        let on = |k: &str| {
            self.state
                .get(&format!("{tx}{k}"))
                .is_some_and(Value::as_bool)
        };
        if on("ptt") || on("tune") {
            return;
        }
        for (meter, rest) in [("power", 0.0), ("power_peak", 0.0), ("swr", 1.0)] {
            let k = format!("{tx}meter.{meter}");
            if self.state.get(&k).is_some() {
                self.local_set_ms.insert(k.clone(), now);
                if self.state.set(&k, Value::Number(rest)) {
                    self.state_changed(&k, now, fx);
                }
            }
        }
    }

    fn state_changed(&mut self, key: &str, now: f64, fx: &mut Vec<Effect>) {
        if let Some(name) = key
            .strip_prefix("var.")
            .filter(|n| self.profile.selectors.contains_key(*n))
        {
            // Controls on `$name` now act on another target: knobs without
            // motors have to pick up its value first.
            for (i, m) in self.profile.mappings.iter().enumerate() {
                if action_key(&m.action).is_some_and(|k| selector_vars(k).iter().any(|v| v == name))
                {
                    self.rt[i].takeover.value_changed_externally();
                }
            }
        }
        if is_tx_key(key) && !self.state.get(key).is_some_and(Value::as_bool) {
            self.keyed_since.remove(key);
            if let Some(radio) = keyed_radio(key).filter(|r| !self.radio_transmits(r)) {
                self.antennas.quiet(radio, now);
            }
            self.rest_tx_meters(key, now, fx);
        }
        if let Some(v) = self.state.get(key) {
            for b in self.bridges.iter_mut() {
                if !bridge_wants(b, key) {
                    continue;
                }
                let due = b
                    .sent
                    .get(key)
                    .is_none_or(|(t, _)| now - t >= b.cfg.interval_ms as f64);
                if due {
                    b.pending.remove(key);
                    publish(b, key, v, now, fx);
                } else {
                    b.pending.insert(key.to_string());
                }
            }
        }
        self.run_sync(key, now, fx);
        self.run_automations(key, now, fx);
        self.feedback_for(key, now, fx);
        if let Some(rx) = receiver_of(key, "vfo.a.freq").or(receiver_of(key, "mode")) {
            let rx = rx.to_string();
            self.note_band_spot(&rx);
            self.note_memory(&rx, now, fx);
        }
        // The band follows the frequency: `radio.<name>.rx1.band`.
        if let Some(k) = band_key(key) {
            let hz = self.state.get(key).and_then(Value::as_f64).unwrap_or(0.0);
            let band = Value::Text(band_of(hz).to_string());
            if self.state.set(&k, band.clone()) {
                fx.push(Effect::Local {
                    key: k.clone(),
                    value: band,
                });
                self.state_changed(&k, now, fx);
            }
        }
    }

    /// Run the automations watching `key` that match its new value.
    fn run_automations(&mut self, key: &str, now: f64, fx: &mut Vec<Effect>) {
        if self.profile.automations.is_empty() || self.sync_depth > 3 {
            return;
        }
        let Some(value) = self.state.get(key).cloned() else {
            return;
        };
        self.sync_depth += 1;
        for i in 0..self.profile.automations.len() {
            let a = &self.profile.automations[i];
            if resolve_vars(&a.on, &self.state) != key {
                continue;
            }
            let text = value.to_string();
            let matches =
                a.is.as_ref()
                    .is_none_or(|l| l.iter().any(|v| v.eq_ignore_ascii_case(&text)));
            let allowed = a
                .when
                .as_ref()
                .is_none_or(|c| eval_condition(c, &self.state));
            if !(matches && allowed) {
                continue;
            }
            fx.push(Effect::Log(format!("{}: {key} = {text}", a.label(i))));
            let actions = a.actions.clone();
            let ctx = Ctx {
                pressed: value.as_bool(),
                value: value.as_f64(),
                ticks: 1,
                add: None,
                now,
            };
            // `step` is refused by the profile check, so no mapping state
            // (index 0) is used here.
            for action in &actions {
                self.run_action(0, action, ctx, fx);
            }
        }
        self.sync_depth -= 1;
    }

    /// Copy a changed value to the other radios of its sync rules. A copy
    /// that the target already has is skipped, so two radios do not echo
    /// each other; numbers from a radio that lag behind are held back by
    /// the usual echo hold of `handle_state`.
    fn run_sync(&mut self, key: &str, now: f64, fx: &mut Vec<Effect>) {
        if self.profile.sync.is_empty() || self.sync_depth > 3 {
            return;
        }
        self.sync_depth += 1;
        for i in 0..self.profile.sync.len() {
            let rule = self.profile.sync[i].clone();
            let active = rule
                .when
                .as_ref()
                .is_none_or(|c| eval_condition(c, &self.state));
            let turned_on = active
                && !self.sync_on[i]
                && rule
                    .when
                    .as_ref()
                    .is_some_and(|c| condition_keys(c).iter().any(|k| k == key));
            self.sync_on[i] = active;
            if !active {
                continue;
            }
            let routes = rule.routes();
            for (n, (src, targets)) in routes.iter().enumerate() {
                // When switched on, the first key leads.
                if src != key && !(turned_on && n == 0) {
                    continue;
                }
                let mapped = |v: &Value| match v {
                    Value::Text(t) => rule
                        .map
                        .get(t)
                        .map_or_else(|| v.clone(), |m| Value::Text(m.clone())),
                    _ => v.clone(),
                };
                let Some(v) = self.state.get(src).map(mapped) else {
                    continue;
                };
                // `formula: "= value - 116000000"`, e.g. a transverter.
                let v = match &rule.formula {
                    Some(f) => match crate::formula::eval(f, &self.state, Some(&v)) {
                        Ok(v) => v,
                        Err(_) => continue,
                    },
                    None => v,
                };
                for t in targets {
                    // Equal after renaming counts as equal: SAM on one radio
                    // and AM on the other do not fight.
                    let cur = self.state.get(t);
                    let same = match &rule.formula {
                        Some(_) => cur == Some(&v),
                        None => cur.map(mapped).as_ref() == Some(&v),
                    };
                    if !same {
                        self.set_key(t, v.clone(), now, fx);
                    }
                }
            }
        }
        self.sync_depth -= 1;
    }

    /// Set a key as if a control had done it (REST API, scripts).
    pub fn set_external(&mut self, key: &str, value: Value, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.set_key(key, value, now, &mut fx);
        fx
    }

    /// Run the action of the mapping with this name, as if its control was
    /// pressed (`pressed = true`) or released. Returns `None` if no mapping
    /// has that name.
    pub fn trigger(&mut self, name: &str, pressed: bool, now: f64) -> Option<Vec<Effect>> {
        let idx = self
            .profile
            .mappings
            .iter()
            .position(|m| m.name.as_deref() == Some(name))?;
        let action = self.profile.mappings[idx].action.clone();
        let mut fx = Vec::new();
        let ctx = Ctx {
            pressed,
            value: Some(if pressed { 1.0 } else { 0.0 }),
            ticks: 1,
            add: None,
            now,
        };
        self.run_action(idx, &action, ctx, &mut fx);
        Some(fx)
    }

    /// Let go of momentary buttons whose release may never come: after a
    /// controller (re)connects, or before a profile reload. A button that is
    /// still down, or a `var.*` it holds that is still on, is released, so
    /// SHIFT or PTT cannot stay stuck. `surface` None means every controller.
    pub fn release_buttons(&mut self, surface: Option<&str>, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        for idx in 0..self.profile.mappings.len() {
            let m = &self.profile.mappings[idx];
            if !matches!(
                m.control,
                Control::Button {
                    mode: ButtonMode::Momentary,
                    ..
                }
            ) || !uses_pressed(&m.action)
                || surface.is_some_and(|s| !m.input.surface.contains(s))
            {
                continue;
            }
            let held = self.rt[idx].pressed_at.is_some();
            let var_on = match &m.action {
                Action::Set { key, .. } => {
                    key.starts_with("var.") && self.state.get(key).is_some_and(|v| v.as_bool())
                }
                _ => false,
            };
            if !held && !var_on {
                continue;
            }
            self.let_go(idx, now, &mut fx);
        }
        fx
    }

    /// Let go of a panel control whose page is gone. Actions meant for a
    /// release (`on: release`, `on: short`) are not run: nobody let go.
    pub fn release_panel(&mut self, surface: &str, control: &str, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        for idx in 0..self.profile.mappings.len() {
            let m = &self.profile.mappings[idx];
            if m.input.control.as_deref() == Some(control)
                && m.input.surface.contains(surface)
                && self.rt[idx].pressed_at.is_some()
            {
                let momentary = matches!(
                    m.control,
                    Control::Button {
                        mode: ButtonMode::Momentary,
                        ..
                    }
                ) && uses_pressed(&m.action);
                if momentary {
                    self.let_go(idx, now, &mut fx);
                } else {
                    self.rt[idx].pressed_at = None;
                }
            }
        }
        fx
    }

    /// Release a momentary button.
    fn let_go(&mut self, idx: usize, now: f64, fx: &mut Vec<Effect>) {
        self.rt[idx].pressed_at = None;
        let action = self.profile.mappings[idx].action.clone();
        let ctx = Ctx {
            pressed: false,
            value: Some(0.0),
            now,
            ..Default::default()
        };
        self.run_momentary(idx, &action, ctx, fx);
    }

    /// Call regularly (e.g. every 20 ms) for long presses.
    pub fn tick(&mut self, now: f64) -> Vec<Effect> {
        let mut fx = Vec::new();
        self.tick_safety(now, &mut fx);
        self.tick_antennas(now, &mut fx);
        self.tick_bridges(now, &mut fx);
        self.set_late_filters(now, &mut fx);
        for idx in 0..self.profile.mappings.len() {
            let m = &self.profile.mappings[idx];
            if let Control::Button {
                on: PressType::Long,
                long_ms,
                ..
            } = m.control
            {
                let r = &self.rt[idx];
                if let Some(t) = r.pressed_at {
                    if !r.long_fired && now - t >= long_ms as f64 {
                        self.rt[idx].long_fired = true;
                        let action = m.action.clone();
                        let ctx = Ctx {
                            pressed: true,
                            now,
                            ..Default::default()
                        };
                        self.run_action(idx, &action, ctx, &mut fx);
                    }
                }
            }
        }
        fx
    }

    fn tick_safety(&mut self, now: f64, fx: &mut Vec<Effect>) {
        let Some(limit) = self.profile.safety.ptt_timeout_s.filter(|t| *t > 0.0) else {
            return;
        };
        let expired: Vec<String> = self
            .keyed_since
            .iter()
            .filter(|(_, t)| now - **t >= limit * 1000.0)
            .map(|(k, _)| k.clone())
            .collect();
        for k in expired {
            self.keyed_since.remove(&k);
            fx.push(Effect::Log(format!(
                "safety: {k} released after the {limit} s PTT timeout"
            )));
            self.set_key(&k, Value::Bool(false), now, fx);
        }
    }

    /// Antenna switching that had to wait, and switches that did not move.
    fn tick_antennas(&mut self, now: f64, fx: &mut Vec<Effect>) {
        let due = self.antennas.tick(now, &self.state);
        for (key, value) in due.set {
            self.set_key(&key, value, now, fx);
        }
        for (key, asked, at) in due.stayed {
            fx.push(Effect::Log(match &at {
                Some(at) => format!("the antenna switch stays on {at} ({key}: asked for {asked})"),
                None => format!("the antenna switch does not answer ({key}: asked for {asked})"),
            }));
            if let Some(at) = at {
                if self.state.set(&key, at.clone()) {
                    fx.push(Effect::Local {
                        key: key.clone(),
                        value: at,
                    });
                    self.feedback_for(&key, now, fx);
                }
            }
        }
        self.show_locks(now, fx);
    }

    /// The switch moved, on our command or at the box itself.
    fn antenna_reported(&mut self, key: &str, known: bool, now: f64, fx: &mut Vec<Effect>) {
        let radios = self.antennas.reported(key, known, now, &self.state);
        for radio in radios {
            for k in ["ptt", "tune"] {
                let k = format!("{radio}.tx.{k}");
                if self.keyed_since.contains_key(&k) {
                    fx.push(Effect::Log(format!(
                        "safety: {k} released: the antenna was switched"
                    )));
                    self.set_key(&k, Value::Bool(false), now, fx);
                }
            }
        }
        self.show_locks(now, fx);
    }

    /// `radio.x.tx.locked` says whether the radio may not be keyed now.
    fn show_locks(&mut self, now: f64, fx: &mut Vec<Effect>) {
        for radio in self.antennas.radios(&self.state) {
            let locked = self.antennas.no_ptt(&radio, now, &self.state).is_some();
            let key = format!("{radio}.tx.locked");
            if locked != self.state.get(&key).is_some_and(Value::as_bool) {
                let value = Value::Bool(locked);
                self.state.set(&key, value.clone());
                fx.push(Effect::Local {
                    key: key.clone(),
                    value,
                });
                self.feedback_for(&key, now, fx);
            }
        }
    }

    /// Why the last key was not set, once.
    pub fn take_refusal(&mut self) -> Option<String> {
        self.refusal.take()
    }

    fn tick_bridges(&mut self, now: f64, fx: &mut Vec<Effect>) {
        for b in self.bridges.iter_mut() {
            if b.pending.is_empty() {
                continue;
            }
            let interval = b.cfg.interval_ms as f64;
            let due: Vec<String> = b
                .pending
                .iter()
                .filter(|k| b.sent.get(*k).is_none_or(|(t, _)| now - t >= interval))
                .cloned()
                .collect();
            for k in due {
                b.pending.remove(&k);
                if let Some(v) = self.state.get(&k) {
                    publish(b, &k, v, now, fx);
                }
            }
        }
    }

    fn track_touch(&mut self, surface: &str, msg: &MidiMessage, now: f64, fx: &mut Vec<Effect>) {
        let (note, down) = match *msg {
            MidiMessage::NoteOn { note, .. } => (note, true),
            MidiMessage::NoteOff { note, .. } => (note, false),
            _ => return,
        };
        let is_touch = self.feedback.iter().any(|f| {
            f.rule.output.surface == surface
                && f.rule.output.fader.as_ref().and_then(|x| x.touch_note) == Some(note)
        });
        if !is_touch {
            return;
        }
        let k = (surface.to_string(), note);
        if down {
            self.touched.insert(k);
        } else {
            self.touched.remove(&k);
            // Put the fader where the value really is.
            for i in 0..self.feedback.len() {
                let o = &self.feedback[i].rule.output;
                if o.surface == surface && o.fader.as_ref().and_then(|x| x.touch_note) == Some(note)
                {
                    self.render_feedback(i, now + FADER_HOLD_MS, true, fx);
                }
            }
        }
    }

    fn run_mapping(&mut self, idx: usize, m: &Mapping, hit: Hit, now: f64, fx: &mut Vec<Effect>) {
        match &m.control {
            Control::Button { mode, on, .. } => {
                let pressed = hit.pressed.unwrap_or(hit.raw >= 64);
                let r = &mut self.rt[idx];
                let held_for = r.pressed_at.map(|t| now - t);
                let double = pressed && r.last_press.is_some_and(|t| now - t < DOUBLE_PRESS_MS);
                if pressed {
                    r.pressed_at = Some(now);
                    r.long_fired = false;
                    r.last_press = Some(now);
                } else {
                    r.pressed_at = None;
                }
                let long_ms = match m.control {
                    Control::Button { long_ms, .. } => long_ms as f64,
                    _ => 0.0,
                };
                let fire = match on {
                    PressType::Press => {
                        pressed || (*mode == ButtonMode::Momentary && uses_pressed(&m.action))
                    }
                    PressType::Release => !pressed,
                    PressType::Short => !pressed && held_for.is_some_and(|d| d < long_ms),
                    PressType::Long => false, // handled in tick()
                    PressType::Double => double,
                };
                if !fire {
                    return;
                }
                let ctx = Ctx {
                    pressed,
                    value: Some(hit.norm),
                    now,
                    ..Default::default()
                };
                if *mode == ButtonMode::Latching {
                    if let Action::Set {
                        key,
                        value: Some(v),
                    } = &m.action
                    {
                        if v.contains("{pressed}") {
                            let a = Action::Toggle(key.clone());
                            self.run_action(idx, &a, ctx, fx);
                            return;
                        }
                    }
                }
                if *mode == ButtonMode::Momentary && uses_pressed(&m.action) {
                    self.run_momentary(idx, &m.action, ctx, fx);
                } else {
                    self.run_action(idx, &m.action, ctx, fx);
                }
            }
            Control::Absolute {
                curve,
                takeover,
                invert,
                range,
            } => {
                let mut pos = hit.norm;
                if *invert {
                    pos = 1.0 - pos;
                }
                let (lo, hi) = range.unwrap_or((0.0, 1.0));
                if *takeover != Takeover::Jump {
                    if let Some(cur) = action_key(&m.action)
                        .and_then(|k| self.state.get(&resolve_vars(k, &self.state)))
                        .and_then(Value::as_f64)
                    {
                        let cur_pos = curve.inverse(((cur - lo) / (hi - lo)).clamp(0.0, 1.0));
                        if self.rt[idx]
                            .takeover
                            .filter(*takeover, pos, cur_pos, 0.02)
                            .is_none()
                        {
                            return;
                        }
                    }
                }
                let value = lo + curve.apply(pos) * (hi - lo);
                let ctx = Ctx {
                    pressed: true,
                    value: Some(value),
                    now,
                    ..Default::default()
                };
                self.run_action(idx, &m.action, ctx, fx);
            }
            Control::Choice {} => {} // see handle_panel()
            Control::Relative { .. } => {
                let ticks = match hit.ticks {
                    Some(n) => n,
                    None => self.rt[idx]
                        .decoder
                        .as_mut()
                        .map(|d| d.decode(hit.raw))
                        .unwrap_or(0),
                };
                if ticks == 0 {
                    return;
                }
                let ctx = Ctx {
                    pressed: true,
                    ticks,
                    add: hit.add,
                    now,
                    ..Default::default()
                };
                self.run_action(idx, &m.action, ctx, fx);
            }
        }
    }

    /// A key with its `$selector` variables filled in; `None` (and a log
    /// line) if one has no value.
    fn target(&self, key: &str, fx: &mut Vec<Effect>) -> Option<String> {
        let k = resolve_vars(key, &self.state).into_owned();
        if k.contains('$') {
            fx.push(Effect::Log(format!(
                "{key}: no selector value for it, ignored"
            )));
            return None;
        }
        Some(k)
    }

    fn run_action(&mut self, idx: usize, action: &Action, ctx: Ctx, fx: &mut Vec<Effect>) {
        // Fill in `$selector` variables first.
        let resolved;
        let action = if action_has_vars(action) {
            let state = &self.state;
            let r = |k: &String| resolve_vars(k, state).into_owned();
            resolved = match action {
                Action::Set { key, value } => Action::Set {
                    key: r(key),
                    value: value.clone(),
                },
                Action::Step {
                    key,
                    base,
                    mode_key,
                    min_from,
                    snap,
                    acceleration,
                    min,
                    max,
                } => Action::Step {
                    key: r(key),
                    base: base.clone(),
                    mode_key: mode_key.as_ref().map(r),
                    min_from: min_from.as_ref().map(r),
                    snap: *snap,
                    acceleration: acceleration.clone(),
                    min: *min,
                    max: *max,
                },
                Action::Toggle(key) => Action::Toggle(r(key)),
                Action::Cycle { key, values } => Action::Cycle {
                    key: r(key),
                    values: values.clone(),
                },
                Action::Raw { endpoint, command } => Action::Raw {
                    endpoint: r(endpoint),
                    command: r(command),
                },
                Action::MqttPublish {
                    endpoint,
                    topic,
                    payload,
                    retain,
                } => Action::MqttPublish {
                    endpoint: endpoint.clone(),
                    topic: r(topic),
                    payload: r(payload),
                    retain: *retain,
                },
                Action::HttpRequest {
                    endpoint,
                    method,
                    path,
                    body,
                } => Action::HttpRequest {
                    endpoint: endpoint.clone(),
                    method: method.clone(),
                    path: r(path),
                    body: body.as_ref().map(r),
                },
                other => other.clone(),
            };
            if let Some(k) = action_key(&resolved)
                .or(match &resolved {
                    Action::Raw { endpoint, .. } => Some(endpoint.as_str()),
                    _ => None,
                })
                .filter(|k| k.contains('$'))
            {
                if self.target(k, fx).is_none() {
                    return;
                }
            }
            &resolved
        } else {
            action
        };
        match action {
            Action::Set { key, value } => {
                let v = match value {
                    None => match ctx.value {
                        Some(n) => Value::Number(n),
                        None => return,
                    },
                    Some(t) if crate::formula::is_formula(t) => {
                        let incoming = match ctx.value {
                            Some(n) => Value::Number(n),
                            None => Value::Number(ctx.ticks as f64),
                        };
                        match crate::formula::eval(t, &self.state, Some(&incoming)) {
                            Ok(v) => v,
                            // A key without a value yet: nothing to set.
                            Err(_) => return,
                        }
                    }
                    Some(t) => parse_value_template(t, ctx),
                };
                self.set_key(key, v, ctx.now, fx);
            }
            Action::Step {
                key,
                base,
                mode_key,
                min_from,
                snap: do_snap,
                min,
                max,
                ..
            } => {
                let Some(cur) = self.state.get(key).and_then(Value::as_f64) else {
                    fx.push(Effect::Log(format!(
                        "{key}: current value unknown yet, step ignored"
                    )));
                    return;
                };
                let mode = mode_key
                    .as_ref()
                    .and_then(|k| self.state.get(k))
                    .map(|v| v.to_string());
                let mut range = base.for_mode(mode.as_deref());
                if let Some(m) = min_from
                    .as_ref()
                    .and_then(|k| self.state.get(k))
                    .and_then(Value::as_f64)
                    .filter(|m| *m > 0.0)
                {
                    // e.g. the tune step chosen in the SDR program: slow
                    // turns use it, fast ones still grow to the mode's max.
                    range.max = Some(range.max.unwrap_or(range.min).max(m));
                    range.min = m;
                    range.snap = None;
                }
                let level = match self.rt[idx].accel.as_mut() {
                    Some(a) => a.update(ctx.ticks, ctx.now),
                    None => 0.0,
                };
                let step = range.step_at(level);
                let mut new = cur + ctx.ticks as f64 * step;
                if let Some(x) = ctx.add {
                    new = cur + x;
                    // Borrowing past the first digit: there is nothing below.
                    if new < 0.0 && cur >= 0.0 {
                        return;
                    }
                } else if *do_snap {
                    // A grid coarser than the current step would round slow
                    // turns back to where they started; snap to the step then.
                    new = snap(new, range.grid().min(step));
                }
                if let Some(lo) = min {
                    new = new.max(*lo);
                }
                if let Some(hi) = max {
                    new = new.min(*hi);
                }
                self.set_key(key, Value::Number(new), ctx.now, fx);
            }
            Action::Toggle(key) => {
                let cur = self.state.get(key).map(Value::as_bool).unwrap_or(false);
                self.set_key(key, Value::Bool(!cur), ctx.now, fx);
            }
            Action::Cycle { key, values } => {
                if values.is_empty() {
                    return;
                }
                let cur = self
                    .state
                    .get(key)
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                let next = values
                    .iter()
                    .position(|v| v.eq_ignore_ascii_case(&cur))
                    .or_else(|| {
                        values
                            .iter()
                            .position(|v| mode_family(v) == mode_family(&cur))
                    })
                    .map(|i| (i + 1) % values.len())
                    .unwrap_or(0);
                // Numbers stay numbers (e.g. NR level 2 / 0), the rest is text.
                let v = values[next]
                    .trim()
                    .parse::<f64>()
                    .map(Value::Number)
                    .unwrap_or_else(|_| Value::Text(values[next].clone()));
                self.set_key(key, v, ctx.now, fx);
            }
            Action::Raw { endpoint, command } => {
                if !self.tx_allowed {
                    self.tx_refused = true;
                    return;
                }
                let state = &self.state;
                let command =
                    render_template(&command.replace("{value}", &fmt_ctx_value(ctx)), state);
                fx.push(Effect::Raw {
                    endpoint: endpoint.clone(),
                    command,
                });
            }
            Action::MqttPublish {
                endpoint,
                topic,
                payload,
                retain,
            } => {
                let payload = render_template(
                    &payload.replace("{value}", &fmt_ctx_value(ctx)),
                    &self.state,
                );
                fx.push(Effect::MqttPublish {
                    endpoint: endpoint.clone(),
                    topic: topic.clone(),
                    payload,
                    retain: *retain,
                });
            }
            Action::HttpRequest {
                endpoint,
                method,
                path,
                body,
            } => {
                let body = body.as_ref().map(|b| {
                    render_template(&b.replace("{value}", &fmt_ctx_value(ctx)), &self.state)
                });
                // The path may carry values too, e.g. `?value={var.light:bool}`.
                let path =
                    render_template(&path.replace("{value}", &fmt_ctx_value(ctx)), &self.state);
                fx.push(Effect::Http {
                    endpoint: endpoint.clone(),
                    method: method.clone(),
                    path,
                    body,
                });
            }
            Action::Macro(list) => {
                for a in list {
                    self.run_action(idx, a, ctx, fx);
                }
            }
            Action::Script(name) => fx.push(Effect::Log(format!(
                "script '{name}': scripting not available yet"
            ))),
            Action::Layer { set } => {
                self.set_key("var.layer", Value::Text(set.clone()), ctx.now, fx)
            }
            Action::Select { name, to } => {
                let Some(list) = self.profile.selectors.get(name).filter(|l| !l.is_empty()) else {
                    fx.push(Effect::Log(format!("select: no selector '{name}'")));
                    return;
                };
                let key = format!("var.{name}");
                let cur = self.state.get(&key).map(|v| v.to_string());
                let pos = cur.and_then(|c| list.iter().position(|v| *v == c));
                let n = list.len();
                let next = match to.as_str() {
                    "next" => pos.map_or(0, |p| (p + 1) % n),
                    "prev" | "previous" => pos.map_or(0, |p| (p + n - 1) % n),
                    v => match list.iter().position(|c| c == v) {
                        Some(p) => p,
                        None => {
                            fx.push(Effect::Log(format!("select: '{v}' is not one of {name}")));
                            return;
                        }
                    },
                };
                let choice = list[next].clone();
                if pos != Some(next) {
                    fx.push(Effect::Log(format!("{name}: {choice} selected")));
                }
                self.set_key(&key, Value::Text(choice), ctx.now, fx);
            }
        }
    }

    fn set_key(&mut self, key: &str, mut value: Value, now: f64, fx: &mut Vec<Effect>) {
        if let Some(rx) = receiver_of(key, "band") {
            self.go_to_band(rx, &value.to_string(), now, fx);
            return;
        }
        if let Some(rx) = receiver_of(key, "memory") {
            self.recall(rx, &value.to_string(), now, fx);
            return;
        }
        if self.tx_untouched && is_tx_key(key) {
            return;
        }
        if !self.tx_allowed && is_tx_key(key) && value.as_bool() {
            self.tx_refused = true;
            return;
        }
        if let Some(max) = self.profile.safety.max_drive {
            if is_drive_key(key) && value.as_f64().is_some_and(|n| n > max) {
                fx.push(Effect::Log(format!(
                    "safety: {key} limited to {max} (asked for {value})"
                )));
                value = Value::Number(max);
            }
        }
        if is_tx_key(key) && value.as_bool() && self.profile.safety.interlock {
            if let Some(other) = self.other_radio_keyed(key) {
                fx.push(Effect::Log(format!(
                    "safety: interlock: {other} is transmitting, {key} refused"
                )));
                self.refusal = Some(format!("interlock: {other} is transmitting"));
                return;
            }
        }
        if let Some(radio) = keyed_radio(key).filter(|_| value.as_bool()) {
            if let Some(why) = self.antennas.no_ptt(radio, now, &self.state) {
                let name = radio.strip_prefix("radio.").unwrap_or(radio);
                let why = format!("{name} may not transmit now: {why}");
                fx.push(Effect::Log(format!("safety: {why}")));
                self.refusal = Some(why);
                return;
            }
        } else {
            let later = self.sync_depth > 0;
            match self.antennas.may_switch(key, later, now, &self.state) {
                Verdict::Go => {}
                Verdict::Wait => {
                    if later {
                        fx.push(Effect::Log(format!(
                            "safety: {key} = {value} waits until the radio stops transmitting"
                        )));
                    }
                    self.antennas.wait(key, value);
                    self.show_locks(now, fx);
                    return;
                }
                Verdict::Refuse(why) => {
                    fx.push(Effect::Log(format!("safety: {why} ({key})")));
                    self.refusal = Some(why);
                    return;
                }
            }
        }
        if is_tx_key(key) {
            if value.as_bool() {
                self.keyed_since.entry(key.to_string()).or_insert(now);
            } else {
                self.keyed_since.remove(key);
            }
        }
        self.local_set_ms.insert(key.to_string(), now);
        match &self.current_surface {
            Some(sf) => self.local_src.insert(key.to_string(), sf.clone()),
            None => self.local_src.remove(key),
        };
        self.antennas.switched(key, &value, now, &self.state);
        let changed = self.state.set(key, value.clone());
        let routed = key
            .strip_prefix("radio.")
            .or_else(|| key.strip_prefix("mqtt."));
        if let Some(endpoint) = routed.and_then(|r| r.split('.').next()) {
            fx.push(Effect::Set {
                endpoint: endpoint.to_string(),
                key: key.to_string(),
                value,
            });
        } else if changed {
            fx.push(Effect::Local {
                key: key.to_string(),
                value,
            });
        }
        self.show_locks(now, fx);
        if changed {
            self.state_changed(key, now, fx);
        }
    }

    /// Remember where a receiver is on its band.
    fn note_band_spot(&mut self, rx: &str) {
        let Some(hz) = self
            .state
            .get(&format!("{rx}.vfo.a.freq"))
            .and_then(Value::as_f64)
        else {
            return;
        };
        let band = band_of(hz);
        if !band.is_empty() {
            let mode = self.state.get(&format!("{rx}.mode")).map(|m| m.to_string());
            self.band_spots
                .insert((rx.to_string(), band), BandSpot { hz, mode });
        }
    }

    /// Setting `radio.x.rx1.band` goes back to where the receiver last was
    /// on that band, with the mode it had there.
    fn go_to_band(&mut self, rx: &str, band: &str, now: f64, fx: &mut Vec<Effect>) {
        let Some((band, start)) = band_start(band) else {
            fx.push(Effect::Log(format!("{rx}.band: '{band}' is not a band")));
            return;
        };
        let get = |k: &str| self.state.get(&format!("{rx}.{k}")).map(|v| v.to_string());
        if get("band").as_deref() == Some(band) {
            return;
        }
        if self.transmits(rx) {
            fx.push(Effect::Log(format!(
                "{rx}: the band cannot change while transmitting"
            )));
            return;
        }
        let mode = get("mode");
        let spot = self
            .band_spots
            .get(&(rx.to_string(), band))
            .cloned()
            .unwrap_or_else(|| BandSpot {
                hz: start,
                // Voice is LSB below 10 MHz, except on 60 m.
                mode: match mode.as_deref() {
                    Some("LSB" | "USB") if start < 10e6 && band != "60m" => Some("LSB".into()),
                    Some("LSB" | "USB") => Some("USB".into()),
                    _ => None,
                },
            });
        // First the frequency: a radio may bring a mode of its own along.
        self.set_key(&format!("{rx}.vfo.a.freq"), Value::Number(spot.hz), now, fx);
        if let Some(m) = spot.mode.filter(|m| Some(m) != mode.as_ref()) {
            self.set_key(&format!("{rx}.mode"), Value::Text(m), now, fx);
        }
    }

    /// Whether the radio of this receiver transmits.
    fn transmits(&self, rx: &str) -> bool {
        self.radio_transmits(rx.rsplit_once('.').map_or(rx, |(r, _)| r))
    }

    /// The same for the radio itself, e.g. `radio.sdr`.
    pub(crate) fn radio_transmits(&self, radio: &str) -> bool {
        ["ptt", "tune"].iter().any(|k| {
            self.state
                .get(&format!("{radio}.tx.{k}"))
                .is_some_and(Value::as_bool)
        })
    }

    /// Whether the bridge changed this key in the last `ms`.
    pub(crate) fn set_within(&self, key: &str, ms: f64, now: f64) -> bool {
        self.local_set_ms.get(key).is_some_and(|t| now - t < ms)
    }

    /// Correct a value without acting on it: no automation, no sync.
    pub(crate) fn correct(&mut self, key: &str, value: Value) {
        self.state.set(key, value);
    }

    /// Setting `radio.x.rx1.memory` tunes the receiver to that memory.
    fn recall(&mut self, rx: &str, name: &str, now: f64, fx: &mut Vec<Effect>) {
        // A name such as 7.100 may have become a number on its way here.
        let number = name.parse::<f64>().ok();
        let all = &self.profile.memories;
        let same = |n: &str| number.is_some() && n.parse::<f64>().ok() == number;
        let hit = all
            .get_key_value(name)
            .or_else(|| all.iter().find(|(n, _)| same(n)));
        let Some((name, m)) = hit.map(|(n, m)| (n.clone(), m.clone())) else {
            fx.push(Effect::Log(format!(
                "{rx}.memory: there is no memory '{name}'"
            )));
            return;
        };
        if self.transmits(rx) {
            fx.push(Effect::Log(format!(
                "{rx}: no memory recall while transmitting"
            )));
            return;
        }
        // First the frequency: a radio may bring a mode of its own along.
        self.set_key(&format!("{rx}.vfo.a.freq"), Value::Number(m.freq), now, fx);
        if let Some(mode) = m.mode {
            let k = format!("{rx}.mode");
            if self.state.get(&k).map(|v| v.to_string()).as_ref() != Some(&mode) {
                self.set_key(&k, Value::Text(mode), now, fx);
            }
        }
        // The filter belongs to the mode, so the radio has to be in it first.
        self.late_filters.remove(rx);
        if m.filter.is_some() {
            self.late_filters
                .insert(rx.to_string(), (name, now + FILTER_AFTER_MODE_MS));
        }
    }

    fn set_late_filters(&mut self, now: f64, fx: &mut Vec<Effect>) {
        let due: Vec<_> = self
            .late_filters
            .iter()
            .filter(|(_, (_, at))| *at <= now)
            .map(|(rx, (name, _))| (rx.clone(), name.clone()))
            .collect();
        for (rx, name) in due {
            self.late_filters.remove(&rx);
            let k = format!("{rx}.filter.width");
            let now_at = self.state.get(&format!("{rx}.memory"));
            // Only for a radio that has such a filter, and is still there.
            if now_at.map(|v| v.to_string()).as_ref() != Some(&name) || self.state.get(&k).is_none()
            {
                continue;
            }
            if let Some(w) = self.profile.memories.get(&name).and_then(|m| m.filter) {
                self.set_key(&k, Value::Number(w), now, fx);
            }
        }
    }

    /// Keep `radio.x.rx1.memory` at the memory the receiver is on, if any.
    fn note_memory(&mut self, rx: &str, now: f64, fx: &mut Vec<Effect>) {
        let key = format!("{rx}.memory");
        if self.profile.memories.is_empty() && self.state.get(&key).is_none() {
            return;
        }
        let hz = self.state.get(&format!("{rx}.vfo.a.freq"));
        let hz = hz.and_then(Value::as_f64).unwrap_or(0.0);
        let mode = self.state.get(&format!("{rx}.mode")).map(|m| m.to_string());
        let here: Vec<_> = self
            .profile
            .memories
            .iter()
            .filter(|(_, m)| (m.freq - hz).abs() < 1.0)
            .collect();
        let same = |m: &str| mode.as_ref().is_some_and(|x| x.eq_ignore_ascii_case(m));
        // Radios have names of their own for a mode, e.g. CWU for CW.
        let alike = |m: &str| {
            mode.as_ref()
                .is_some_and(|x| mode_family(x) == mode_family(m))
        };
        let find = |f: &dyn Fn(&str) -> bool| {
            here.iter()
                .find(|(_, m)| m.mode.as_deref().is_none_or(f))
                .map(|(n, _)| n.to_string())
        };
        let name = find(&same).or_else(|| find(&alike)).unwrap_or_default();
        let value = Value::Text(name);
        if self.state.set(&key, value.clone()) {
            fx.push(Effect::Local {
                key: key.clone(),
                value,
            });
            self.state_changed(&key, now, fx);
        }
    }

    /// Call after the memories changed: which one is each receiver on?
    pub fn note_memories(&mut self, now: f64) -> Vec<Effect> {
        let all: Vec<String> = self
            .state
            .iter()
            .filter_map(|(k, _)| receiver_of(k, "vfo.a.freq").map(String::from))
            .collect();
        let mut fx = Vec::new();
        for rx in all {
            self.note_memory(&rx, now, &mut fx);
        }
        fx
    }

    /// Take over what the engine before knew, after the profile changed.
    pub fn continue_from(&mut self, old: &mut Engine) {
        self.band_spots = std::mem::take(&mut old.band_spots);
        self.antennas.continue_from(&mut old.antennas);
    }

    /// Another radio's PTT or TUNE key that is on, if any.
    fn other_radio_keyed(&self, key: &str) -> Option<String> {
        let me = key.split('.').nth(1)?;
        self.state
            .iter()
            .find(|(k, v)| {
                is_tx_key(k) && v.as_bool() && k.split('.').nth(1).is_some_and(|e| e != me)
            })
            .map(|(k, _)| k.clone())
    }

    fn feedback_for(&mut self, key: &str, now: f64, fx: &mut Vec<Effect>) {
        for i in 0..self.feedback.len() {
            let hit = self.feedback[i]
                .deps
                .iter()
                .any(|d| d == key || (d.contains('$') && resolve_vars(d, &self.state) == key));
            if hit {
                self.render_feedback(i, now, false, fx);
            }
        }
    }

    fn render_feedback(&mut self, i: usize, now: f64, force: bool, fx: &mut Vec<Effect>) {
        let f = &self.feedback[i].rule;
        let st = &self.state;
        let cond = |c: &String| eval_condition(&resolve_vars(c, st), st);
        if f.when.as_ref().is_some_and(|c| !cond(c)) {
            return;
        }
        let o = &f.output;
        let ch = o.channel.unwrap_or(1).clamp(1, 16) - 1;
        let fkey = f.key.as_ref().map(|k| resolve_vars(k, st));
        let value = fkey.as_ref().and_then(|k| st.get(k));
        if let Some(control) = &o.control {
            let Some(Surface::Web { controls, .. }) = self.profile.surfaces.get(o.surface.as_str())
            else {
                return;
            };
            let Some(c) = controls.get(control) else {
                return;
            };
            let mut show = serde_json::Map::new();
            let text = match (&f.text, &fkey) {
                (Some(t), _) => Some(render_template(&resolve_vars(t, st), st)),
                (None, Some(k)) => {
                    value.map(|v| format_value(Some(v), k.ends_with("freq").then_some("freq")))
                }
                _ => None,
            };
            if let Some(t) = text {
                show.insert("text".into(), t.into());
            }
            if let Some(v) = value {
                show.insert("value".into(), serde_json::json!(v));
                show.insert("on".into(), v.as_bool().into());
            }
            if let Some(v) = value.filter(|_| !c.choices.is_empty()) {
                let v = format_value(Some(v), None);
                let same = |x: &String| x.eq_ignore_ascii_case(&v);
                let family = |x: &String| mode_family(x) == mode_family(&v);
                let at = c.choices.iter().position(same);
                if let Some(n) = at.or_else(|| c.choices.iter().position(family)) {
                    show.insert("choice".into(), n.into());
                }
            }
            if let Some(led) = &o.led {
                if let Some(on) = &led.on_when {
                    show.insert("on".into(), cond(on).into());
                }
                if let Some(blink) = &led.blink_when {
                    show.insert("blink".into(), cond(blink).into());
                }
            }
            if let Some(n) = value.and_then(Value::as_f64) {
                let (lo, hi) = o
                    .fader
                    .as_ref()
                    .and_then(|x| x.range)
                    .or(c.range)
                    .unwrap_or((0.0, 1.0));
                let norm = ((n - lo) / (hi - lo)).clamp(0.0, 1.0);
                let pos = match &o.fader {
                    Some(x) => x.curve.inverse(norm),
                    None => norm,
                };
                show.insert("pos".into(), pos.into());
            }
            if let Some(color) = &o.color {
                show.insert("color".into(), color.as_str().into());
            }
            let show = serde_json::Value::Object(show);
            let cache_key = format!("{}/panel/{control}", o.surface);
            let bytes = show.to_string().into_bytes();
            if !force && self.out_cache.get(&cache_key) == Some(&bytes) {
                return;
            }
            self.out_cache.insert(cache_key, bytes);
            fx.push(Effect::Panel {
                surface: o.surface.as_str().to_string(),
                control: control.clone(),
                show,
            });
            return;
        }
        let (addr, bytes) = if let Some(led) = &o.led {
            let on = match &led.on_when {
                Some(c) => cond(c),
                None => value.map(Value::as_bool).unwrap_or(false),
            };
            let blink = led.blink_when.as_ref().is_some_and(cond);
            let profile = match self.profile.surfaces.get(o.surface.as_str()) {
                Some(Surface::Midi { profile, .. } | Surface::Xctl { profile, .. }) => {
                    profile.as_deref()
                }
                Some(Surface::Streamdeck { .. }) => {
                    // Key colour instead of an LED: green unless `color` says otherwise.
                    let Some(key) = led.note else { return };
                    let state = if blink { 2 } else { u8::from(on) };
                    let color = o
                        .color
                        .as_deref()
                        .map_or(LcdColor::Green, |c| parse_color(Some(c)));
                    let bytes = streamdeck::led_message(key, state, color);
                    let cache_key = format!("{}/sd/led{key}", o.surface);
                    if !force && self.out_cache.get(&cache_key) == Some(&bytes) {
                        return;
                    }
                    self.out_cache.insert(cache_key, bytes.clone());
                    fx.push(Effect::Midi {
                        surface: o.surface.as_str().to_string(),
                        bytes,
                    });
                    return;
                }
                Some(Surface::Web { .. }) | None => None,
            };
            // Mackie Control / Xctl: 0 off, 1 blink, 127 on.
            let blink_value = led.blink_value.unwrap_or(if is_mackie(profile) {
                1
            } else {
                xtouch::LED_BLINK
            });
            let v = if blink {
                blink_value
            } else if on {
                led.on_value.unwrap_or(xtouch::LED_ON)
            } else {
                led.off_value.unwrap_or(xtouch::LED_OFF)
            };
            let ch = match led.blink_channel {
                Some(c) if blink => c.clamp(1, 16) - 1,
                _ => ch,
            };
            match (led.cc, led.note) {
                (Some(cc), _) => (format!("cc{ch}/{cc}"), vec![0xB0 | ch, cc, v]),
                (None, Some(n)) => (format!("note{ch}/{n}"), vec![0x90 | ch, n, v]),
                _ => return,
            }
        } else if let Some(bar) = &o.bar {
            let n = value.and_then(Value::as_f64).unwrap_or(bar.min);
            let norm = ((n - bar.min) / (bar.max - bar.min)).clamp(0.0, 1.0);
            let (lo, hi) = bar.out_range.unwrap_or((0, 127));
            let raw = f64::from(lo) + norm * (f64::from(hi) - f64::from(lo));
            (
                format!("cc{ch}/{}", bar.cc),
                vec![0xB0 | ch, bar.cc, (raw.round() as u8) & 0x7F],
            )
        } else if let Some(meter) = &o.meter {
            let n = value.and_then(Value::as_f64).unwrap_or(meter.min);
            let norm = ((n - meter.min) / (meter.max - meter.min)).clamp(0.0, 1.0);
            let strip = meter.strip.clamp(1, 8) - 1;
            // Meters decay on the device: always send.
            fx.push(Effect::Midi {
                surface: o.surface.as_str().to_string(),
                bytes: xtouch::universal::meter_message(strip, norm),
            });
            return;
        } else if let Some(fader) = &o.fader {
            if let Some(n) = fader.touch_note {
                if self.touched.contains(&(o.surface.as_str().to_string(), n)) {
                    return;
                }
            }
            if let Some(k) = fkey.as_deref() {
                let from_here = self
                    .local_src
                    .get(k)
                    .is_none_or(|sf| o.surface == sf.as_str());
                if let Some(t) = self.local_set_ms.get(k) {
                    if from_here && now - t < FADER_HOLD_MS {
                        return;
                    }
                }
            }
            let Some(n) = value.and_then(Value::as_f64) else {
                return;
            };
            let (lo, hi) = fader.range.unwrap_or((0.0, 1.0));
            let pos = fader.curve.inverse(((n - lo) / (hi - lo)).clamp(0.0, 1.0));
            match fader.cc {
                Some(cc) => (
                    format!("cc{ch}/{cc}"),
                    vec![0xB0 | ch, cc, (pos * 127.0).round() as u8],
                ),
                None => {
                    let v = (pos * 16383.0).round() as u16;
                    (
                        format!("pb{ch}"),
                        vec![0xE0 | ch, (v & 0x7F) as u8, (v >> 7) as u8],
                    )
                }
            }
        } else if let Some(display) = &o.display {
            let text = match (&f.text, &fkey) {
                (Some(t), _) => render_template(&resolve_vars(t, st), st),
                (None, Some(k)) => format_value(
                    value,
                    if k.ends_with("freq") {
                        Some("freq")
                    } else {
                        None
                    },
                ),
                _ => return,
            };
            let Some(msgs) =
                self.display_bytes(o.surface.as_str(), display, &text, o.color.as_deref())
            else {
                return;
            };
            (format!("display/{display}"), msgs.concat())
        } else {
            return;
        };
        let cache_key = format!("{}/{addr}", o.surface);
        if !force && self.out_cache.get(&cache_key) == Some(&bytes) {
            return;
        }
        self.out_cache.insert(cache_key, bytes.clone());
        // Displays may consist of several messages.
        for m in split_midi(&bytes) {
            fx.push(Effect::Midi {
                surface: o.surface.as_str().to_string(),
                bytes: m,
            });
        }
    }

    fn display_bytes(
        &self,
        surface: &str,
        display: &str,
        text: &str,
        color: Option<&str>,
    ) -> Option<Vec<Vec<u8>>> {
        let (profile, xctl) = match self.profile.surfaces.get(surface)? {
            Surface::Midi { profile, .. } => (profile.as_deref(), false),
            Surface::Xctl { profile, .. } => (profile.as_deref(), true),
            Surface::Streamdeck { .. } => {
                let target = streamdeck::parse_target(display)?;
                let color = color.map(|c| parse_color(Some(c)));
                return Some(vec![streamdeck::text_message(target, color, text)]);
            }
            Surface::Web { .. } => return None,
        };
        let (upper, lower) = text.split_once('|').unwrap_or((text, ""));
        let (upper, lower) = (upper.trim(), lower.trim());
        match (profile, display) {
            (Some("xtouch-one"), "segments") => {
                Some(vec![xtouch::segment_sysex(xtouch::DEFAULT_DEVICE_ID, text)])
            }
            (Some("xtouch-one"), "lcd") => Some(vec![xtouch::lcd_sysex(
                xtouch::DEFAULT_DEVICE_ID,
                parse_color(color),
                upper,
                lower,
                false,
                false,
            )]),
            // Ethernet (pure Xctl mode) has its own 7-segment messages.
            (p, "timecode") if is_mackie(p) && xctl => {
                Some(xtouch::universal::xctl_timecode_messages(text))
            }
            (p, "assignment") if is_mackie(p) && xctl => {
                Some(xtouch::universal::xctl_assignment_messages(text))
            }
            (p, "timecode") if is_mackie(p) => Some(xtouch::universal::timecode_messages(text)),
            (p, "assignment") if is_mackie(p) => Some(xtouch::universal::assignment_messages(text)),
            (p, d) if is_mackie(p) && d.starts_with("scribble") => {
                let strip: u8 = d
                    .trim_start_matches("scribble")
                    .parse()
                    .ok()
                    .filter(|n| (1..=8).contains(n))?;
                let c = parse_color(color);
                if xctl {
                    return Some(vec![xtouch::universal::scribble_sysex(
                        strip - 1,
                        c,
                        false,
                        upper,
                        lower,
                    )]);
                }
                // USB / MC mode: Mackie LCD text plus the colour message.
                let mut all = self.strip_colors.borrow_mut();
                let colors = all.entry(surface.to_string()).or_insert([7; 8]);
                colors[(strip - 1) as usize] = c as u8;
                let mut msgs = vec![xtouch::universal::mc_color_message(colors)];
                msgs.extend(xtouch::universal::mc_lcd_messages(strip - 1, upper, lower));
                Some(msgs)
            }
            _ => None,
        }
    }
}

/// Split concatenated MIDI messages.
/// Surface profiles that speak Mackie Control (LED blink value 1, scribble
/// strips, timecode display).
fn is_mackie(profile: Option<&str>) -> bool {
    matches!(profile, Some("xtouch-universal" | "mackie"))
}

fn split_midi(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let len = match data[i] {
            0xF0 => data[i..]
                .iter()
                .position(|&b| b == 0xF7)
                .map(|p| p + 1)
                .unwrap_or(data.len() - i),
            0x80..=0xBF | 0xE0..=0xEF => 3,
            0xC0..=0xDF => 2,
            _ => 1,
        };
        let end = (i + len).min(data.len());
        out.push(data[i..end].to_vec());
        i = end;
    }
    out
}

fn parse_color(c: Option<&str>) -> LcdColor {
    match c.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("black") => LcdColor::Black,
        Some("red") => LcdColor::Red,
        Some("green") => LcdColor::Green,
        Some("yellow") => LcdColor::Yellow,
        Some("blue") => LcdColor::Blue,
        Some("magenta") => LcdColor::Magenta,
        Some("cyan") => LcdColor::Cyan,
        _ => LcdColor::White,
    }
}

fn match_input(input: &Input, surface: &str, msg: &MidiMessage) -> Option<Hit> {
    if !input.surface.contains(surface) {
        return None;
    }
    let ch_ok = |c: u8| input.channel.is_none_or(|want| want == c);
    match *msg {
        MidiMessage::ControlChange { channel, cc, value }
            if input.cc == Some(cc) && ch_ok(channel) =>
        {
            Some(Hit {
                raw: value,
                norm: value as f64 / 127.0,
                pressed: None,
                ..Default::default()
            })
        }
        MidiMessage::NoteOn {
            channel,
            note,
            velocity,
        } if input.note == Some(note) && ch_ok(channel) => Some(Hit {
            raw: velocity,
            norm: velocity as f64 / 127.0,
            pressed: Some(true),
            ..Default::default()
        }),
        MidiMessage::NoteOff { channel, note, .. }
            if input.note == Some(note) && ch_ok(channel) =>
        {
            Some(Hit {
                raw: 0,
                norm: 0.0,
                pressed: Some(false),
                ..Default::default()
            })
        }
        MidiMessage::PitchBend { channel, value } if input.pitch_bend && ch_ok(channel) => {
            Some(Hit {
                raw: (value >> 7) as u8,
                norm: value as f64 / 16383.0,
                pressed: None,
                ..Default::default()
            })
        }
        MidiMessage::ProgramChange { channel, program }
            if input.program == Some(program) && ch_ok(channel) =>
        {
            Some(Hit {
                raw: 127,
                norm: 1.0,
                pressed: Some(true),
                ..Default::default()
            })
        }
        _ => None,
    }
}

/// Whether a bridge mirrors this key. Keys that come from the bridge's
/// own endpoint are never sent back to it.
fn bridge_wants(b: &BridgeRt, key: &str) -> bool {
    b.cfg.publishes(key)
        && !key
            .strip_prefix("mqtt.")
            .and_then(|r| r.strip_prefix(b.endpoint.as_str()))
            .is_some_and(|r| r.starts_with('.'))
}

fn publish(b: &mut BridgeRt, key: &str, v: &Value, now: f64, fx: &mut Vec<Effect>) {
    if b.sent.get(key).is_some_and(|(_, last)| last == v) {
        return;
    }
    b.sent.insert(key.to_string(), (now, v.clone()));
    fx.push(Effect::MqttPublish {
        endpoint: b.endpoint.clone(),
        topic: b.cfg.state_topic(key),
        payload: v.to_string(),
        retain: b.cfg.retain,
    });
}

fn find_acceleration(a: &Action) -> Option<AccelerationConfig> {
    match a {
        Action::Step { acceleration, .. } => acceleration.clone(),
        Action::Macro(list) => list.iter().find_map(find_acceleration),
        _ => None,
    }
}

fn action_key(a: &Action) -> Option<&str> {
    match a {
        Action::Set { key, .. } | Action::Step { key, .. } | Action::Cycle { key, .. } => Some(key),
        Action::Toggle(key) => Some(key),
        _ => None,
    }
}

/// The action with a selector's choice in the place of `{value}`.
fn chosen(a: &Action, choice: &str) -> Action {
    let put = |t: &String| t.replace("{value}", choice);
    let mut a = a.clone();
    match &mut a {
        Action::Set { value, .. } => {
            *value = Some(value.as_ref().map_or_else(|| choice.to_string(), put));
        }
        Action::Select { to, .. } => *to = put(to),
        Action::Raw { command, .. } => *command = put(command),
        Action::MqttPublish { payload, .. } => *payload = put(payload),
        Action::HttpRequest { path, body, .. } => {
            *path = put(path);
            *body = body.as_ref().map(put);
        }
        Action::Macro(list) => {
            for x in list {
                *x = chosen(x, choice);
            }
        }
        _ => {}
    }
    a
}

/// Whether an action uses `$selector` variables.
fn action_has_vars(a: &Action) -> bool {
    match a {
        Action::Set { key, .. } | Action::Toggle(key) | Action::Cycle { key, .. } => {
            key.contains('$')
        }
        Action::Step {
            key,
            mode_key,
            min_from,
            ..
        } => [Some(key), mode_key.as_ref(), min_from.as_ref()]
            .into_iter()
            .flatten()
            .any(|k| k.contains('$')),
        Action::Raw { endpoint, command } => endpoint.contains('$') || command.contains('$'),
        Action::MqttPublish { topic, payload, .. } => topic.contains('$') || payload.contains('$'),
        Action::HttpRequest { path, body, .. } => {
            path.contains('$') || body.as_ref().is_some_and(|b| b.contains('$'))
        }
        _ => false,
    }
}

fn uses_pressed(a: &Action) -> bool {
    match a {
        Action::Set { value: Some(v), .. } => v.contains("{pressed}"),
        Action::Macro(list) => list.iter().any(uses_pressed),
        _ => false,
    }
}

fn fmt_ctx_value(ctx: Ctx) -> String {
    match ctx.value {
        Some(v) => format_value(Some(&Value::Number(v)), None),
        None => ctx.ticks.to_string(),
    }
}

fn parse_value_template(t: &str, ctx: Ctx) -> Value {
    let t = t.trim();
    match t {
        "{pressed}" => Value::Bool(ctx.pressed),
        "{value}" => Value::Number(ctx.value.unwrap_or(0.0)),
        "true" | "on" => Value::Bool(true),
        "false" | "off" => Value::Bool(false),
        _ => t
            .parse::<f64>()
            .map(Value::Number)
            .unwrap_or_else(|_| Value::Text(t.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: &str = r#"
surfaces:
  x1: { kind: midi, port: "X-Touch One", profile: xtouch-one }
endpoints:
  sdr: { kind: tci, url: "ws://localhost:40001" }
mappings:
  - input: { surface: x1, cc: 88 }
    control: { kind: relative, encoding: { inc_dec: { up: 65, down: 1 } } }
    action:
      step:
        key: radio.sdr.rx1.vfo.a.freq
        mode_key: radio.sdr.rx1.mode
        base: { default: { min: 10, max: 1000 }, CW: 5, FM: { min: 12500, max: 25000 } }
        snap: true
        acceleration: { slow: 4, fast: 16 }
  - input: { surface: x1, cc: 70 }
    control: { kind: absolute, curve: { log: { range_db: 60 } } }
    action: { set: { key: radio.sdr.rx1.volume } }
  - input: { surface: x1, cc: 16 }
    control: { kind: button, mode: latching }
    action: { toggle: radio.sdr.rx1.nr }
  - input: { surface: x1, cc: 8 }
    control: { kind: button }
    action: { set: { key: radio.sdr.tx.tune, value: "{pressed}" } }
  - when: var.shift
    input: { surface: x1, cc: 0 }
    control: { kind: button }
    action: { cycle: { key: radio.sdr.rx1.mode, values: [LSB, USB, CW] } }
  - input: { surface: x1, cc: 1 }
    control: { kind: button, on: long, long_ms: 500 }
    action: { set: { key: var.shift, value: "true" } }
feedback:
  - key: radio.sdr.rx1.nr
    output: { surface: x1, led: { cc: 16 } }
  - key: radio.sdr.rx1.volume
    output: { surface: x1, fader: { cc: 70, touch_note: 110, curve: { log: { range_db: 60 } } } }
  - key: radio.sdr.rx1.vfo.a.freq
    output: { surface: x1, display: segments }
  - key: radio.sdr.tx.swr
    output: { surface: x1, led: { cc: 5, blink_when: "radio.sdr.tx.swr > 2" } }
"#;

    #[test]
    fn http_path_toggles_a_value() {
        let p = Profile::from_yaml(
            r#"
surfaces:
  x: { kind: midi, port: X }
endpoints:
  home: { kind: http, base_url: "http://h" }
mappings:
  - input: { surface: x, cc: 5 }
    control: { kind: button }
    action:
      macro:
        - toggle: var.light
        - http_request: { endpoint: home, path: "/set?item=L1&value={var.light:bool}" }
"#,
        )
        .unwrap();
        let mut e = Engine::new(p);
        let mut paths = Vec::new();
        for (i, v) in [127u8, 0, 127, 0].into_iter().enumerate() {
            let fx = e.handle_midi(
                "x",
                &MidiMessage::ControlChange {
                    channel: 1,
                    cc: 5,
                    value: v,
                },
                i as f64,
            );
            paths.extend(fx.into_iter().filter_map(|f| match f {
                Effect::Http { path, .. } => Some(path),
                _ => None,
            }));
        }
        assert_eq!(
            paths,
            ["/set?item=L1&value=true", "/set?item=L1&value=false"]
        );
    }

    #[test]
    fn min_step_from_a_key() {
        let p = Profile::from_yaml(
            r#"
surfaces:
  x: { kind: midi, port: X }
mappings:
  - input: { surface: x, cc: 88 }
    control: { kind: relative, encoding: twos_complement }
    action:
      step:
        key: radio.r.rx1.vfo.a.freq
        min_from: radio.cat.tune_step
        base: { default: { min: 10, max: 5000 } }
        snap: true
"#,
        )
        .unwrap();
        let mut e = Engine::new(p);
        e.seed_state("radio.r.rx1.vfo.a.freq", Value::Number(7_100_000.0));
        let turn = |e: &mut Engine, t: f64| {
            e.handle_midi(
                "x",
                &MidiMessage::ControlChange {
                    channel: 1,
                    cc: 88,
                    value: 1,
                },
                t,
            );
            e.state()
                .get("radio.r.rx1.vfo.a.freq")
                .and_then(Value::as_f64)
                .unwrap()
        };
        assert_eq!(turn(&mut e, 0.0), 7_100_010.0);
        e.seed_state("radio.cat.tune_step", Value::Number(1000.0));
        assert_eq!(turn(&mut e, 5000.0), 7_101_000.0);
    }

    const SELECT_PROFILE: &str = r#"
surfaces:
  x: { kind: midi, port: X, profile: xtouch-one }
endpoints:
  thetis: { kind: tci, url: "ws://localhost:40001" }
  ftx1: { kind: rigctld, address: "127.0.0.1:4532" }
selectors:
  radio: [thetis, ftx1]
mappings:
  - input: { surface: x, cc: 88 }
    control: { kind: relative, encoding: twos_complement }
    action:
      step:
        key: radio.$radio.rx1.vfo.a.freq
        mode_key: radio.$radio.rx1.mode
        base: { default: 10, CW: 1 }
  - input: { surface: x, cc: 70 }
    control: { kind: absolute, takeover: pickup }
    action: { set: { key: radio.$radio.rx1.volume } }
  - name: Radio
    input: { surface: x, note: 20 }
    control: { kind: button }
    action: { select: { name: radio } }
  - input: { surface: x, note: 21 }
    control: { kind: button }
    action: { select: { name: radio, to: ftx1 } }
feedback:
  - key: radio.$radio.rx1.vfo.a.freq
    output: { surface: x, display: lcd }
  - key: var.radio
    output: { surface: x, led: { note: 20, on_when: "var.radio == ftx1" } }
  - key: radio.$radio.rx1.volume
    output: { surface: x, fader: { cc: 70 } }
"#;

    fn note(n: u8, on: bool) -> MidiMessage {
        if on {
            MidiMessage::NoteOn {
                channel: 1,
                note: n,
                velocity: 127,
            }
        } else {
            MidiMessage::NoteOff {
                channel: 1,
                note: n,
                velocity: 0,
            }
        }
    }

    #[test]
    fn selector_switches_controls_and_feedback_between_radios() {
        let mut e = Engine::new(Profile::from_yaml(SELECT_PROFILE).unwrap());
        assert_eq!(
            e.state().get("var.radio"),
            Some(&Value::Text("thetis".into()))
        );
        e.seed_state("radio.thetis.rx1.vfo.a.freq", Value::Number(7_100_000.0));
        e.seed_state("radio.ftx1.rx1.vfo.a.freq", Value::Number(14_200_000.0));
        e.seed_state("radio.ftx1.rx1.mode", Value::Text("CW".into()));
        e.seed_state("radio.thetis.rx1.volume", Value::Number(0.2));
        e.seed_state("radio.ftx1.rx1.volume", Value::Number(0.8));

        // The jog tunes Thetis.
        let fx = e.handle_midi("x", &cc(88, 1), 0.0);
        assert_eq!(
            sets(&fx),
            vec![(
                "radio.thetis.rx1.vfo.a.freq".into(),
                Value::Number(7_100_010.0)
            )]
        );
        assert!(matches!(&fx[0], Effect::Set { endpoint, .. } if endpoint == "thetis"));

        // Switch: LED on, the fader moves to the FTX-1's volume.
        let fx = e.handle_midi("x", &note(20, true), 1000.0);
        e.handle_midi("x", &note(20, false), 1050.0);
        assert_eq!(
            e.state().get("var.radio"),
            Some(&Value::Text("ftx1".into()))
        );
        let out = midi(&fx);
        assert!(out.contains(&vec![0x90, 20, 127]), "{out:?}");
        assert!(out.contains(&vec![0xB0, 70, 102]), "{out:?}");
        assert!(fx
            .iter()
            .any(|f| matches!(f, Effect::Log(t) if t.contains("ftx1 selected"))));

        // Now the same jog tunes the FTX-1, with its CW step.
        let fx = e.handle_midi("x", &cc(88, 1), 2000.0);
        assert_eq!(
            sets(&fx),
            vec![(
                "radio.ftx1.rx1.vfo.a.freq".into(),
                Value::Number(14_200_001.0)
            )]
        );
        assert!(matches!(&fx[0], Effect::Set { endpoint, .. } if endpoint == "ftx1"));

        // Feedback from the radio that is not selected is not shown.
        let fx = e.handle_state(
            "radio.thetis.rx1.vfo.a.freq",
            Value::Number(7_000_000.0),
            3000.0,
        );
        assert!(midi(&fx).is_empty());
        let fx = e.handle_state(
            "radio.ftx1.rx1.vfo.a.freq",
            Value::Number(14_000_000.0),
            3000.0,
        );
        assert!(!midi(&fx).is_empty());

        // The pickup knob has to reach the FTX-1's volume before it acts.
        assert!(sets(&e.handle_midi("x", &cc(70, 10), 4000.0)).is_empty());

        // Next wraps around; direct select stays put.
        e.handle_midi("x", &note(20, true), 5000.0);
        assert_eq!(
            e.state().get("var.radio"),
            Some(&Value::Text("thetis".into()))
        );
        e.handle_midi("x", &note(21, true), 6000.0);
        e.handle_midi("x", &note(21, true), 7000.0);
        assert_eq!(
            e.state().get("var.radio"),
            Some(&Value::Text("ftx1".into()))
        );
    }

    #[test]
    fn selector_mistakes_are_reported() {
        let bad = SELECT_PROFILE
            .replace("to: ftx1", "to: ic7300")
            .replace("radio.$radio.rx1.volume } }", "radio.$rig.rx1.volume } }");
        let err = Profile::from_yaml(&bad).unwrap_err().to_string();
        assert!(err.contains("'ic7300' is not one of radio"), "{err}");
        assert!(err.contains("'$rig' is not a selector"), "{err}");
        let err = Profile::from_yaml(&SELECT_PROFILE.replace("name: radio, to", "name: band, to"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no selector 'band'"), "{err}");
    }

    #[test]
    fn feedback_when_switches_the_display() {
        let p = Profile::from_yaml(
            r#"
surfaces:
  x: { kind: midi, port: "X-Touch One", profile: xtouch-one }
mappings:
  - input: { surface: x, cc: 0 }
    control: { kind: button, mode: momentary }
    action: { set: { key: var.shift, value: "{pressed}" } }
feedback:
  - text: "BW|{radio.r.rx1.filter.width:int}"
    when: "!var.shift"
    output: { surface: x, display: lcd }
  - text: "DRIVE|{radio.r.tx.drive:int}"
    when: "var.shift"
    output: { surface: x, display: lcd }
"#,
        )
        .unwrap();
        let mut e = Engine::new(p);
        e.seed_state("radio.r.rx1.filter.width", Value::Number(2400.0));
        e.seed_state("radio.r.tx.drive", Value::Number(40.0));
        let text = |fx: &[Effect]| -> String {
            fx.iter()
                .filter_map(|f| match f {
                    Effect::Midi { bytes, .. } if bytes.first() == Some(&0xF0) => {
                        Some(String::from_utf8_lossy(bytes).to_string())
                    }
                    _ => None,
                })
                .collect()
        };
        let all = text(&e.refresh_all(None, 0.0));
        assert!(all.contains("2400") && !all.contains("DRIVE"), "{all}");
        let press = |v: u8| MidiMessage::ControlChange {
            channel: 1,
            cc: 0,
            value: v,
        };
        let shown = text(&e.handle_midi("x", &press(127), 1.0));
        assert!(shown.contains("DRIVE") && shown.contains("40"), "{shown}");
        // drive changes show while SHIFT is held, the width does not
        let fx = e.handle_state("radio.r.tx.drive", Value::Number(41.0), 1.1);
        assert!(text(&fx).contains("41"));
        let fx = e.handle_state("radio.r.rx1.filter.width", Value::Number(2500.0), 1.2);
        assert!(text(&fx).is_empty());
        let back = text(&e.handle_midi("x", &press(0), 2.0));
        assert!(back.contains("2500"), "{back}");
    }

    #[test]
    fn one_rule_for_two_surfaces() {
        let p = Profile::from_yaml(
            r#"
surfaces:
  usb: { kind: midi, port: "X-Touch", profile: xtouch-universal }
  eth: { kind: xctl, address: "10.0.0.2", profile: xtouch-universal }
mappings:
  - input: { surface: [usb, eth], channel: 1, pitch_bend: true }
    control: { kind: absolute }
    action: { set: { key: radio.sdr.rx1.volume } }
  - input: { surface: [usb, eth], note: 16 }
    control: { kind: button, mode: latching }
    action: { toggle: radio.sdr.rx1.mute }
feedback:
  - key: radio.sdr.rx1.volume
    output: { surface: [usb, eth], channel: 1, fader: {} }
  - key: radio.sdr.rx1.mute
    output: { surface: [usb, eth], led: { note: 16 } }
"#,
        )
        .unwrap();
        let mut e = Engine::new(p);
        let to = |fx: &[Effect], sf: &str| -> Vec<Vec<u8>> {
            fx.iter()
                .filter_map(|f| match f {
                    Effect::Midi { surface, bytes } if surface == sf => Some(bytes.clone()),
                    _ => None,
                })
                .collect()
        };
        // A button on the Ethernet unit lights the LED on both.
        let fx = e.handle_midi(
            "eth",
            &MidiMessage::NoteOn {
                channel: 1,
                note: 16,
                velocity: 127,
            },
            0.0,
        );
        assert_eq!(to(&fx, "usb"), vec![vec![0x90, 16, 127]]);
        assert_eq!(to(&fx, "eth"), vec![vec![0x90, 16, 127]]);
        // Moving the USB fader moves the Ethernet fader, not the USB one.
        let fx = e.handle_midi(
            "usb",
            &MidiMessage::PitchBend {
                channel: 1,
                value: 16383,
            },
            1000.0,
        );
        assert!(to(&fx, "usb").is_empty());
        assert_eq!(to(&fx, "eth").len(), 1);
        assert_eq!(to(&fx, "eth")[0][0], 0xE0);
    }

    fn engine() -> Engine {
        Engine::new(Profile::from_yaml(PROFILE).unwrap())
    }

    fn cc(cc: u8, value: u8) -> MidiMessage {
        MidiMessage::ControlChange {
            channel: 1,
            cc,
            value,
        }
    }

    fn sets(fx: &[Effect]) -> Vec<(String, Value)> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Set { key, value, .. } => Some((key.clone(), value.clone())),
                _ => None,
            })
            .collect()
    }

    fn midi(fx: &[Effect]) -> Vec<Vec<u8>> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Midi { bytes, .. } => Some(bytes.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn jog_steps_by_mode_and_shows_frequency() {
        let mut e = engine();
        e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(7_074_003.0), 0.0);
        e.handle_state("radio.sdr.rx1.mode", Value::Text("CW".into()), 0.0);
        let fx = e.handle_midi("x1", &cc(88, 65), 1000.0);
        assert_eq!(
            sets(&fx),
            vec![(
                "radio.sdr.rx1.vfo.a.freq".into(),
                Value::Number(7_074_010.0)
            )]
        );
        assert_eq!(midi(&fx), vec![xtouch::segment_sysex(0x41, "7.074.010")]);
        let fx = e.handle_midi("x1", &cc(88, 1), 3000.0);
        assert_eq!(sets(&fx)[0].1, Value::Number(7_074_005.0));
    }

    #[test]
    fn fast_jog_accelerates() {
        let mut e = engine();
        e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(14_000_000.0), 0.0);
        let mut t = 1000.0;
        let mut last = 0.0;
        for _ in 0..40 {
            t += 50.0; // 20 ticks per second, the X-Touch maximum
            let fx = e.handle_midi("x1", &cc(88, 65), t);
            last = sets(&fx)[0].1.as_f64().unwrap();
        }
        let prev = last;
        t += 50.0;
        let fx = e.handle_midi("x1", &cc(88, 65), t);
        assert_eq!(sets(&fx)[0].1.as_f64().unwrap() - prev, 1000.0); // max step
    }

    #[test]
    fn slow_steps_finer_than_snap_grid_still_move() {
        let r = StepRange {
            min: 100.0,
            max: Some(10_000.0),
            snap: Some(1000.0),
        };
        let step = r.step_at(0.0);
        assert_eq!(snap(7_100_000.0 + step, r.grid().min(step)), 7_100_100.0);
        let fast = r.step_at(1.0);
        assert_eq!(snap(7_100_100.0 + fast, r.grid().min(fast)), 7_110_000.0);
    }

    #[test]
    fn fm_snaps_to_channel_grid() {
        let mut e = engine();
        e.handle_state(
            "radio.sdr.rx1.vfo.a.freq",
            Value::Number(145_503_000.0),
            0.0,
        );
        e.handle_state("radio.sdr.rx1.mode", Value::Text("NFM".into()), 0.0);
        let fx = e.handle_midi("x1", &cc(88, 65), 1000.0);
        assert_eq!(sets(&fx)[0].1, Value::Number(145_512_500.0));
    }

    #[test]
    fn stale_echo_is_ignored_during_spin() {
        let mut e = engine();
        e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(14_000_000.0), 0.0);
        e.handle_midi("x1", &cc(88, 65), 1000.0);
        e.handle_midi("x1", &cc(88, 65), 1500.0);
        // An old echo arrives: ignored.
        e.handle_state(
            "radio.sdr.rx1.vfo.a.freq",
            Value::Number(14_000_010.0),
            1510.0,
        );
        assert_eq!(
            e.state().get("radio.sdr.rx1.vfo.a.freq"),
            Some(&Value::Number(14_000_020.0))
        );
        // Later changes from the radio are taken.
        e.handle_state(
            "radio.sdr.rx1.vfo.a.freq",
            Value::Number(7_000_000.0),
            2000.0,
        );
        assert_eq!(
            e.state().get("radio.sdr.rx1.vfo.a.freq"),
            Some(&Value::Number(7_000_000.0))
        );
    }

    #[test]
    fn fader_sets_log_volume_and_motor_follows_radio() {
        let mut e = engine();
        let fx = e.handle_midi("x1", &cc(70, 127), 0.0);
        assert_eq!(sets(&fx)[0].1, Value::Number(1.0));
        // No motor feedback while the user moves the fader.
        assert!(midi(&fx).is_empty());
        // The radio changes the volume later: motor moves to −30 dB = half way.
        let fx = e.handle_state(
            "radio.sdr.rx1.volume",
            Value::Number(10f64.powf(-1.5)),
            2000.0,
        );
        assert_eq!(midi(&fx), vec![vec![0xB0, 70, 64]]);
        // While touched, no motor movement.
        e.handle_midi(
            "x1",
            &MidiMessage::NoteOn {
                channel: 1,
                note: 110,
                velocity: 127,
            },
            3000.0,
        );
        let fx = e.handle_state("radio.sdr.rx1.volume", Value::Number(1.0), 3100.0);
        assert!(midi(&fx).is_empty());
    }

    #[test]
    fn latching_button_toggles_and_led_follows() {
        let mut e = engine();
        let fx = e.handle_midi("x1", &cc(16, 127), 0.0);
        assert_eq!(sets(&fx)[0].1, Value::Bool(true));
        assert_eq!(midi(&fx), vec![vec![0xB0, 16, 127]]);
        assert!(e.handle_midi("x1", &cc(16, 0), 100.0).is_empty());
        // Switched off in the SDR software: LED follows.
        let fx = e.handle_state("radio.sdr.rx1.nr", Value::Bool(false), 1000.0);
        assert_eq!(midi(&fx), vec![vec![0xB0, 16, 0]]);
    }

    #[test]
    fn momentary_button_holds_value_while_pressed() {
        let mut e = engine();
        let fx = e.handle_midi("x1", &cc(8, 127), 0.0);
        assert_eq!(sets(&fx)[0].1, Value::Bool(true));
        let fx = e.handle_midi("x1", &cc(8, 0), 300.0);
        assert_eq!(sets(&fx)[0].1, Value::Bool(false));
    }

    #[test]
    fn long_press_sets_layer_and_condition_applies() {
        let mut e = engine();
        e.handle_state("radio.sdr.rx1.mode", Value::Text("LSB".into()), 0.0);
        // Without shift the mode button does nothing.
        assert!(sets(&e.handle_midi("x1", &cc(0, 127), 10.0)).is_empty());
        e.handle_midi("x1", &cc(1, 127), 100.0);
        assert!(e.tick(400.0).is_empty());
        e.tick(700.0);
        assert_eq!(e.state().get("var.shift"), Some(&Value::Bool(true)));
        let fx = e.handle_midi("x1", &cc(0, 127), 800.0);
        assert_eq!(sets(&fx)[0].1, Value::Text("USB".into()));
    }

    #[test]
    fn radio_answer_wins_for_modes_and_cycle_understands_families() {
        let mut e = engine();
        e.handle_state("radio.sdr.rx1.mode", Value::Text("USB".into()), 0.0);
        e.handle_midi("x1", &cc(1, 127), 10.0); // shift via long press
        e.tick(600.0);
        let fx = e.handle_midi("x1", &cc(0, 127), 700.0);
        assert_eq!(sets(&fx)[0].1, Value::Text("CW".into()));
        // Thetis answers with CWL right away: taken.
        e.handle_state("radio.sdr.rx1.mode", Value::Text("CWL".into()), 720.0);
        assert_eq!(
            e.state().get("radio.sdr.rx1.mode"),
            Some(&Value::Text("CWL".into()))
        );
        // Cycling on from CWL continues after CW.
        let fx = e.handle_midi("x1", &cc(0, 127), 2000.0);
        assert_eq!(sets(&fx)[0].1, Value::Text("LSB".into()));
    }

    #[test]
    fn swr_alarm_blinks() {
        let mut e = engine();
        let fx = e.handle_state("radio.sdr.tx.swr", Value::Number(3.0), 0.0);
        assert_eq!(midi(&fx), vec![vec![0xB0, 5, xtouch::LED_BLINK]]);
    }

    const BRIDGED: &str = r#"
surfaces:
  x1: { kind: midi, port: "X-Touch One" }
endpoints:
  sdr: { kind: tci, url: "ws://localhost:40001" }
  broker:
    kind: mqtt
    url: "mqtt://localhost"
    subscribe: ["shack/#"]
    bridge:
      topic: m2c
      publish: ["radio.*", "mqtt.*"]
      commands: ["radio.sdr.rx1.vfo.a.freq", "radio.sdr.tx.*"]
      interval_ms: 100
safety: { ptt_timeout_s: 60, max_drive: 40 }
mappings:
  - input: { surface: x1, note: 1 }
    control: { kind: button, mode: latching }
    action: { set: { key: radio.sdr.tx.ptt, value: "{pressed}" } }
"#;

    fn bridged() -> Engine {
        Engine::new(Profile::from_yaml(BRIDGED).unwrap())
    }

    fn published(fx: &[Effect]) -> Vec<(String, String)> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::MqttPublish { topic, payload, .. } => {
                    Some((topic.clone(), payload.clone()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn bridge_publishes_changes_only() {
        let mut e = bridged();
        let fx = e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(7_074_000.0), 0.0);
        // The band the frequency is in goes out with it.
        assert_eq!(
            published(&fx),
            vec![
                ("m2c/radio/sdr/rx1/vfo/a/freq".into(), "7074000".into()),
                ("m2c/radio/sdr/rx1/band".into(), "40m".into()),
            ]
        );
        // Same value again: nothing.
        let fx = e.handle_state(
            "radio.sdr.rx1.vfo.a.freq",
            Value::Number(7_074_000.0),
            500.0,
        );
        assert!(published(&fx).is_empty());
        let fx = e.handle_state("radio.sdr.tx.ptt", Value::Bool(true), 500.0);
        assert_eq!(
            published(&fx),
            vec![("m2c/radio/sdr/tx/ptt".into(), "ON".into())]
        );
        // The bridge's own MQTT keys are not echoed; other keys are not
        // published unless listed.
        let fx = e.handle_state("mqtt.broker.shack.antenna", Value::Number(2.0), 500.0);
        assert!(published(&fx).is_empty());
        let fx = e.handle_state("var.layer", Value::Text("B".into()), 500.0);
        assert!(published(&fx).is_empty());
    }

    #[test]
    fn bridge_throttles_fast_values() {
        let mut e = bridged();
        let k = "radio.sdr.rx1.meter.s";
        assert_eq!(
            published(&e.handle_state(k, Value::Number(-90.0), 0.0)).len(),
            1
        );
        assert!(published(&e.handle_state(k, Value::Number(-80.0), 20.0)).is_empty());
        assert!(published(&e.handle_state(k, Value::Number(-70.0), 40.0)).is_empty());
        assert!(published(&e.tick(60.0)).is_empty());
        // The latest value goes out once the interval is over.
        assert_eq!(
            published(&e.tick(100.0)),
            vec![("m2c/radio/sdr/rx1/meter/s".into(), "-70".into())]
        );
        assert!(published(&e.tick(200.0)).is_empty());
    }

    #[test]
    fn bridge_snapshot_sends_everything() {
        let mut e = bridged();
        e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(14e6), 0.0);
        e.handle_state("radio.sdr.rx1.mode", Value::Text("USB".into()), 0.0);
        let mut got = published(&e.bridge_snapshot("broker", 10.0));
        got.sort();
        assert_eq!(
            got,
            vec![
                ("m2c/radio/sdr/rx1/band".into(), "20m".into()),
                ("m2c/radio/sdr/rx1/mode".into(), "USB".into()),
                ("m2c/radio/sdr/rx1/vfo/a/freq".into(), "14000000".into()),
            ]
        );
    }

    #[test]
    fn remote_commands_are_checked() {
        let mut e = bridged();
        let fx = e.remote_set(
            "broker",
            "radio.sdr.rx1.vfo.a.freq",
            Value::Number(7e6),
            0.0,
        );
        assert_eq!(
            sets(&fx),
            vec![("radio.sdr.rx1.vfo.a.freq".into(), Value::Number(7e6))]
        );
        // The new value (and its band) is also confirmed on the state topic.
        assert_eq!(published(&fx).len(), 2);
        let fx = e.remote_set(
            "broker",
            "radio.sdr.rx1.mode",
            Value::Text("CW".into()),
            0.0,
        );
        assert!(sets(&fx).is_empty());
        assert!(matches!(&fx[0], Effect::Log(m) if m.contains("not listed")));
        // Unknown bridge.
        assert!(sets(&e.remote_set("x", "radio.sdr.tx.ptt", Value::Bool(true), 0.0)).is_empty());
    }

    #[test]
    fn drive_ceiling_holds_for_every_source() {
        let mut e = bridged();
        let fx = e.remote_set("broker", "radio.sdr.tx.drive", Value::Number(100.0), 0.0);
        assert_eq!(
            sets(&fx),
            vec![("radio.sdr.tx.drive".into(), Value::Number(40.0))]
        );
        let fx = e.set_external("radio.sdr.tx.tune_drive", Value::Number(80.0), 0.0);
        assert_eq!(
            sets(&fx),
            vec![("radio.sdr.tx.tune_drive".into(), Value::Number(40.0))]
        );
        let fx = e.set_external("radio.sdr.tx.drive", Value::Number(25.0), 0.0);
        assert_eq!(
            sets(&fx),
            vec![("radio.sdr.tx.drive".into(), Value::Number(25.0))]
        );
    }

    #[test]
    fn interlock_keys_one_radio_at_a_time() {
        let yaml = r#"
name: t
surfaces: {}
endpoints:
  a: { kind: tci, url: "ws://localhost:40001" }
  b: { kind: rigctld, address: "127.0.0.1:4532" }
safety: { interlock: true }
mappings: []
"#;
        let mut e = Engine::new(Profile::from_yaml(yaml).unwrap());
        e.handle_state("radio.a.tx.ptt", Value::Bool(true), 0.0);
        let fx = e.set_external("radio.b.tx.ptt", Value::Bool(true), 1.0);
        assert!(sets(&fx).is_empty());
        assert!(fx
            .iter()
            .any(|f| matches!(f, Effect::Log(l) if l.contains("interlock"))));
        // TUNE counts too; releasing is always allowed.
        assert!(sets(&e.set_external("radio.b.tx.tune", Value::Bool(true), 2.0)).is_empty());
        assert_eq!(
            sets(&e.set_external("radio.b.tx.ptt", Value::Bool(false), 3.0)).len(),
            1
        );
        // The same radio may be keyed again; once a is off, b may key.
        assert_eq!(
            sets(&e.set_external("radio.a.tx.tune", Value::Bool(true), 4.0)).len(),
            1
        );
        e.handle_state("radio.a.tx.ptt", Value::Bool(false), 5.0);
        e.handle_state("radio.a.tx.tune", Value::Bool(false), 5.0);
        assert_eq!(
            sets(&e.set_external("radio.b.tx.ptt", Value::Bool(true), 6.0)).len(),
            1
        );
    }

    #[test]
    fn ptt_timeout_releases_keyed_tx() {
        let mut e = bridged();
        e.remote_set("broker", "radio.sdr.tx.ptt", Value::Bool(true), 1000.0);
        assert!(sets(&e.tick(60_000.0)).is_empty());
        let fx = e.tick(61_000.0);
        assert_eq!(
            sets(&fx),
            vec![("radio.sdr.tx.ptt".into(), Value::Bool(false))]
        );
        assert!(sets(&e.tick(200_000.0)).is_empty());

        // Released in time: no timeout later.
        e.remote_set("broker", "radio.sdr.tx.ptt", Value::Bool(true), 300_000.0);
        e.handle_state("radio.sdr.tx.ptt", Value::Bool(false), 301_000.0);
        assert!(sets(&e.tick(400_000.0)).is_empty());

        // Keyed from a control: same rule.
        let on = MidiMessage::NoteOn {
            channel: 0,
            note: 1,
            velocity: 127,
        };
        e.handle_midi("x1", &on, 500_000.0);
        assert_eq!(e.state().get("radio.sdr.tx.ptt"), Some(&Value::Bool(true)));
        let fx = e.tick(560_000.0);
        assert_eq!(
            sets(&fx),
            vec![("radio.sdr.tx.ptt".into(), Value::Bool(false))]
        );
    }

    #[test]
    fn glob_patterns() {
        use crate::config::glob_match;
        assert!(glob_match("radio.*", "radio.sdr.rx1.mode"));
        assert!(glob_match("radio.*.meter.*", "radio.sdr.rx1.meter.s"));
        assert!(!glob_match("radio.*.meter.*", "radio.sdr.rx1.mode"));
        assert!(glob_match("radio.sdr.tx.ptt", "radio.sdr.tx.ptt"));
        assert!(!glob_match("radio.sdr.tx", "radio.sdr.tx.ptt"));
        assert!(glob_match("*", "anything"));
    }

    #[test]
    fn custom_led_values_and_bar_range() {
        let yaml = r#"
surfaces:
  lp: { kind: midi, port: "LPMiniMK3 MIDI", profile: launchpad-mini-mk3 }
feedback:
  - key: radio.sdr.rx1.nr
    output: { surface: lp, led: { note: 11, on_value: 21, off_value: 1, blink_value: 5, blink_channel: 2, blink_when: "radio.sdr.tx.swr > 2" } }
  - key: radio.sdr.rx1.volume
    output: { surface: lp, channel: 1, bar: { cc: 9, min: 0, max: 1, out_range: [1, 13] } }
"#;
        let mut e = Engine::new(Profile::from_yaml(yaml).unwrap());
        let fx = e.handle_state("radio.sdr.rx1.nr", Value::Bool(true), 0.0);
        assert_eq!(midi(&fx), vec![vec![0x90, 11, 21]]);
        let fx = e.handle_state("radio.sdr.rx1.nr", Value::Bool(false), 0.0);
        assert_eq!(midi(&fx), vec![vec![0x90, 11, 1]]);
        let fx = e.handle_state("radio.sdr.tx.swr", Value::Number(3.0), 0.0);
        assert_eq!(midi(&fx), vec![vec![0x91, 11, 5]]);
        let fx = e.handle_state("radio.sdr.rx1.volume", Value::Number(1.0), 0.0);
        assert_eq!(midi(&fx), vec![vec![0xB0, 9, 13]]);
        let fx = e.handle_state("radio.sdr.rx1.volume", Value::Number(0.5), 0.0);
        assert_eq!(midi(&fx), vec![vec![0xB0, 9, 7]]);
    }

    #[test]
    fn streamdeck_keys_get_colour_and_text() {
        let yaml = r#"
surfaces:
  deck: { kind: streamdeck }
feedback:
  - key: radio.sdr.rx1.nr
    output: { surface: deck, color: red, led: { note: 3 } }
  - text: "{radio.sdr.rx1.mode}"
    output: { surface: deck, display: key4 }
"#;
        let mut e = Engine::new(Profile::from_yaml(yaml).unwrap());
        let fx = e.handle_state("radio.sdr.rx1.nr", Value::Bool(true), 0.0);
        assert_eq!(
            midi(&fx),
            vec![streamdeck::led_message(3, 1, LcdColor::Red)]
        );
        let fx = e.handle_state("radio.sdr.rx1.mode", Value::Text("USB".into()), 0.0);
        assert_eq!(
            midi(&fx),
            vec![streamdeck::text_message(
                streamdeck::Target::Key(4),
                None,
                "USB"
            )]
        );
    }

    fn sync_engine(rules: &str) -> Engine {
        let text = format!(
            "name: t\nendpoints:\n  a: {{ kind: rigctld, address: \"h:1\" }}\n  b: {{ kind: rigctld, address: \"h:2\" }}\nsync:\n{rules}"
        );
        Engine::new(Profile::from_yaml(&text).unwrap())
    }

    fn synced(fx: &[Effect]) -> Vec<(String, String)> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Set { key, value, .. } => Some((key.clone(), value.to_string())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sync_one_way() {
        let mut e =
            sync_engine("  - { from: radio.a.rx1.vfo.a.freq, to: radio.b.rx1.vfo.a.freq }\n");
        let fx = e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(14074000.0), 0.0);
        assert_eq!(
            synced(&fx),
            vec![("radio.b.rx1.vfo.a.freq".into(), "14074000".into())]
        );
        // The other way nothing happens.
        let fx = e.handle_state("radio.b.rx1.vfo.a.freq", Value::Number(7074000.0), 5000.0);
        assert!(synced(&fx).is_empty());
    }

    #[test]
    fn sync_both_ways_without_echo() {
        let mut e =
            sync_engine("  - keys: [radio.a.rx1.mode, radio.b.rx1.mode]\n    map: { SAM: AM }\n");
        let fx = e.handle_state("radio.a.rx1.mode", Value::Text("USB".into()), 0.0);
        assert_eq!(synced(&fx), vec![("radio.b.rx1.mode".into(), "USB".into())]);
        // b's answer is the same value: nothing goes back to a.
        let fx = e.handle_state("radio.b.rx1.mode", Value::Text("USB".into()), 10.0);
        assert!(synced(&fx).is_empty());
        let fx = e.handle_state("radio.b.rx1.mode", Value::Text("CWU".into()), 20.0);
        assert_eq!(synced(&fx), vec![("radio.a.rx1.mode".into(), "CWU".into())]);
        let fx = e.handle_state("radio.a.rx1.mode", Value::Text("SAM".into()), 30.0);
        assert_eq!(synced(&fx), vec![("radio.b.rx1.mode".into(), "AM".into())]);
    }

    #[test]
    fn sync_follows_tuning_from_a_control() {
        let mut e = sync_engine("  - keys: [radio.a.rx1.vfo.a.freq, radio.b.rx1.vfo.a.freq]\n");
        let fx = e.set_external("radio.a.rx1.vfo.a.freq", Value::Number(100.0), 0.0);
        assert_eq!(synced(&fx).len(), 2); // a, then b
        e.set_external("radio.a.rx1.vfo.a.freq", Value::Number(120.0), 10.0);
        // b's late answer for the old value must not pull a back.
        let fx = e.handle_state("radio.b.rx1.vfo.a.freq", Value::Number(100.0), 20.0);
        assert!(synced(&fx).is_empty());
    }

    #[test]
    fn sync_switch() {
        let mut e = sync_engine(
            "  - { from: radio.a.rx1.vfo.a.freq, to: radio.b.rx1.vfo.a.freq, when: var.sync }\n",
        );
        let fx = e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(100.0), 0.0);
        assert!(synced(&fx).is_empty());
        // Switching on copies the current value.
        let fx = e.set_external("var.sync", Value::Bool(true), 10.0);
        assert_eq!(synced(&fx).last().unwrap().0, "radio.b.rx1.vfo.a.freq");
    }

    #[test]
    fn release_buttons_unsticks_shift_and_ptt() {
        let text = "name: t
surfaces:
  x: { kind: midi, port: X }
  y: { kind: midi, port: Y }
endpoints:
  a: { kind: rigctld, address: \"h:1\" }
mappings:
  - input: { surface: x, cc: 0 }
    control: { kind: button, mode: momentary }
    action: { set: { key: var.shift, value: \"{pressed}\" } }
  - input: { surface: x, cc: 1 }
    control: { kind: button, mode: momentary }
    action: { set: { key: radio.a.tx.ptt, value: \"{pressed}\" } }
";
        let mut e = Engine::new(Profile::from_yaml(text).unwrap());
        let cc = |n, v| MidiMessage::ControlChange {
            channel: 1,
            cc: n,
            value: v,
        };
        e.handle_midi("x", &cc(0, 127), 0.0);
        e.handle_midi("x", &cc(1, 127), 0.0);
        assert!(e.state().get("var.shift").unwrap().as_bool());
        // another controller connecting leaves them alone
        e.release_buttons(Some("y"), 10.0);
        assert!(e.state().get("var.shift").unwrap().as_bool());
        // the releases were lost while x was away: it comes back
        let fx = e.release_buttons(Some("x"), 20.0);
        assert!(!e.state().get("var.shift").unwrap().as_bool());
        assert!(
            fx.iter().any(|f| matches!(f, Effect::Set { key, value, .. }
                if key.ends_with("tx.ptt") && *value == Value::Bool(false))),
            "{fx:?}"
        );
        // after a reload the engine is new, but a var left on is still released
        let mut e2 = Engine::new(Profile::from_yaml(text).unwrap());
        e2.seed_state("var.shift", Value::Bool(true));
        e2.release_buttons(None, 0.0);
        assert!(!e2.state().get("var.shift").unwrap().as_bool());
        // nothing held: nothing sent
        assert!(e2.release_buttons(None, 1.0).is_empty());
    }

    #[test]
    fn sync_button_momentary_and_latching() {
        let text = "name: t
surfaces:
  x: { kind: midi, port: X }
endpoints:
  a: { kind: rigctld, address: \"h:1\" }
  b: { kind: rigctld, address: \"h:2\" }
sync:
  - { from: radio.a.rx1.vfo.a.freq, to: radio.b.rx1.vfo.a.freq, when: var.sync }
mappings:
  - input: { surface: x, cc: 1 }
    control: { kind: button, mode: momentary }
    action: { set: { key: var.sync, value: \"{pressed}\" } }
  - input: { surface: x, cc: 2 }
    control: { kind: button }
    action: { toggle: var.sync }
";
        let mut e = Engine::new(Profile::from_yaml(text).unwrap());
        let cc = |n, v| MidiMessage::ControlChange {
            channel: 1,
            cc: n,
            value: v,
        };
        e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(100.0), 0.0);
        // held: copies, and follows while held
        let fx = e.handle_midi("x", &cc(1, 127), 10.0);
        assert_eq!(
            synced(&fx),
            vec![("radio.b.rx1.vfo.a.freq".into(), "100".into())]
        );
        let fx = e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(200.0), 2000.0);
        assert_eq!(synced(&fx).len(), 1);
        // released: no more copies
        e.handle_midi("x", &cc(1, 0), 3000.0);
        let fx = e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(300.0), 5000.0);
        assert!(synced(&fx).is_empty());
        // latching: on with one press, off with the next
        let fx = e.handle_midi("x", &cc(2, 127), 6000.0);
        assert_eq!(
            synced(&fx),
            vec![("radio.b.rx1.vfo.a.freq".into(), "300".into())]
        );
        e.handle_midi("x", &cc(2, 0), 6100.0);
        e.handle_midi("x", &cc(2, 127), 7000.0);
        let fx = e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(400.0), 9000.0);
        assert!(synced(&fx).is_empty());
    }

    #[test]
    fn sync_with_a_formula() {
        // A 2 m transverter on a 28 MHz IF: the IF radio follows the 2 m dial.
        let mut e = sync_engine(
            "  - { from: radio.a.rx1.vfo.a.freq, to: radio.b.rx1.vfo.a.freq, formula: \"= value - 116000000\" }\n",
        );
        let fx = e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(144_300_000.0), 0.0);
        assert_eq!(
            synced(&fx),
            vec![("radio.b.rx1.vfo.a.freq".into(), "28300000".into())]
        );
        let bad =
            "name: t\nsync:\n  - { keys: [radio.a.x, radio.b.x], formula: \"= value * 2\" }\n";
        assert!(Profile::from_yaml(bad).is_err());
        let bad =
            "name: t\nsync:\n  - { from: radio.a.x, to: radio.b.x, formula: \"= value *\" }\n";
        assert!(Profile::from_yaml(bad).is_err());
    }

    #[test]
    fn set_and_feedback_with_formulas() {
        let text = "name: t
surfaces:
  x: { kind: midi, port: X }
endpoints:
  a: { kind: rigctld, address: \"h:1\" }
mappings:
  - input: { surface: x, cc: 1 }
    control: { kind: button }
    action: { set: { key: radio.a.rx1.vfo.a.freq, value: \"= {radio.a.rx1.vfo.a.freq} + 455000\" } }
  - input: { surface: x, cc: 2 }
    control: { kind: absolute }
    action: { set: { key: radio.a.tx.drive, value: \"= round(value * 50)\" } }
feedback:
  - { text: \"{= {radio.a.rx1.vfo.a.freq} / 1000 :1}\", output: { surface: x, led: { cc: 9 } }, when: \"= {radio.a.tx.swr} < 3\" }
";
        let mut e = Engine::new(Profile::from_yaml(text).unwrap());
        let cc = |n, v| MidiMessage::ControlChange {
            channel: 1,
            cc: n,
            value: v,
        };
        // No frequency yet: nothing is set.
        assert!(synced(&e.handle_midi("x", &cc(1, 127), 0.0)).is_empty());
        e.handle_midi("x", &cc(1, 0), 10.0);
        e.handle_state("radio.a.rx1.vfo.a.freq", Value::Number(7_000_000.0), 100.0);
        let fx = e.handle_midi("x", &cc(1, 127), 200.0);
        assert_eq!(
            synced(&fx),
            vec![("radio.a.rx1.vfo.a.freq".into(), "7455000".into())]
        );
        let fx = e.handle_midi("x", &cc(2, 127), 300.0);
        assert_eq!(synced(&fx), vec![("radio.a.tx.drive".into(), "50".into())]);
        let bad = text.replace("+ 455000", "+");
        assert!(Profile::from_yaml(&bad).is_err());
    }

    #[test]
    fn sync_refuses_transmit_keys() {
        let text = "name: t\nsync:\n  - { from: radio.a.tx.ptt, to: radio.b.tx.ptt }\n";
        assert!(Profile::from_yaml(text).is_err());
    }
    #[test]
    fn band_follows_the_frequency_and_runs_automations() {
        let p = Profile::from_yaml(
            r#"
name: t
endpoints:
  ftx1: { kind: rigctld, address: "127.0.0.1:4532" }
  shack: { kind: mqtt, url: "mqtt://127.0.0.1:1883" }
automations:
  - name: Beam on 20m
    on: radio.ftx1.rx1.band
    is: [20m, 17m]
    do:
      - mqtt_publish: { endpoint: shack, topic: ant/select, payload: "beam {radio.ftx1.rx1.band}" }
  - on: radio.ftx1.rx1.band
    is: 40m
    do: [ { set: { key: var.antenna, value: dipole } } ]
"#,
        )
        .unwrap();
        let mut e = Engine::new(p);
        let fx = e.handle_state(
            "radio.ftx1.rx1.vfo.a.freq",
            Value::Number(14_074_000.0),
            0.0,
        );
        assert_eq!(
            e.state.get("radio.ftx1.rx1.band"),
            Some(&Value::Text("20m".into()))
        );
        assert!(
            fx.iter()
                .any(|f| matches!(f, Effect::MqttPublish { payload, .. } if payload == "beam 20m")),
            "{fx:?}"
        );
        // Same band again: nothing runs.
        let fx = e.handle_state(
            "radio.ftx1.rx1.vfo.a.freq",
            Value::Number(14_200_000.0),
            100.0,
        );
        assert!(!fx.iter().any(|f| matches!(f, Effect::MqttPublish { .. })));
        // Local tuning (a jog wheel) also moves the band.
        e.set_external(
            "radio.ftx1.rx1.vfo.a.freq",
            Value::Number(7_074_000.0),
            200.0,
        );
        assert_eq!(
            e.state.get("var.antenna"),
            Some(&Value::Text("dipole".into()))
        );
        // Out of band: empty, no rule matches.
        e.handle_state(
            "radio.ftx1.rx1.vfo.a.freq",
            Value::Number(9_000_000.0),
            5000.0,
        );
        assert_eq!(
            e.state.get("radio.ftx1.rx1.band"),
            Some(&Value::Text("".into()))
        );
    }

    #[test]
    fn automations_may_not_transmit() {
        let err = Profile::from_yaml(
            "name: t\nendpoints: { r: { kind: rigctld, address: \"x:1\" } }\nautomations:\n  - { on: radio.r.rx1.band, do: [ { set: { key: radio.r.tx.ptt, value: true } } ] }\n",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("transmit"), "{err}");
    }

    #[test]
    fn meters_rest_after_transmitting() {
        let mut e = engine();
        let (ptt, pwr, swr) = (
            "radio.sdr.tx.ptt",
            "radio.sdr.tx.meter.power",
            "radio.sdr.tx.meter.swr",
        );
        e.handle_state(ptt, Value::Bool(true), 0.0);
        e.handle_state(pwr, Value::Number(64.0), 100.0);
        e.handle_state(swr, Value::Number(1.4), 100.0);
        e.handle_state(ptt, Value::Bool(false), 1000.0);
        assert_eq!(e.state.get(pwr), Some(&Value::Number(0.0)));
        assert_eq!(e.state.get(swr), Some(&Value::Number(1.0)));
        // A late answer does not bring it back, the next transmission does.
        e.handle_state(pwr, Value::Number(64.0), 1050.0);
        assert_eq!(e.state.get(pwr), Some(&Value::Number(0.0)));
        e.handle_state(ptt, Value::Bool(true), 5000.0);
        e.handle_state(pwr, Value::Number(50.0), 5100.0);
        assert_eq!(e.state.get(pwr), Some(&Value::Number(50.0)));
    }
}
