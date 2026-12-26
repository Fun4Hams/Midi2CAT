// SPDX-License-Identifier: GPL-3.0-or-later
//! Who holds what on the web panels.
//!
//! A browser can vanish at any moment: the tab closes, the tablet goes to
//! sleep, the Wi-Fi drops. This keeps, per connected page, the buttons it
//! holds and the transmit keys it keyed, and releases them when the page
//! goes away, falls silent or loses its rights. Pages that hold something
//! have to send a sign of life about twice a second.

use crate::antenna_switch;
use crate::config::{PanelControlType, Profile, Surface};
use crate::engine::{is_tx_key, Effect, Engine, PanelInput};
use crate::state::Value;
use std::collections::BTreeMap;

/// A page that holds a button or transmits is released after this long
/// without a message.
pub const SILENCE_MS: f64 = 2000.0;
/// How long a key may read "off" before it counts as released elsewhere
/// (a slow radio still reports the old state right after keying).
const KEYED_GRACE_MS: f64 = 1500.0;

/// What the account behind a page may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rights {
    /// Operate controls at all.
    pub operate: bool,
    /// Key a transmitter.
    pub tx: bool,
}

#[derive(Default)]
struct Client {
    seen: f64,
    /// Panel and control of the buttons it holds, and whether it was
    /// allowed to transmit when it pressed them.
    held: BTreeMap<(String, String), bool>,
    /// Transmit key → when this page keyed it.
    keyed: BTreeMap<String, f64>,
}

#[derive(Default)]
pub struct PanelClients {
    clients: BTreeMap<u64, Client>,
}

impl PanelClients {
    /// A page operated a control. The error is a reason for the user; the
    /// effects have to be carried out either way.
    #[allow(clippy::too_many_arguments)]
    pub fn input(
        &mut self,
        engine: &mut Engine,
        client: u64,
        rights: Rights,
        panel: &str,
        control: &str,
        input: PanelInput,
        now: f64,
    ) -> (Vec<Effect>, Result<(), String>) {
        let mut fx = self.alive(engine, client, rights, now);
        if !rights.operate {
            return (fx, Err("this account may look, but not operate".into()));
        }
        if let Err(e) = check(engine.profile(), panel, control) {
            return (fx, Err(e));
        }
        if let Ok(Some(c)) = engine.profile().panel_control(panel, Some(control)) {
            if c.kind == PanelControlType::AntennaSwitch {
                let PanelInput::Choose(choice) = input else {
                    return (fx, Ok(()));
                };
                let c = c.clone();
                engine.take_refusal();
                let (r, _) = engine
                    .with_tx_right(rights.tx, |e| antenna_switch::switch(e, &c, &choice, now));
                return match r {
                    Ok(new) => {
                        fx.extend(new);
                        (fx, Ok(()))
                    }
                    Err(why) => (fx, Err(why)),
                };
            }
        }
        let id = (panel.to_string(), control.to_string());
        let mut tx = rights.tx;
        if input == PanelInput::Press(true) {
            for (n, c) in &mut self.clients {
                if *n == client {
                    continue;
                }
                match c.held.get(&id) {
                    None => {}
                    // Whoever may transmit takes over from a page that may
                    // not: it must not block the PTT button.
                    Some(false) if rights.tx => {
                        c.held.remove(&id);
                        fx.extend(
                            engine
                                .with_tx_right(false, |e| e.release_panel(panel, control, now))
                                .0,
                        );
                    }
                    Some(_) => return (fx, Err("held down on another page".into())),
                }
            }
        }
        let c = self.clients.entry(client).or_default();
        c.seen = now;
        match input {
            PanelInput::Press(true) => {
                c.held.insert(id, tx);
            }
            // Not held (any more): released already, e.g. after silence.
            PanelInput::Press(false) => match c.held.remove(&id) {
                Some(at_press) => tx = tx && at_press,
                None => return (fx, Ok(())),
            },
            _ => {}
        }
        let release = input == PanelInput::Press(false);
        engine.take_refusal(); // of somebody else
        let (new, refused) =
            engine.with_tx_right(tx, |e| e.handle_panel(panel, control, input, now));
        let refused = refused && !release;
        self.note(client, &new, now);
        fx.extend(new);
        let r = if refused {
            Err("this account may not transmit".into())
        } else {
            engine.take_refusal().map_or(Ok(()), Err)
        };
        (fx, r)
    }

