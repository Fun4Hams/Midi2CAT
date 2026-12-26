// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeps transmitters and antenna switches apart.
//!
//! The profile says which port of a switch belongs to which radio, in
//! an `antenna_switch` endpoint, in `antenna_ports` or in the rows of an `antenna_switch` on a web panel. A
//! port is not switched while its radio transmits, and the radio is not keyed
//! while its port is being switched. The engine asks here for every key it
//! sets, so it does not matter who sets it: a panel, a MIDI button, an
//! automation, MQTT or a program on the CAT proxy.

use crate::config::{AntennaPort, Endpoint, Profile, Surface};
use crate::expr::resolve_vars;
use crate::state::{StateStore, Value};
use std::collections::HashMap;

/// A transmitter needs a moment to go quiet after PTT is released.
const TAIL_MS: f64 = 100.0;
/// A switch that reports its position has this long to confirm a new one.
const CONFIRM_MS: f64 = 5000.0;
/// After switching, for the relays, if the profile does not say.
pub const SETTLE_MS: u32 = 500;

pub fn same(a: &str, b: &str) -> bool {
    a == b || matches!((a.parse::<f64>(), b.parse::<f64>()), (Ok(x), Ok(y)) if x == y)
}

/// `radio.ag.port.a.` for any key of an Antenna Genius port that moves its
/// relays.
fn genius_port(key: &str) -> Option<&str> {
    let (port, what) = key.split_at(key.rfind('.')? + 1);
    let mut p = port.split('.');
    let known = p.next() == Some("radio")
        && p.next().is_some()
        && p.next() == Some("port")
        && matches!(p.next(), Some("a" | "b"))
        && matches!(what, "ant" | "rx" | "tx" | "band" | "auto");
    known.then_some(port)
}

/// All ports the profile knows of. Those on panels count even while the panel
/// is switched off.
pub fn ports(p: &Profile) -> Vec<AntennaPort> {
    let on_panels = p.surfaces.values().filter_map(|s| match s {
        Surface::Web { controls, .. } => Some(controls.values()),
        _ => None,
    });
    let rows = on_panels.flatten().flat_map(|c| &c.rows).filter_map(|r| {
        Some(AntennaPort {
            radio: r.radio.clone()?,
            key: r.key.clone(),
            shows: r.shows.clone(),
        })
    });
    let switches = p.endpoints.iter().filter_map(|(name, e)| match e {
        Endpoint::AntennaSwitch(s) => Some((name, s)),
        _ => None,
    });
    let own = switches.flat_map(|(name, s)| {
        let used = s.ports.iter().enumerate().filter(|(_, r)| !r.is_empty());
        used.map(move |(i, radio)| AntennaPort {
            radio: radio.clone(),
            key: format!("radio.{name}.port.{}.ant", i + 1),
            shows: Some(format!("radio.{name}.port.{}.at", i + 1)),
        })
    });
    let mut all: Vec<AntennaPort> = Vec::new();
    for mut port in p.antenna_ports.values().cloned().chain(rows).chain(own) {
        // An Antenna Genius always reports where it is.
        if let (None, Some(g)) = (&port.shows, port.key.strip_suffix(".ant")) {
            if genius_port(&port.key).is_some() {
                port.shows = Some(format!("{g}.tx"));
            }
        }
        if !all.contains(&port) {
            all.push(port);
        }
    }
    all
}

#[derive(Debug, Clone)]
struct Moving {
    /// No PTT before this.
    until: f64,
    /// The antenna asked for, until the switch reports it.
    asked: Option<String>,
    give_up: f64,
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Go,
    /// Later, once the radio is quiet.
    Wait,
    Refuse(String),
}

/// What `Lock::tick` found.
#[derive(Debug, Default)]
pub struct Due {
    /// Switching that had to wait.
    pub set: Vec<(String, Value)>,
    /// Ports that stayed where they were: key, asked for, reported.
    pub stayed: Vec<(String, String, Option<Value>)>,
}

#[derive(Debug, Default)]
pub struct Lock {
    ports: Vec<AntennaPort>,
    settle_ms: f64,
    /// By the key of the port.
    moving: HashMap<String, Moving>,
    waiting: Vec<(String, Value)>,
    /// When a radio (`radio.x`) last stopped transmitting.
    quiet_since: HashMap<String, f64>,
}

fn full(key: &str, state: &StateStore) -> String {
    resolve_vars(key, state).into_owned()
}

