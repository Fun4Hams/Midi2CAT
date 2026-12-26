// SPDX-License-Identifier: GPL-3.0-or-later
//! The `antenna_switch` control of a web panel: radios against antennas.
//!
//! Each row is a radio port of the switch and has a key that takes the
//! number (or name) of an antenna. What is behind the key does not matter:
//! an Antenna Genius port, or a variable that an automation sends on over
//! MQTT or HTTP. Two rules hold whatever the hardware does: an antenna goes
//! to one radio at a time, and nothing is switched under a transmitter (the
//! latter wherever the change comes from, see `antenna_lock.rs`).

use crate::antenna_lock::same;
use crate::config::{PanelControl, SwitchRow};
use crate::engine::{Effect, Engine};
use crate::expr::resolve_vars;
use crate::state::Value;

/// A slow switch still reports the old antenna right after a change.
const SETTLE_MS: f64 = 1500.0;

/// The antenna a row has now: as reported, or as last asked for.
fn connected(e: &Engine, row: &SwitchRow, now: f64) -> Option<String> {
    let key = resolve_vars(&row.key, e.state());
    let asked = || e.state().get(&key).map(Value::to_string);
    match &row.shows {
        Some(s) if !e.set_within(&key, SETTLE_MS, now) => {
            let s = resolve_vars(s, e.state());
            e.state().get(&s).map(Value::to_string).or_else(asked)
        }
        _ => asked(),
    }
}

/// `choice` is `<row>:<antenna>`, rows from 0; no antenna disconnects.
/// The error is a reason for the user.
pub fn switch(
    e: &mut Engine,
    c: &PanelControl,
    choice: &str,
    now: f64,
) -> Result<Vec<Effect>, String> {
    let (n, antenna) = choice.split_once(':').ok_or("not a switch position")?;
    let n: usize = n.parse().map_err(|_| "not a switch position")?;
    let row = c.rows.get(n).ok_or("the switch has no such row")?;
    let value = if antenna.is_empty() {
        c.off
            .as_deref()
            .ok_or("this switch can't disconnect a radio")?
    } else {
        let at = c.choices.iter().position(|x| x == antenna);
        let at = at.ok_or("the switch has no such antenna")?;
        if !c.shared {
            for (i, other) in c.rows.iter().enumerate() {
                if i != n && connected(e, other, now).is_some_and(|x| same(&x, antenna)) {
                    let name = c.names.get(at).map_or(antenna, String::as_str);
                    return Err(format!("{name} is in use by {}", other.name));
                }
            }
        }
        antenna
    };
    if let Some(radio) = &row.radio {
        let radio = resolve_vars(&format!("radio.{radio}"), e.state()).into_owned();
        if e.radio_transmits(&radio) {
            return Err(format!("{} is transmitting", row.name));
        }
    }
    let key = resolve_vars(&row.key, e.state()).into_owned();
    let value = match value.parse::<f64>() {
        Ok(x) if x.to_string() == value => Value::Number(x),
        _ => Value::Text(value.to_string()),
    };
    // Switched at the box since: automations only send changes, so the key
    // has to hold what is there now before it changes.
    if row.shows.is_some() {
        if let Some(x) = connected(e, row, now) {
            e.correct(&key, Value::Text(x));
        }
    }
    let fx = e.set_external(&key, value, now);
    match e.take_refusal() {
        Some(why) => Err(why),
        None => Ok(fx),
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Profile;
    use crate::engine::{Effect, Engine, PanelInput};
    use crate::panel::{PanelClients, Rights};
    use crate::state::Value;

    const P: &str = r#"
endpoints:
  sdr: { kind: tci, url: "ws://x" }
  ag: { kind: antenna_genius, address: "x:9007" }
surfaces:
  shack:
    kind: web
    controls:
      ant:
        type: antenna_switch
        at: [0, 0]
        choices: [1, 2, 3]
        names: [Beam, Dipole, Vertical]
        off: 0
        rows:
          - { name: SDR, key: radio.ag.port.a.ant, shows: radio.ag.port.a.tx, radio: sdr }
          - { name: FTX-1, key: var.ant2 }
"#;

    #[test]
    fn one_radio_per_antenna_and_never_under_power() {
        let mut e = Engine::new(Profile::from_yaml(P).unwrap());
        let mut p = PanelClients::default();
        let mut go = |e: &mut Engine, operate: bool, v: &str, now: f64| {
            let r = Rights { operate, tx: false };
            let i = PanelInput::Choose(v.into());
            let (fx, r) = p.input(e, 1, r, "shack", "ant", i, now);
            let set = fx.into_iter().find_map(|f| match f {
                Effect::Set { key, value, .. } | Effect::Local { key, value } => {
                    Some(format!("{key}={value}"))
                }
                _ => None,
            });
            r.map(|()| set.unwrap_or_default())
        };
        let ok = |s: &str| Ok(s.to_string());
        let no = |s: &str| Err(s.to_string());
        assert!(go(&mut e, false, "0:1", 0.0).is_err());
        assert_eq!(go(&mut e, true, "0:1", 0.0), ok("radio.ag.port.a.ant=1"));
        // Taken at once, before the switch reports it.
        assert_eq!(go(&mut e, true, "1:1", 100.0), no("Beam is in use by SDR"));
        assert_eq!(go(&mut e, true, "1:2", 200.0), ok("var.ant2=2"));
        assert_eq!(
            go(&mut e, true, "0:2", 300.0),
            no("Dipole is in use by FTX-1")
        );
        // Switched to the vertical at the box itself: that counts from now on.
        e.handle_state("radio.ag.port.a.tx", Value::Number(3.0), 5000.0);
        assert_eq!(
            go(&mut e, true, "1:3", 5000.0),
            no("Vertical is in use by SDR")
        );
        assert_eq!(go(&mut e, true, "1:1", 5000.0), ok("var.ant2=1"));
        e.handle_state("radio.sdr.tx.ptt", Value::Bool(true), 6000.0);
        assert_eq!(go(&mut e, true, "0:2", 6000.0), no("SDR is transmitting"));
        assert_eq!(go(&mut e, true, "0:", 6000.0), no("SDR is transmitting"));
        e.handle_state("radio.sdr.tx.ptt", Value::Bool(false), 7000.0);
        assert_eq!(go(&mut e, true, "0:", 7200.0), ok("radio.ag.port.a.ant=0"));
        // Back to what was asked for before somebody turned the knob.
        let mut e = Engine::new(
            Profile::from_yaml(&P.replace("ant2 }", "ant2, shows: var.box }")).unwrap(),
        );
        assert_eq!(go(&mut e, true, "1:2", 0.0), ok("var.ant2=2"));
        e.handle_state("var.box", Value::Number(3.0), 5000.0);
        assert_eq!(go(&mut e, true, "1:2", 5000.0), ok("var.ant2=2"));
        for bad in ["0:9", "5:1", "x", ":1"] {
            assert!(go(&mut e, true, bad, 8000.0).is_err(), "{bad}");
        }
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
        assert!(Profile::from_yaml(P).and_then(|p| p.validate()).is_ok());
        assert!(bad("choices: [1, 2, 3]", "choices: [1, 2, 2]").contains("twice"));
        assert!(bad("key: var.ant2", "key: radio.ag.port.a.ant").contains("own key"));
        assert!(bad("key: var.ant2", "key: radio.sdr.tx.ptt").contains("transmit"));
        assert!(bad("radio: sdr", "radio: nope").contains("nope"));
        assert!(bad("type: antenna_switch", "type: selector").contains("antenna_switch"));
    }
}