    /// A sign of life. Rights taken away meanwhile take effect here.
    pub fn alive(
        &mut self,
        engine: &mut Engine,
        client: u64,
        rights: Rights,
        now: f64,
    ) -> Vec<Effect> {
        if !rights.operate {
            return self.gone(engine, client, now);
        }
        let Some(c) = self.clients.get_mut(&client) else {
            return Vec::new();
        };
        c.seen = now;
        if !rights.tx && !c.keyed.is_empty() {
            return self.gone(engine, client, now);
        }
        Vec::new()
    }

    /// The page is gone: release its buttons and end its transmissions.
    pub fn gone(&mut self, engine: &mut Engine, client: u64, now: f64) -> Vec<Effect> {
        let Some(c) = self.clients.remove(&client) else {
            return Vec::new();
        };
        let mut fx = Vec::new();
        for ((panel, control), tx) in &c.held {
            fx.extend(
                engine
                    .with_tx_right(*tx, |e| e.release_panel(panel, control, now))
                    .0,
            );
        }
        for key in c.keyed.keys() {
            let off = |e: &Effect| matches!(e, Effect::Set { key: k, value, .. } if k == key && !value.as_bool());
            if !fx.iter().any(off) {
                fx.extend(engine.set_external(key, Value::Bool(false), now));
            }
        }
        self.note(client, &fx, now);
        fx
    }

    /// Call regularly: releases what silent pages hold.
    pub fn tick(&mut self, engine: &mut Engine, now: f64) -> Vec<Effect> {
        let mut silent = Vec::new();
        for (id, c) in &mut self.clients {
            // Released by someone else: no longer this page's business.
            c.keyed.retain(|k, since| {
                now - *since < KEYED_GRACE_MS || engine.state().get(k).is_some_and(Value::as_bool)
            });
            if (!c.held.is_empty() || !c.keyed.is_empty()) && now - c.seen > SILENCE_MS {
                silent.push(*id);
            }
        }
        let mut fx = Vec::new();
        for id in silent {
            fx.push(Effect::Log(
                "web panel: a page fell silent, its buttons are released".into(),
            ));
            fx.extend(self.gone(engine, id, now));
        }
        fx
    }

    /// Remember which transmit keys a page keyed.
    fn note(&mut self, client: u64, fx: &[Effect], now: f64) {
        for e in fx {
            let Effect::Set { key, value, .. } = e else {
                continue;
            };
            if !is_tx_key(key) {
                continue;
            }
            if value.as_bool() {
                if let Some(c) = self.clients.get_mut(&client) {
                    c.keyed.insert(key.clone(), now);
                }
            } else {
                for c in self.clients.values_mut() {
                    c.keyed.remove(key);
                }
            }
        }
    }
}