fn transmits(radio: &str, state: &StateStore) -> bool {
    ["ptt", "tune"].iter().any(|k| {
        state
            .get(&format!("{radio}.tx.{k}"))
            .is_some_and(Value::as_bool)
    })
}

impl Lock {
    pub fn new(p: &Profile) -> Self {
        Lock {
            ports: ports(p),
            settle_ms: p.safety.antenna_settle_ms.unwrap_or(SETTLE_MS).into(),
            ..Default::default()
        }
    }

    /// Take over what was going on when the profile changed.
    pub fn continue_from(&mut self, old: &mut Lock) {
        self.moving = std::mem::take(&mut old.moving);
        self.waiting = std::mem::take(&mut old.waiting);
        self.quiet_since = std::mem::take(&mut old.quiet_since);
    }

    /// The ports that setting `key` switches.
    fn switched_by<'a>(
        &'a self,
        key: &'a str,
        state: &'a StateStore,
    ) -> impl Iterator<Item = &'a AntennaPort> {
        let genius = genius_port(key);
        self.ports.iter().filter(move |p| {
            let k = resolve_vars(&p.key, state);
            k == key || genius.is_some() && genius_port(&k) == genius
        })
    }

    /// The radios with a port, as `radio.x`.
    pub fn radios(&self, state: &StateStore) -> Vec<String> {
        let mut all: Vec<String> = self.ports.iter().map(|p| radio_of(p, state)).collect();
        all.sort();
        all.dedup();
        all
    }

    /// Whether `key` may be set now. `later`: nobody waits for an answer, so
    /// it may happen when the radio is quiet.
    pub fn may_switch(&self, key: &str, later: bool, now: f64, state: &StateStore) -> Verdict {
        let mut verdict = Verdict::Go;
        for p in self.switched_by(key, state) {
            let radio = radio_of(p, state);
            if transmits(&radio, state) {
                if !later {
                    let name = radio.strip_prefix("radio.").unwrap_or(&radio);
                    return Verdict::Refuse(format!(
                        "{name} is transmitting, its antenna is not switched"
                    ));
                }
                verdict = Verdict::Wait;
            } else if self
                .quiet_since
                .get(&radio)
                .is_some_and(|t| now - t < TAIL_MS)
            {
                verdict = Verdict::Wait;
            }
        }
        verdict
    }

    /// Keep it for `tick`. The newest one counts.
    pub fn wait(&mut self, key: &str, value: Value) {
        self.waiting.retain(|(k, _)| k != key);
        self.waiting.push((key.to_string(), value));
    }

    /// `key` was set.
    pub fn switched(&mut self, key: &str, value: &Value, now: f64, state: &StateStore) {
        let moved: Vec<(String, Option<String>)> = self
            .switched_by(key, state)
            .map(|p| {
                let k = full(&p.key, state);
                // A band or `auto` does not say which antenna it will be.
                let asked = (k == key && p.shows.is_some()).then(|| value.to_string());
                (k, asked)
            })
            .collect();
        if moved.is_empty() {
            return;
        }
        self.waiting.retain(|(k, _)| k != key);
        for (k, asked) in moved {
            let m = Moving {
                until: now + self.settle_ms,
                asked,
                give_up: now + CONFIRM_MS.max(self.settle_ms),
            };
            self.moving.insert(k, m);
        }
    }

    /// The switch reported a new position on `key`. Returns the radios it
    /// belongs to; `was_known`: it was on another antenna before.
    pub fn reported(
        &mut self,
        key: &str,
        was_known: bool,
        now: f64,
        state: &StateStore,
    ) -> Vec<String> {
        let hit: Vec<(String, String)> = self
            .ports
            .iter()
            .filter(|p| resolve_vars(p.shows.as_ref().unwrap_or(&p.key), state) == key)
            .map(|p| (full(&p.key, state), radio_of(p, state)))
            .collect();
        if !was_known {
            // The first report after the start: nothing moved.
            return Vec::new();
        }
        for (k, _) in &hit {
            let m = self.moving.entry(k.clone()).or_insert(Moving {
                until: 0.0,
                asked: None,
                give_up: 0.0,
            });
            m.until = m.until.max(now + self.settle_ms);
        }
        hit.into_iter().map(|(_, radio)| radio).collect()
    }

    /// Note that a radio (`radio.x`) went quiet.
    pub fn quiet(&mut self, radio: &str, now: f64) {
        self.quiet_since.insert(radio.to_string(), now);
    }

    /// Why a radio (`radio.x`) may not be keyed now.
    pub fn no_ptt(&self, radio: &str, now: f64, state: &StateStore) -> Option<&'static str> {
        let mine = |p: &&AntennaPort| radio_of(p, state) == radio;
        for p in self.ports.iter().filter(mine) {
            let key = full(&p.key, state);
            if self
                .waiting
                .iter()
                .any(|(k, _)| self.switched_by(k, state).any(|q| q == p))
            {
                return Some("its antenna is about to be switched");
            }
            let Some(m) = self.moving.get(&key) else {
                continue;
            };
            if now < m.until {
                return Some("its antenna is being switched");
            }
            if m.asked.is_some() && now < m.give_up && !confirmed(p, m, state) {
                return Some("the antenna switch has not confirmed the new antenna yet");
            }
        }
        None
    }

    pub fn tick(&mut self, now: f64, state: &StateStore) -> Due {
        let mut due = Due::default();
        if self.moving.is_empty() && self.waiting.is_empty() {
            return due;
        }
        let ready: Vec<bool> = self
            .waiting
            .iter()
            .map(|(k, _)| self.may_switch(k, true, now, state) == Verdict::Go)
            .collect();
        let mut ready = ready.into_iter();
        self.waiting.retain(|w| {
            let go = ready.next() == Some(true);
            if go {
                due.set.push(w.clone());
            }
            !go
        });
        let ports = &self.ports;
        self.moving.retain(|key, m| {
            if now < m.until {
                return true;
            }
            let Some(asked) = &m.asked else { return false };
            let port = ports.iter().find(|p| resolve_vars(&p.key, state) == *key);
            let Some(port) = port else { return false };
            if confirmed(port, m, state) {
                return false;
            }
            if now < m.give_up {
                return true;
            }
            due.stayed
                .push((key.clone(), asked.clone(), position(port, state).cloned()));
            false
        });
        due
    }
}

fn radio_of(p: &AntennaPort, state: &StateStore) -> String {
    full(&format!("radio.{}", p.radio), state)
}

fn position<'a>(p: &AntennaPort, state: &'a StateStore) -> Option<&'a Value> {
    state.get(&resolve_vars(p.shows.as_ref()?, state))
}

fn confirmed(p: &AntennaPort, m: &Moving, state: &StateStore) -> bool {
    let at = position(p, state).map(Value::to_string);
    matches!((at, &m.asked), (Some(at), Some(asked)) if same(&at, asked))
}

#[cfg(test)]
mod tests {
    use crate::config::Profile;
    use crate::engine::{Effect, Engine};
    use crate::state::Value;

    const P: &str = r#"
endpoints:
  sdr: { kind: tci, url: "ws://x" }
  ftx: { kind: rigctld, address: "x:1" }
  ag: { kind: antenna_genius, address: "x:9007" }
selectors: { radio: [sdr, ftx] }
antenna_ports:
  4x4 port 1: { radio: sdr, key: var.ant1 }
  4x4 port 2: { radio: ftx, key: var.ant2, shows: var.box2 }
  8x2 port A: { radio: sdr, key: radio.ag.port.a.ant }
automations:
  - { on: radio.sdr.rx1.band, is: 20m, do: [ { set: { key: var.ant1, value: "3" } } ] }
"#;

    fn engine() -> Engine {
        let p = Profile::from_yaml(P).unwrap();
        p.validate().unwrap();
        Engine::new(p)
    }

    fn sent(fx: &[Effect]) -> Vec<String> {
        fx.iter()
            .filter_map(|f| match f {
                Effect::Set { key, value, .. } | Effect::Local { key, value }
                    if !key.ends_with(".locked") =>
                {
                    Some(format!("{key}={value}"))
                }
                _ => None,
            })
            .collect()
    }

    fn set(e: &mut Engine, key: &str, v: &str, now: f64) -> Vec<String> {
        let v = match v {
            "on" => Value::Bool(true),
            "off" => Value::Bool(false),
            v => Value::Number(v.parse().unwrap()),
        };
        sent(&e.set_external(key, v, now))
    }

    fn locked(e: &Engine, radio: &str) -> bool {
        e.state()
            .get(&format!("radio.{radio}.tx.locked"))
            .is_some_and(Value::as_bool)
    }