fn check(profile: &Profile, panel: &str, control: &str) -> Result<(), String> {
    match profile.surfaces.get(panel) {
        Some(Surface::Web { controls, .. }) => {
            if !profile.is_enabled(panel) {
                Err(format!("panel {panel} is switched off"))
            } else if !controls.contains_key(control) {
                Err(format!("panel {panel} has no control '{control}'"))
            } else {
                Ok(())
            }
        }
        _ => Err(format!("there is no panel {panel}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Rights = Rights {
        operate: true,
        tx: true,
    };
    const NO_TX: Rights = Rights {
        operate: true,
        tx: false,
    };
    const VIEWER: Rights = Rights {
        operate: false,
        tx: true,
    };

    const PROFILE: &str = r#"
endpoints:
  sdr: { kind: tci, url: "ws://x" }
  ftx: { kind: rigctld, address: "x:1" }
selectors: { radio: [sdr, ftx] }
surfaces:
  shack:
    kind: web
    title: HF station
    controls:
      freq: { type: frequency, at: [0, 0], size: [6, 2] }
      vol: { type: knob, at: [6, 0] }
      drive: { type: fader, at: [7, 0], range: [0, 100] }
      ptt: { type: button, at: [10, 0], size: [2, 2] }
      tune: { type: switch, at: [10, 2] }
      raw: { type: button, at: [11, 2] }
      power: { type: meter, at: [0, 2], range: [0, 100] }
mappings:
  - input: { surface: shack, control: freq }
    control: { kind: relative }
    action: { step: { key: "radio.$radio.rx1.vfo.a.freq", base: 10 } }
  - input: { surface: shack, control: vol }
    control: { kind: absolute }
    action: { set: { key: "radio.$radio.rx1.volume" } }
  - input: { surface: shack, control: drive }
    control: { kind: absolute, range: [0, 100] }
    action: { set: { key: "radio.$radio.tx.drive" } }
  - when: var.shift
    input: { surface: shack, control: ptt }
    control: { kind: button }
    action: { set: { key: "radio.$radio.tx.ptt", value: "{pressed}" } }
  - input: { surface: shack, control: tune }
    control: { kind: button }
    action: { toggle: "radio.$radio.tx.tune" }
  - input: { surface: shack, control: raw }
    control: { kind: button }
    action: { raw: { endpoint: sdr, command: "trx:0,true;" } }
feedback:
  - key: "radio.$radio.rx1.vfo.a.freq"
    output: { surface: shack, control: freq }
  - key: "radio.$radio.tx.drive"
    output: { surface: shack, control: drive }
  - key: "radio.$radio.tx.ptt"
    output: { surface: shack, control: ptt, color: red, led: { blink_when: var.shift } }
"#;

    fn setup() -> (Engine, PanelClients) {
        let mut e = Engine::new(Profile::from_yaml(PROFILE).unwrap());
        e.seed_state("var.shift", Value::Bool(true));
        (e, PanelClients::default())
    }

    fn sets(fx: &[Effect]) -> Vec<(String, Value)> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Set { key, value, .. } => Some((key.clone(), value.clone())),
                _ => None,
            })
            .collect()
    }
    fn ptt(radio: &str, on: bool) -> (String, Value) {
        (format!("radio.{radio}.tx.ptt"), Value::Bool(on))
    }
    fn press(
        p: &mut PanelClients,
        e: &mut Engine,
        who: u64,
        r: Rights,
        control: &str,
        down: bool,
        now: f64,
    ) -> (Vec<(String, Value)>, Result<(), String>) {
        let (fx, res) = p.input(e, who, r, "shack", control, PanelInput::Press(down), now);
        (sets(&fx), res)
    }

    #[test]
    fn memories_and_the_band_map() {
        const P: &str = r#"
endpoints: { sdr: { kind: tci, url: "ws://x" } }
iaru_region: 1
memories:
  "14:00 net": { freq: 3650000, mode: LSB }
  FT8: { freq: 14074000, mode: DIGU, filter: 3000 }
  "7.100": { freq: 7100000 }
surfaces:
  shack:
    kind: web
    controls:
      map: { type: band_map, at: [0, 0], size: [12, 2] }
      mem: { type: memories, at: [0, 2], size: [6, 4] }
mappings:
  - { input: { surface: shack, control: map }, control: { kind: choice }, action: { set: { key: "radio.sdr.rx1.vfo.a.freq" } } }
  - { input: { surface: shack, control: mem }, control: { kind: choice }, action: { set: { key: "radio.sdr.rx1.memory" } } }
"#;
        let mut e = Engine::new(Profile::from_yaml(P).unwrap());
        let mut p = PanelClients::default();
        let mut choose = |e: &mut Engine, c: &str, v: &str, now: f64| {
            let i = PanelInput::Choose(v.into());
            sets(&p.input(e, 1, NO_TX, "shack", c, i, now).0)
        };
        let freq = |hz: f64| ("radio.sdr.rx1.vfo.a.freq".to_string(), Value::Number(hz));
        let mode = |m: &str| ("radio.sdr.rx1.mode".to_string(), Value::Text(m.into()));
        let width = |w: f64| ("radio.sdr.rx1.filter.width".to_string(), Value::Number(w));
        let on = |e: &Engine| e.state().get("radio.sdr.rx1.memory").unwrap().to_string();

        assert_eq!(choose(&mut e, "map", "14100000", 0.0), [freq(14_100_000.0)]);
        assert_eq!(choose(&mut e, "map", "13000000", 0.0), []);
        assert_eq!(choose(&mut e, "map", "x", 0.0), []);
        assert_eq!(on(&e), "");

        e.handle_state("radio.sdr.rx1.mode", Value::Text("USB".into()), 0.0);
        e.handle_state("radio.sdr.rx1.filter.width", Value::Number(2400.0), 0.0);
        let fx = choose(&mut e, "mem", "FT8", 10.0);
        assert_eq!(fx, [freq(14_074_000.0), mode("DIGU")]);
        assert_eq!(on(&e), "FT8");
        // The filter once the radio is in the mode.
        assert_eq!(sets(&e.tick(200.0)), []);
        assert_eq!(sets(&e.tick(500.0)), [width(3000.0)]);
        assert_eq!(sets(&e.tick(900.0)), []);
        // Tuned on meanwhile: no filter.
        choose(&mut e, "mem", "14:00 net", 1000.0);
        choose(&mut e, "mem", "FT8", 1100.0);
        choose(&mut e, "map", "14075000", 1200.0);
        assert_eq!(on(&e), "");
        assert_eq!(sets(&e.tick(2000.0)), []);

        assert_eq!(choose(&mut e, "mem", "none", 3000.0), []);
        // A name that looks like a number; no mode: any will do.
        assert_eq!(choose(&mut e, "mem", "7.100", 3000.0), [freq(7_100_000.0)]);
        assert_eq!(on(&e), "7.100");
        // Never away from a transmission.
        e.handle_state("radio.sdr.tx.ptt", Value::Bool(true), 4000.0);
        assert_eq!(choose(&mut e, "mem", "FT8", 4000.0), []);
    }

    #[test]
    fn memories_and_region_are_checked() {
        let bad = |s: &str| Profile::from_yaml(s).unwrap_err().to_string();
        assert!(bad("iaru_region: 4\n").contains("1, 2 or 3"));
        assert!(bad("memories: { a: { freq: -1 } }\n").contains("Hz"));
        assert!(bad("memories: { \"{x}\": { freq: 1 } }\n").contains("name"));
        assert!(Profile::from_yaml("iaru_region: 3\n").is_ok());
    }

    #[test]
    fn a_selector_sets_what_is_chosen() {
        let mut e = Engine::new(
            Profile::from_yaml(
                r#"
endpoints: { sdr: { kind: tci, url: "ws://x" }, ftx: { kind: rigctld, address: "x:1" } }
selectors: { radio: [sdr, ftx] }
surfaces:
  shack:
    kind: web
    controls:
      mode: { type: selector, at: [0, 0], choices: [LSB, CWU] }
      band: { type: selector, at: [1, 0], choices: [40m, 20m] }
      ant: { type: selector, at: [2, 0], choices: [1, 2], names: [Beam, Dipole] }
      radio: { type: selector, at: [3, 0], choices: [sdr, ftx] }
      raw: { type: selector, at: [4, 0], choices: [a, b] }
mappings:
  - { input: { surface: shack, control: mode }, control: { kind: choice }, action: { set: { key: "radio.$radio.rx1.mode" } } }
  - { input: { surface: shack, control: band }, control: { kind: choice }, action: { set: { key: "radio.$radio.rx1.band" } } }
  - { input: { surface: shack, control: ant }, control: { kind: choice }, action: { set: { key: var.ant, value: "{value}" } } }
  - { input: { surface: shack, control: radio }, control: { kind: choice }, action: { select: { name: radio, to: "{value}" } } }
  - { input: { surface: shack, control: raw }, control: { kind: choice }, action: { raw: { endpoint: sdr, command: "x:{value};" } } }
feedback:
  - { key: "radio.$radio.rx1.mode", output: { surface: shack, control: mode } }
  - { key: var.ant, output: { surface: shack, control: ant } }
"#,
            )
            .unwrap(),
        );
        e.profile().validate().unwrap();
        let mut p = PanelClients::default();
        let mut choose = |e: &mut Engine, r, c: &str, v: &str| {
            let (fx, r) = p.input(e, 1, r, "shack", c, PanelInput::Choose(v.into()), 1.0);
            (fx, r)
        };
        let chosen = |fx: &[Effect]| {
            fx.iter().find_map(|f| match f {
                Effect::Panel { show, .. } => Some(show["choice"].clone()),
                _ => None,
            })
        };
        let text = |s: &str| Value::Text(s.into());
        let (fx, _) = choose(&mut e, NO_TX, "mode", "CWU");
        assert_eq!(sets(&fx), [("radio.sdr.rx1.mode".to_string(), text("CWU"))]);
        // The radio calls it something else.
        let fx = e.handle_state("radio.sdr.rx1.mode", text("CW"), 9.0);
        assert_eq!(chosen(&fx), Some(1.into()));
        // Only what the panel offers.
        assert!(sets(&choose(&mut e, NO_TX, "mode", "FM").0).is_empty());
        assert!(choose(&mut e, VIEWER, "mode", "LSB").1.is_err());
        // Numbers need no quotes and stay numbers.
        let (fx, _) = choose(&mut e, NO_TX, "ant", "2");
        assert_eq!(chosen(&fx), Some(1.into()));
        assert_eq!(e.state().get("var.ant"), Some(&Value::Number(2.0)));
        // A raw command could transmit.
        assert!(choose(&mut e, NO_TX, "raw", "a").1.is_err());
        let (fx, _) = choose(&mut e, ALL, "raw", "b");
        assert!(fx
            .iter()
            .any(|f| matches!(f, Effect::Raw { command, .. } if command == "x:b;")));
        choose(&mut e, NO_TX, "radio", "ftx").1.unwrap();
        let (fx, _) = choose(&mut e, NO_TX, "band", "40m");
        assert_eq!(
            sets(&fx),
            [(
                "radio.ftx.rx1.vfo.a.freq".to_string(),
                Value::Number(7_100_000.0)
            )]
        );
    }

    #[test]
    fn a_band_comes_back_where_it_was_left() {
        let (mut e, _) = setup();
        let (f, m) = ("radio.sdr.rx1.vfo.a.freq", "radio.sdr.rx1.mode");
        let text = |s: &str| Value::Text(s.into());
        let go = |e: &mut Engine, band: &str, now| {
            sets(&e.set_external("radio.sdr.rx1.band", text(band), now))
        };
        e.handle_state(m, text("USB"), 0.0);
        e.handle_state(f, Value::Number(14_074_000.0), 0.0);
        // Never been there: a usual frequency and sideband.
        assert_eq!(
            go(&mut e, "40m", 1e4),
            [
                (f.to_string(), Value::Number(7_100_000.0)),
                (m.to_string(), text("LSB"))
            ]
        );
        e.handle_state(m, text("CW"), 2e4);
        e.handle_state(f, Value::Number(7_030_000.0), 2e4);
        assert_eq!(
            go(&mut e, "20m", 3e4),
            [
                (f.to_string(), Value::Number(14_074_000.0)),
                (m.to_string(), text("USB"))
            ]
        );
        assert_eq!(go(&mut e, "20m", 4e4), []);
        // The memory outlives a change of the profile.
        let mut n = Engine::new(e.profile().clone());
        for (k, v) in e.state().iter() {
            n.seed_state(k, v.clone());
        }
        n.continue_from(&mut e);
        // Not in the middle of a transmission, and only real bands.
        n.handle_state("radio.sdr.tx.ptt", Value::Bool(true), 5e4);
        assert_eq!(go(&mut n, "40m", 5e4), []);
        n.handle_state("radio.sdr.tx.ptt", Value::Bool(false), 6e4);
        assert_eq!(go(&mut n, "41m", 6e4), []);
        assert_eq!(
            go(&mut n, "40m", 6e4),
            [
                (f.to_string(), Value::Number(7_030_000.0)),
                (m.to_string(), text("CW"))
            ]
        );
    }

    #[test]
    fn every_band_has_a_start_inside_it() {
        for b in [
            "2200m", "630m", "160m", "80m", "60m", "40m", "30m", "20m", "17m", "15m", "12m", "10m",
            "6m", "4m", "2m", "70cm", "23cm",
        ] {
            let mut e = Engine::new(Profile::from_yaml(PROFILE).unwrap());
            e.set_external("radio.sdr.rx1.band", Value::Text(b.into()), 0.0);
            assert_eq!(
                e.state().get("radio.sdr.rx1.band"),
                Some(&Value::Text(b.into()))
            );
        }
    }

    #[test]
    fn mistakes_in_selectors_and_hotkeys_are_named() {
        let bad = |controls: &str| {
            let y = format!("surfaces: {{ p: {{ kind: web, controls: {{ {controls} }} }} }}");
            Profile::from_yaml(&y)
                .and_then(|p| p.validate())
                .unwrap_err()
                .to_string()
        };
        assert!(bad("a: { type: selector, at: [0, 0] }").contains("needs `choices`"));
        assert!(
            bad("a: { type: selector, at: [0, 0], choices: [1, 2], names: [x] }")
                .contains("one name for each")
        );
        assert!(bad("a: { type: led, at: [0, 0], hotkey: a }").contains("only buttons"));
        assert!(
            bad("a: { type: button, at: [0, 0], hotkey: F1 }, b: { type: button, at: [1, 0], hotkey: f1 }")
                .contains("already belongs to 'a'")
        );
        assert!(bad("a: { type: button, at: [0, 0], key_up: a }").contains("only frequency"));
        assert!(
            bad("a: { type: knob, at: [0, 0], key_up: a, key_down: b }, b: { type: button, at: [1, 0], hotkey: b }")
                .contains("already belongs to 'a'")
        );
    }

    #[test]
    fn controls_drive_the_radio_and_show_its_state() {
        let (mut e, mut p) = setup();
        let fx = e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(14_074_000.0), 0.0);
        let show = fx.iter().find_map(|f| match f {
            Effect::Panel { control, show, .. } if control == "freq" => Some(show.clone()),
            _ => None,
        });
        assert_eq!(show.unwrap()["value"], 14_074_000.0);
        let (fx, r) = p.input(&mut e, 1, ALL, "shack", "freq", PanelInput::Turn(-2), 1.0);
        assert_eq!(r, Ok(()));
        assert_eq!(
            sets(&fx),
            [(
                "radio.sdr.rx1.vfo.a.freq".into(),
                Value::Number(14_073_980.0)
            )]
        );
        let (fx, _) = p.input(
            &mut e,
            1,
            ALL,
            "shack",
            "drive",
            PanelInput::Value(0.25),
            2.0,
        );
        assert_eq!(
            sets(&fx),
            [("radio.sdr.tx.drive".into(), Value::Number(25.0))]
        );
        assert!(fx
            .iter()
            .any(|f| matches!(f, Effect::Panel { control, show, .. }
            if control == "drive" && show["pos"] == 0.25)));
        // A press on a knob means nothing.
        assert!(press(&mut p, &mut e, 1, ALL, "vol", true, 3.0).0.is_empty());
    }

    #[test]
    fn ptt_is_released_when_the_page_goes_away() {
        let (mut e, mut p) = setup();
        assert_eq!(
            press(&mut p, &mut e, 1, ALL, "ptt", true, 0.0).0,
            [ptt("sdr", true)]
        );
        assert_eq!(sets(&p.gone(&mut e, 1, 100.0)), [ptt("sdr", false)]);
        assert!(p.gone(&mut e, 1, 101.0).is_empty());
    }

    #[test]
    fn ptt_is_released_when_the_page_falls_silent() {
        let (mut e, mut p) = setup();
        let _ = press(&mut p, &mut e, 1, ALL, "ptt", true, 0.0);
        assert!(p.alive(&mut e, 1, ALL, 1500.0).is_empty());
        assert!(p.tick(&mut e, 3400.0).is_empty());
        assert_eq!(sets(&p.tick(&mut e, 3600.0)), [ptt("sdr", false)]);
        assert!(p.tick(&mut e, 9000.0).is_empty());
    }

    #[test]
    fn a_switched_on_transmission_ends_with_its_page_too() {
        let (mut e, mut p) = setup();
        let _ = press(&mut p, &mut e, 1, ALL, "tune", true, 0.0);
        let _ = press(&mut p, &mut e, 1, ALL, "tune", false, 50.0);
        assert_eq!(
            sets(&p.gone(&mut e, 1, 100.0)),
            [("radio.sdr.tx.tune".into(), Value::Bool(false))]
        );
        // Not after someone else ended it.
        let _ = press(&mut p, &mut e, 2, ALL, "tune", true, 200.0);
        let _ = press(&mut p, &mut e, 2, ALL, "tune", false, 250.0);
        e.set_external("radio.sdr.tx.tune", Value::Bool(false), 1000.0);
        p.tick(&mut e, 2000.0);
        assert!(p.gone(&mut e, 2, 2100.0).is_empty());
    }

    #[test]
    fn release_ends_what_was_keyed_even_after_shift_or_radio_changed() {
        let (mut e, mut p) = setup();
        let _ = press(&mut p, &mut e, 1, ALL, "ptt", true, 0.0);
        e.set_external("var.shift", Value::Bool(false), 10.0);
        e.set_external("var.radio", Value::Text("ftx".into()), 20.0);
        let (fx, _) = press(&mut p, &mut e, 1, ALL, "ptt", false, 30.0);
        assert!(fx.contains(&ptt("sdr", false)), "{fx:?}");
        assert!(!fx.iter().any(|(_, v)| v.as_bool()));
    }

    #[test]
    fn a_vanished_page_does_not_run_release_actions() {
        let yaml = PROFILE.replace(
            "control: tune }\n    control: { kind: button }",
            "control: tune }\n    control: { kind: button, on: release }",
        );
        assert_ne!(yaml, PROFILE);
        let mut e = Engine::new(Profile::from_yaml(&yaml).unwrap());
        let mut p = PanelClients::default();
        let _ = press(&mut p, &mut e, 1, ALL, "tune", true, 0.0);
        assert!(p.gone(&mut e, 1, 100.0).is_empty());
    }

    #[test]
    fn rights_are_checked() {
        let (mut e, mut p) = setup();
        let (fx, r) = press(&mut p, &mut e, 1, VIEWER, "ptt", true, 0.0);
        assert!(fx.is_empty() && r.is_err());
        let (fx, _) = p.input(
            &mut e,
            1,
            VIEWER,
            "shack",
            "drive",
            PanelInput::Value(1.0),
            1.0,
        );
        assert!(fx.is_empty());
        for c in ["ptt", "tune", "raw"] {
            let (fx, r) = p.input(&mut e, 1, NO_TX, "shack", c, PanelInput::Press(true), 2.0);
            assert!(r.is_err(), "{c}");
            assert!(!fx
                .iter()
                .any(|f| matches!(f, Effect::Set { .. } | Effect::Raw { .. })));
        }
        assert_eq!(e.state().get("radio.sdr.tx.ptt"), None);
        // The rest works without the TX right.
        let (fx, r) = p.input(
            &mut e,
            1,
            NO_TX,
            "shack",
            "drive",
            PanelInput::Value(0.5),
            3.0,
        );
        assert!(r.is_ok() && sets(&fx).len() == 1);
    }

    #[test]
    fn a_refused_ptt_does_not_end_anothers_transmission() {
        // Let go, or vanished: either way the radio stays keyed.
        for vanish in [false, true] {
            let (mut e, mut p) = setup();
            e.set_external("radio.sdr.tx.ptt", Value::Bool(true), 0.0);
            assert!(press(&mut p, &mut e, 1, NO_TX, "ptt", true, 1.0).1.is_err());
            let fx = if vanish {
                sets(&p.gone(&mut e, 1, 2.0))
            } else {
                press(&mut p, &mut e, 1, NO_TX, "ptt", false, 2.0).0
            };
            assert!(fx.is_empty(), "{fx:?}");
            assert_eq!(e.state().get("radio.sdr.tx.ptt"), Some(&Value::Bool(true)));
        }
    }

    #[test]
    fn a_held_button_belongs_to_one_page() {
        let (mut e, mut p) = setup();
        let _ = press(&mut p, &mut e, 1, ALL, "ptt", true, 0.0);
        assert!(press(&mut p, &mut e, 2, ALL, "ptt", true, 1.0).1.is_err());
        assert!(press(&mut p, &mut e, 2, ALL, "ptt", false, 2.0)
            .0
            .is_empty());
        assert!(p.gone(&mut e, 2, 3.0).is_empty());
        assert_eq!(
            press(&mut p, &mut e, 1, ALL, "ptt", false, 4.0).0,
            [ptt("sdr", false)]
        );
        assert!(press(&mut p, &mut e, 2, ALL, "ptt", true, 5.0).1.is_ok());
    }

    #[test]
    fn a_page_without_tx_right_cannot_block_ptt() {
        let (mut e, mut p) = setup();
        assert!(press(&mut p, &mut e, 1, NO_TX, "ptt", true, 0.0).1.is_err());
        assert_eq!(
            press(&mut p, &mut e, 2, ALL, "ptt", true, 1.0),
            (vec![ptt("sdr", true)], Ok(()))
        );
        // The first page lets go or tries again: nothing happens.
        assert!(press(&mut p, &mut e, 1, NO_TX, "ptt", false, 2.0)
            .0
            .is_empty());
        assert!(press(&mut p, &mut e, 1, NO_TX, "ptt", true, 3.0).1.is_err());
        assert!(p.gone(&mut e, 1, 4.0).is_empty());
        assert_eq!(
            press(&mut p, &mut e, 2, ALL, "ptt", false, 5.0).0,
            [ptt("sdr", false)]
        );
    }

    #[test]
    fn rights_taken_away_end_the_transmission() {
        for now_only in [NO_TX, VIEWER] {
            let (mut e, mut p) = setup();
            let _ = press(&mut p, &mut e, 1, ALL, "ptt", true, 0.0);
            assert_eq!(
                sets(&p.alive(&mut e, 1, now_only, 500.0)),
                [ptt("sdr", false)]
            );
        }
    }

    #[test]
    fn unknown_or_disabled_panels_refuse() {
        let (mut e, mut p) = setup();
        assert!(press(&mut p, &mut e, 1, ALL, "nope", true, 0.0).1.is_err());
        let off = PROFILE.replace("kind: web", "kind: web\n    enabled: false");
        let mut e = Engine::new(Profile::from_yaml(&off).unwrap());
        let (fx, r) = press(&mut p, &mut e, 1, ALL, "tune", true, 0.0);
        assert!(fx.is_empty() && r.is_err());
    }

    #[test]
    fn profile_checks_name_the_mistake() {
        let bad = |from: &str, to: &str| {
            assert!(PROFILE.contains(from));
            Profile::from_yaml(&PROFILE.replacen(from, to, 1))
                .unwrap_err()
                .to_string()
        };
        assert!(bad("control: freq }", "control: frq }").contains("no control 'frq'"));
        assert!(bad("control: freq }", "cc: 1 }").contains("web panel"));
        assert!(bad("control: ptt }", "control: power }").contains("only shows"));
        assert!(bad("size: [6, 2]", "size: [13, 2]").contains("grid columns"));
        assert!(bad("kind: absolute }", "kind: button }").contains("does not fit"));
    }

    #[test]
    fn midi_controls_still_need_an_encoding() {
        let e = Profile::from_yaml(
            "surfaces: { x: { kind: midi, port: X } }\nmappings:\n  - input: { surface: x, cc: 1 }\n    control: { kind: relative }\n    action: { toggle: var.a }\n",
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("encoding"), "{e}");
    }
}