    #[test]
    fn no_switching_under_power() {
        let mut e = engine();
        assert_eq!(set(&mut e, "radio.sdr.tx.ptt", "on", 0.0).len(), 1);
        assert!(set(&mut e, "var.ant1", "2", 10.0).is_empty());
        assert!(e.take_refusal().unwrap().contains("sdr is transmitting"));
        for k in ["ant", "rx", "tx", "band"] {
            let k = format!("radio.ag.port.a.{k}");
            assert!(set(&mut e, &k, "2", 10.0).is_empty(), "{k}");
        }
        // The other radio's port, and one that belongs to nobody.
        assert_eq!(set(&mut e, "var.ant2", "2", 10.0).len(), 1);
        assert_eq!(set(&mut e, "radio.ag.port.b.ant", "2", 10.0).len(), 1);
        // TUNE counts too, and PTT keyed at the radio itself.
        set(&mut e, "radio.sdr.tx.ptt", "off", 1000.0);
        e.handle_state("radio.sdr.tx.tune", Value::Bool(true), 2000.0);
        assert!(set(&mut e, "var.ant1", "2", 2000.0).is_empty());
        e.handle_state("radio.sdr.tx.tune", Value::Bool(false), 3000.0);
        e.take_refusal();
        // The transmitter fades out first.
        assert!(set(&mut e, "var.ant1", "2", 3050.0).is_empty());
        assert_eq!(e.take_refusal(), None);
        assert!(sent(&e.tick(3080.0)).is_empty());
        assert_eq!(sent(&e.tick(3120.0)), ["var.ant1=2"]);
    }

    #[test]
    fn a_switch_in_devices_brings_its_ports() {
        let p = Profile::from_yaml(
            r#"
endpoints:
  sdr: { kind: tci, url: "ws://x" }
  sw: { kind: antenna_switch, url: "mqtt://x", antennas: [A, B], ports: ["", sdr], set: "s/{port}", state: "r/{port}" }
"#,
        )
        .unwrap();
        p.validate().unwrap();
        let mut e = Engine::new(p);
        set(&mut e, "radio.sdr.tx.ptt", "on", 0.0);
        assert!(set(&mut e, "radio.sw.port.2.ant", "1", 10.0).is_empty());
        assert_eq!(set(&mut e, "radio.sw.port.1.ant", "2", 10.0).len(), 1);
        set(&mut e, "radio.sdr.tx.ptt", "off", 1000.0);
        assert_eq!(set(&mut e, "radio.sw.port.2.ant", "1", 2000.0).len(), 1);
        e.tick(3000.0);
        assert!(locked(&e, "sdr"));
        e.handle_state("radio.sw.port.2.at", Value::Number(1.0), 3000.0);
        e.tick(3600.0);
        assert!(!locked(&e, "sdr"));
    }

    #[test]
    fn no_ptt_while_switching() {
        let mut e = engine();
        set(&mut e, "var.ant1", "2", 0.0);
        assert!(locked(&e, "sdr") && !locked(&e, "ftx"));
        assert!(set(&mut e, "radio.sdr.tx.ptt", "on", 499.0).is_empty());
        assert!(e.take_refusal().unwrap().contains("being switched"));
        assert!(set(&mut e, "radio.sdr.tx.tune", "on", 499.0).is_empty());
        // Letting go always works.
        assert_eq!(set(&mut e, "radio.sdr.tx.ptt", "off", 499.0).len(), 1);
        assert_eq!(set(&mut e, "radio.ftx.tx.ptt", "on", 499.0).len(), 1);
        e.tick(510.0);
        assert!(!locked(&e, "sdr"));
        assert_eq!(set(&mut e, "radio.sdr.tx.ptt", "on", 510.0).len(), 1);
    }

    #[test]
    fn a_switch_that_reports_has_to_confirm() {
        let mut e = engine();
        // The first report after the start is not a move.
        e.handle_state("var.box2", Value::Text("1".into()), 0.0);
        assert!(!locked(&e, "ftx"));
        set(&mut e, "var.ant2", "3", 1000.0);
        e.tick(3000.0);
        assert!(set(&mut e, "radio.ftx.tx.ptt", "on", 3000.0).is_empty());
        assert!(e.take_refusal().unwrap().contains("not confirmed"));
        e.handle_state("var.box2", Value::Text("3".into()), 3100.0);
        assert!(set(&mut e, "radio.ftx.tx.ptt", "on", 3500.0).is_empty());
        assert_eq!(set(&mut e, "radio.ftx.tx.ptt", "on", 3700.0).len(), 1);
        set(&mut e, "radio.ftx.tx.ptt", "off", 4000.0);
        // It stays where it is: after a while that is what counts.
        set(&mut e, "var.ant2", "4", 5000.0);
        assert!(locked(&e, "ftx"));
        let fx = e.tick(10_100.0);
        assert!(fx
            .iter()
            .any(|f| matches!(f, Effect::Log(l) if l.contains("stays"))));
        assert!(!locked(&e, "ftx"));
        assert_eq!(e.state().get("var.ant2").unwrap().to_string(), "3");
        assert_eq!(set(&mut e, "radio.ftx.tx.ptt", "on", 10_200.0).len(), 1);
    }

    #[test]
    fn switched_at_the_box() {
        let mut e = engine();
        let at = |n| Value::Number(n);
        e.handle_state("radio.ag.port.a.tx", at(1.0), 0.0);
        e.handle_state("radio.ag.port.a.tx", at(2.0), 1000.0);
        assert!(set(&mut e, "radio.sdr.tx.ptt", "on", 1100.0).is_empty());
        set(&mut e, "radio.sdr.tx.ptt", "on", 2000.0);
        // Under power: what ShackHub keyed is let go.
        let fx = e.handle_state("radio.ag.port.a.tx", at(1.0), 3000.0);
        assert!(sent(&fx).contains(&"radio.sdr.tx.ptt=OFF".into()));
        // Keyed at the radio: nothing to let go of.
        e.handle_state("radio.sdr.tx.ptt", Value::Bool(true), 9000.0);
        let fx = e.handle_state("radio.ag.port.a.tx", at(2.0), 9100.0);
        assert!(sent(&fx).is_empty());
    }

    #[test]
    fn automations_switch_once_the_radio_is_quiet() {
        let mut e = engine();
        e.handle_state("radio.sdr.tx.ptt", Value::Bool(true), 0.0);
        let hz = Value::Number(14_100_000.0);
        let fx = e.handle_state("radio.sdr.rx1.vfo.a.freq", hz, 100.0);
        assert!(!sent(&fx).iter().any(|s| s.starts_with("var.ant1")));
        assert!(sent(&e.tick(5000.0)).is_empty());
        e.handle_state("radio.sdr.tx.ptt", Value::Bool(false), 6000.0);
        // Not keyed again before that.
        assert!(set(&mut e, "radio.sdr.tx.ptt", "on", 6050.0).is_empty());
        assert_eq!(sent(&e.tick(6150.0)), ["var.ant1=3"]);
        assert!(set(&mut e, "radio.sdr.tx.ptt", "on", 6200.0).is_empty());
        e.tick(6700.0);
        assert_eq!(set(&mut e, "radio.sdr.tx.ptt", "on", 6700.0).len(), 1);
    }

    #[test]
    fn rows_of_a_panel_and_selectors_count() {
        const Q: &str = r#"
endpoints: { sdr: { kind: tci, url: "ws://x" }, ftx: { kind: rigctld, address: "x:1" } }
selectors: { radio: [sdr, ftx] }
safety: { antenna_settle_ms: 50 }
surfaces:
  shack:
    kind: web
    controls:
      ant: { type: antenna_switch, at: [0, 0], choices: [1, 2], rows: [ { name: Rig, key: var.a, radio: $radio } ] }
"#;
        let mut e = Engine::new(Profile::from_yaml(Q).unwrap());
        e.set_external("var.radio", Value::Text("ftx".into()), 0.0);
        set(&mut e, "var.a", "1", 0.0);
        assert!(set(&mut e, "radio.ftx.tx.ptt", "on", 40.0).is_empty());
        assert_eq!(set(&mut e, "radio.sdr.tx.ptt", "on", 40.0).len(), 1);
        assert_eq!(set(&mut e, "radio.ftx.tx.ptt", "on", 60.0).len(), 1);
        assert!(set(&mut e, "var.a", "2", 70.0).is_empty());
        // Kept when the profile changes.
        set(&mut e, "radio.ftx.tx.ptt", "off", 100.0);
        set(&mut e, "var.a", "2", 300.0);
        let mut new = Engine::new(Profile::from_yaml(Q).unwrap());
        new.set_external("var.radio", Value::Text("ftx".into()), 300.0);
        new.continue_from(&mut e);
        assert!(set(&mut new, "radio.ftx.tx.ptt", "on", 310.0).is_empty());
    }

    #[test]
    fn mistakes_are_explained() {
        let bad = |from: &str, to: &str| {
            assert!(P.contains(from));
            Profile::from_yaml(&P.replace(from, to))
                .and_then(|p| p.validate())
                .unwrap_err()
                .to_string()
        };
        assert!(bad("radio: ftx,", "radio: nope,").contains("nope"));
        assert!(bad("key: var.ant2", "key: radio.ftx.tx.ptt").contains("transmit"));
        assert!(bad("key: var.ant2", "key: ''").contains("key"));
    }
}
