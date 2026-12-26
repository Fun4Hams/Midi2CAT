// SPDX-License-Identifier: GPL-3.0-or-later
//! The web panel everyone starts with: a basic transceiver panel for the
//! radios in the profile, used as long as the profile has no panel of its
//! own. It lives in memory only and is not written to the profile file.

use crate::config::{Endpoint, Profile, Surface};

/// Selector of the built-in panel, when there are several radios and the
/// profile has no `radio` selector.
const SELECTOR: &str = "panel_radio";

/// `@R` is the radio, `@P` the panel, `@C` the volume curve.
const PANEL: &str = r##"
surfaces:
  "@P":
    kind: web
    title: Transceiver
    controls:
      freq:   { type: frequency, at: [0, 0], size: [9, 2] }
      mode:   { type: selector, at: [9, 0], size: [3, 2], label: Mode, choices: [LSB, USB, CWU, AM, DIGU], names: [LSB, USB, CW, AM, DIG] }
      smeter: { type: analog_meter, at: [0, 2], size: [5, 3], label: S, unit: dBm, range: [-127, -33], warn: -73 }
      power:  { type: analog_meter, at: [5, 2], size: [4, 3], label: Power, unit: W, range: [0, 100] }
      ptt:    { type: button, at: [9, 2], size: [3, 3], label: PTT, color: "#d92d2d" }
      volume: { type: fader, at: [0, 5], size: [9, 1], label: Volume }
      swr:    { type: meter, at: [9, 5], size: [3, 1], label: SWR, range: [1, 3], warn: 2 }
      drive:  { type: fader, at: [0, 6], size: [6, 1], label: Drive, unit: "%", range: [0, 100] }
      band:   { type: selector, at: [0, 7], size: [12, 1], label: Band, choices: [160m, 80m, 60m, 40m, 30m, 20m, 17m, 15m, 12m, 10m, 6m], names: [160, 80, 60, 40, 30, 20, 17, 15, 12, 10, 6] }
      step:   { type: selector, at: [6, 6], size: [6, 1], label: Step, choices: [0, 10, 100, 500, 1000, 10000], names: [Auto, 10 Hz, 100 Hz, 500 Hz, 1 kHz, 10 kHz] }
    layouts:
      phone:
        columns: 6
        controls:
          freq:   { at: [0, 0], size: [6, 2] }
          mode:   { at: [0, 2], size: [3, 2] }
          swr:    { at: [3, 2], size: [3, 2] }
          smeter: { at: [0, 4], size: [6, 3] }
          power:  { at: [0, 7], size: [3, 3] }
          ptt:    { at: [3, 7], size: [3, 3] }
          volume: { at: [0, 10], size: [6, 1] }
          drive:  { at: [0, 11], size: [3, 1] }
          band:   { at: [0, 12], size: [6, 2] }
          step:   { at: [3, 11], size: [3, 1] }
mappings:
  - input: { surface: "@P", control: freq }
    control: { kind: relative }
    action:
      step:
        key: "radio.@R.rx1.vfo.a.freq"
        mode_key: "radio.@R.rx1.mode"
        base: { default: 100, CW: 10, AM: 1000, FM: 2500 }
        snap: true
        min_from: var.step
  - input: { surface: "@P", control: mode }
    control: { kind: choice }
    action: { set: { key: "radio.@R.rx1.mode" } }
  - input: { surface: "@P", control: band }
    control: { kind: choice }
    action: { set: { key: "radio.@R.rx1.band" } }
  - input: { surface: "@P", control: step }
    control: { kind: choice }
    action: { set: { key: var.step } }
  - input: { surface: "@P", control: ptt }
    control: { kind: button }
    action: { set: { key: "radio.@R.tx.ptt", value: "{pressed}" } }
  - input: { surface: "@P", control: volume }
    control: { kind: absolute, curve: @C }
    action: { set: { key: "radio.@R.volume" } }
  - input: { surface: "@P", control: drive }
    control: { kind: absolute, range: [0, 100] }
    action: { set: { key: "radio.@R.tx.drive" } }
feedback:
  - { key: "radio.@R.rx1.vfo.a.freq", output: { surface: "@P", control: freq } }
  - { key: "radio.@R.rx1.mode", output: { surface: "@P", control: mode } }
  - { key: "radio.@R.rx1.band", output: { surface: "@P", control: band } }
  - { key: var.step, output: { surface: "@P", control: step } }
  - { key: "radio.@R.tx.ptt", output: { surface: "@P", control: ptt } }
  - { key: "radio.@R.rx1.meter.s", output: { surface: "@P", control: smeter } }
  - { key: "radio.@R.tx.meter.power", output: { surface: "@P", control: power } }
  - { key: "radio.@R.tx.meter.swr", output: { surface: "@P", control: swr } }
  - { key: "radio.@R.volume", output: { surface: "@P", control: volume, fader: { curve: @C } } }
  - { key: "radio.@R.tx.drive", output: { surface: "@P", control: drive } }
"##;

/// Added when the panel can switch radios.
const RADIO_SELECTOR: &str = r#"
surfaces:
  "@P":
    kind: web
    controls:
      radio: { type: selector, at: [0, 8], size: [12, 1], label: Radio, choices: @L }
    layouts: { phone: { columns: 6, controls: { radio: { at: [3, 3], size: [3, 1] } } } }
mappings:
  - input: { surface: "@P", control: radio }
    control: { kind: choice }
    action: { select: { name: @S, to: "{value}" } }
feedback:
  - { key: "var.@S", output: { surface: "@P", control: radio } }
"#;

/// Added when a radio sends its signal, below the frequency. `@T` is that
/// radio, `@N` the label. Not on phones: the panel fits their screen without
/// scrolling, and the signal is a lot of data for a mobile connection.
const SPECTRUM: &str = r#"
surfaces:
  "@P":
    kind: web
    controls:
      spectrum: { type: spectrum, at: [0, 2], size: [12, 4], label: "@N" }
mappings:
  - input: { surface: "@P", control: spectrum }
    control: { kind: choice }
    action: { set: { key: "radio.@T.rx1.vfo.a.freq" } }
feedback:
  - { key: "radio.@T.rx1.vfo.a.freq", output: { surface: "@P", control: spectrum } }
"#;

/// Added when a radio has sound, beside a shorter volume fader.
const AUDIO: &str = r#"
surfaces:
  "@P":
    kind: web
    controls:
      audio: { type: audio, at: [6, 5], size: [3, 1], label: Audio }
    layouts: { phone: { columns: 6, controls: { audio: { at: [3, 10], size: [3, 1] } } } }
feedback:
  - { key: "radio.@R.rx1.vfo.a.freq", output: { surface: "@P", control: audio } }
"#;

/// Added when a radio takes transmit audio, beside a shorter drive fader. Not
/// on phones: browsers there have no microphone without HTTPS.
const MICROPHONE: &str = r#"
surfaces:
  "@P":
    kind: web
    controls:
      mic: { type: microphone, at: [3, 6], size: [3, 1], label: Microphone }
feedback:
  - { key: "radio.@R.tx.ptt", output: { surface: "@P", control: mic } }
"#;

/// Put the controls of `more` on the panel `name` too.
fn merge(panel: &mut Profile, more: Profile, name: &str) {
    if let (
        Some(Surface::Web {
            controls, layouts, ..
        }),
        Some(Surface::Web {
            controls: extra,
            layouts: places,
            ..
        }),
    ) = (panel.surfaces.get_mut(name), more.surfaces.get(name))
    {
        controls.extend(extra.clone());
        for (screen, l) in layouts.iter_mut() {
            if let Some(p) = places.get(screen) {
                l.controls.extend(p.controls.clone());
            }
        }
    }
    panel.mappings.extend(more.mappings);
    panel.feedback.extend(more.feedback);
}

/// Add the built-in panel to a profile that has radios but no web panel.
pub fn add(profile: &mut Profile) {
    if profile
        .surfaces
        .values()
        .any(|s| matches!(s, Surface::Web { .. }))
    {
        return;
    }
    let radios: Vec<String> = profile
        .endpoints
        .iter()
        .filter(|(n, e)| {
            profile.is_enabled(n)
                && matches!(
                    e,
                    Endpoint::Tci { .. }
                        | Endpoint::Rigctld { .. }
                        | Endpoint::Kenwood { .. }
                        | Endpoint::Icom { .. }
                )
        })
        .map(|(n, _)| n.clone())
        .collect();
    let selector = match (profile.selectors.get("radio"), radios.len()) {
        (Some(list), _) if list.len() > 1 => Some("radio"),
        (_, 0) => return,
        (_, 1) => None,
        _ => Some(SELECTOR),
    };
    let radio = match selector {
        Some(s) => format!("${s}"),
        None => radios[0].clone(),
    };
    let mut name = "transceiver".to_string();
    while profile.surfaces.contains_key(&name) || profile.endpoints.contains_key(&name) {
        name.push('_');
    }
    // An SDR program's volume is an amplitude: even steps for the ear need
    // the log curve. A transceiver's AF gain is a knob position already.
    let tci: Vec<&String> = radios
        .iter()
        .filter(|r| matches!(profile.endpoints.get(*r), Some(Endpoint::Tci { .. })))
        .collect();
    let all_tci = tci.len() == radios.len();
    // Only TCI brings the signal itself. Beside other radios the spectrum
    // stays with the one that has it, and says which one that is.
    let (scope, scope_label) = match tci.first() {
        Some(_) if all_tci => (radio.clone(), "Spectrum".to_string()),
        Some(first) => (first.to_string(), format!("Spectrum {first}")),
        None => Default::default(),
    };
    let curve = if all_tci {
        "{ log: { range_db: 60 } }"
    } else {
        "linear"
    };
    let choices = match selector {
        Some("radio") => profile.selectors["radio"].clone(),
        Some(_) => radios.clone(),
        None => Vec::new(),
    };
    let head = selector
        .map(|s| format!("selectors: {}\n", serde_json::json!({ s: choices.clone() })))
        .unwrap_or_default();
    let parse = |text: &str| {
        let text = text
            .replace("@R", &radio)
            .replace("@P", &name)
            .replace("@C", curve)
            .replace("@T", &scope)
            .replace("@N", &scope_label)
            .replace("@S", selector.unwrap_or_default())
            .replace("@L", &serde_json::json!(choices).to_string());
        Profile::from_yaml(&format!("{head}{text}"))
    };
    let Ok(mut panel) = parse(PANEL) else {
        return;
    };
    if selector.is_some() {
        if let Ok(more) = parse(RADIO_SELECTOR) {
            merge(&mut panel, more, &name);
            // Room for it on the phone.
            if let Some(Surface::Web { layouts, .. }) = panel.surfaces.get_mut(&name) {
                for l in layouts.values_mut() {
                    if let Some(c) = l.controls.get_mut("swr") {
                        c.size.1 = 1;
                    }
                }
            }
        }
    }
    let sound = |r: &String| match profile.endpoints.get(r) {
        Some(Endpoint::Tci { .. }) => true,
        Some(
            Endpoint::Rigctld { audio, .. }
            | Endpoint::Kenwood { audio, .. }
            | Endpoint::Icom { audio, .. },
        ) => audio.is_some(),
        _ => false,
    };
    if radios.iter().any(sound) {
        if let Ok(more) = parse(AUDIO) {
            if let Some(Surface::Web {
                controls, layouts, ..
            }) = panel.surfaces.get_mut(&name)
            {
                if let Some(c) = controls.get_mut("volume") {
                    c.size.0 = 6;
                }
                for l in layouts.values_mut() {
                    if let Some(c) = l.controls.get_mut("volume") {
                        c.size.0 = 3;
                    }
                }
            }
            merge(&mut panel, more, &name);
        }
    }
    let talks = |r: &String| match profile.endpoints.get(r) {
        Some(Endpoint::Tci { .. }) => true,
        Some(
            Endpoint::Rigctld { audio_out, .. }
            | Endpoint::Kenwood { audio_out, .. }
            | Endpoint::Icom { audio_out, .. },
        ) => audio_out.is_some(),
        _ => false,
    };
    if radios.iter().any(talks) {
        if let Ok(more) = parse(MICROPHONE) {
            if let Some(Surface::Web { controls, .. }) = panel.surfaces.get_mut(&name) {
                if let Some(c) = controls.get_mut("drive") {
                    c.size.0 = 3;
                }
            }
            merge(&mut panel, more, &name);
        }
    }
    if !scope.is_empty() {
        if let Ok(more) = parse(SPECTRUM) {
            if let Some(Surface::Web { controls, .. }) = panel.surfaces.get_mut(&name) {
                for c in controls.values_mut().filter(|c| c.at.1 >= 2) {
                    c.at.1 += 4;
                }
            }
            merge(&mut panel, more, &name);
        }
    }
    profile.surfaces.extend(panel.surfaces);
    profile.mappings.extend(panel.mappings);
    profile.feedback.extend(panel.feedback);
    if selector == Some(SELECTOR) {
        profile.selectors.insert(SELECTOR.into(), choices);
    }
    profile.builtin_panel = Some(name);
}

/// The profile for the web UI. What ShackHub added itself is kept apart
/// under `builtin_panel`, so lists and editors show only what is in the file.
pub fn profile_json(p: &Profile) -> serde_json::Value {
    let Some(name) = &p.builtin_panel else {
        return serde_json::to_value(p).unwrap_or_default();
    };
    let mut own = p.clone();
    let surface = own.surfaces.remove(name);
    own.selectors.remove(SELECTOR);
    let (panel, rest) = own
        .mappings
        .into_iter()
        .partition::<Vec<_>, _>(|m| m.input.surface.contains(name));
    own.mappings = rest;
    let (shows, rest) = own
        .feedback
        .into_iter()
        .partition::<Vec<_>, _>(|f| f.output.surface.contains(name));
    own.feedback = rest;
    let mut v = serde_json::to_value(&own).unwrap_or_default();
    v["builtin_panel"] = serde_json::json!({
        "name": name, "surface": surface, "mappings": panel, "feedback": shows,
    });
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(yaml: &str) -> Profile {
        let mut p = Profile::from_yaml(yaml).unwrap();
        add(&mut p);
        p
    }

    #[test]
    fn one_radio_gets_a_panel() {
        let p = with("endpoints: { sdr: { kind: tci, url: \"ws://x\" } }");
        assert_eq!(p.builtin_panel.as_deref(), Some("transceiver"));
        p.validate().unwrap();
        let text = serde_json::to_string(&p.mappings).unwrap();
        assert!(text.contains("radio.sdr.tx.ptt") && !text.contains('@'));
        assert!(text.contains("range_db"));
        assert!(p.selectors.is_empty());
        // The page sees it apart from the profile.
        let v = profile_json(&p);
        assert_eq!(v["surfaces"], serde_json::json!({}));
        assert_eq!(v["mappings"], serde_json::json!([]));
        assert_eq!(v["builtin_panel"]["name"], "transceiver");
        assert_eq!(v["builtin_panel"]["mappings"].as_array().unwrap().len(), 8);
        // The page finds the receiver of the audio control here.
        assert!(v["builtin_panel"]["feedback"]
            .to_string()
            .contains(r#""control":"audio""#));
    }

    #[test]
    fn nothing_overlaps() {
        let (tci, rig) = (
            "{ kind: tci, url: \"ws://x\" }",
            "{ kind: rigctld, address: \"x:1\" }",
        );
        let usb = "{ kind: rigctld, address: \"x:1\", audio: \"USB Audio CODEC\" }";
        let talk = "{ kind: rigctld, address: \"x:1\", audio_out: \"USB Audio CODEC\" }";
        for (radios, scope) in [
            (format!("a: {tci}"), Some("radio.a.")),
            (format!("a: {tci}, b: {tci}"), Some("radio.$panel_radio.")),
            (format!("a: {rig}, b: {tci}"), Some("radio.b.")),
            (format!("a: {rig}"), None),
            (format!("a: {rig}, b: {rig}"), None),
            (format!("a: {usb}"), None),
            (format!("a: {rig}, b: {usb}"), None),
            (format!("a: {talk}"), None),
        ] {
            let p = with(&format!("endpoints: {{ {radios} }}"));
            p.validate().unwrap();
            let Some(Surface::Web {
                controls, layouts, ..
            }) = p.surfaces.get("transceiver")
            else {
                panic!()
            };
            // The spectrum is there for the radio that has one.
            let key = p
                .feedback
                .iter()
                .find(|f| f.output.control.as_deref() == Some("spectrum"))
                .and_then(|f| f.key.clone());
            assert_eq!(key, scope.map(|r| format!("{r}rx1.vfo.a.freq")));
            assert_eq!(controls.contains_key("spectrum"), scope.is_some());
            let sound = radios.contains("tci") || radios.contains("audio:");
            assert_eq!(controls.contains_key("audio"), sound);
            let talks = radios.contains("tci") || radios.contains("audio_out");
            assert_eq!(controls.contains_key("mic"), talks);
            let mut used = std::collections::BTreeSet::new();
            for (n, c) in controls {
                assert!(c.at.0 + c.size.0 <= 12, "{n}");
                for x in c.at.0..c.at.0 + c.size.0 {
                    for y in c.at.1..c.at.1 + c.size.1 {
                        assert!(used.insert((x, y)), "{n} at {x},{y}");
                    }
                }
            }
            for (screen, l) in layouts {
                let all = controls.keys().filter(|c| *c != "spectrum" && *c != "mic");
                assert!(l.controls.keys().eq(all), "{screen:?}");
                let mut used = std::collections::BTreeSet::new();
                for p in l.controls.values() {
                    for x in p.at.0..p.at.0 + p.size.0 {
                        for y in p.at.1..p.at.1 + p.size.1 {
                            assert!(used.insert((x, y)), "{screen:?} {x},{y}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_digit_tunes_by_its_place() {
        use crate::engine::{Effect, Engine, PanelInput};
        use crate::state::Value;
        let mut e = Engine::new(with("endpoints: { sdr: { kind: tci, url: \"ws://x\" } }"));
        let key = "radio.sdr.rx1.vfo.a.freq";
        e.handle_state(key, Value::Number(7_074_003.0), 0.0);
        let mut add = |hz: f64, now: f64| {
            let fx = e.handle_panel("transceiver", "freq", PanelInput::Add(hz), now);
            fx.iter().find_map(|f| match f {
                Effect::Set { value, .. } => value.as_f64(),
                _ => None,
            })
        };
        // Exactly: no snapping to the mode's step.
        assert_eq!(add(1000.0, 1000.0), Some(7_075_003.0));
        assert_eq!(add(-1.0, 2000.0), Some(7_075_002.0));
        assert_eq!(add(10_000_000.0, 3000.0), Some(17_075_002.0));
        // Nothing below zero.
        assert_eq!(add(-100_000_000.0, 4000.0), None);
    }

    #[test]
    fn the_step_size_is_followed() {
        use crate::engine::{Effect, Engine, PanelInput};
        use crate::state::Value;
        let mut e = Engine::new(with("endpoints: { sdr: { kind: tci, url: \"ws://x\" } }"));
        assert_eq!(e.state().get("var.step"), Some(&Value::Number(0.0)));
        e.handle_state("radio.sdr.rx1.mode", Value::Text("USB".into()), 0.0);
        e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(7_074_000.0), 0.0);
        let mut now = 0.0;
        for (step, hz) in [
            ("0", 100.0),
            ("500", 500.0),
            ("10000", 10_000.0),
            ("0", 100.0),
        ] {
            now += 5000.0;
            e.handle_panel("transceiver", "step", PanelInput::Choose(step.into()), now);
            e.handle_state("radio.sdr.rx1.vfo.a.freq", Value::Number(7_070_000.0), now);
            let fx = e.handle_panel("transceiver", "freq", PanelInput::Turn(1), now + 1000.0);
            let to = fx.iter().find_map(|f| match f {
                Effect::Set { value, .. } => value.as_f64(),
                _ => None,
            });
            assert_eq!(to, Some(7_070_000.0 + hz), "step {step}");
        }
    }

    #[test]
    fn several_radios_can_be_switched() {
        let two = "endpoints: { a: { kind: tci, url: \"ws://x\" }, b: { kind: rigctld, address: \"x:1\" } }\n";
        let p = with(two);
        p.validate().unwrap();
        assert_eq!(p.selectors["panel_radio"], ["a", "b"]);
        assert!(serde_json::to_string(&p.mappings)
            .unwrap()
            .contains("radio.$panel_radio.tx.ptt"));
        assert_eq!(profile_json(&p)["selectors"], serde_json::Value::Null);
        // The profile's own selector is used if there is one.
        let p = with(&format!("{two}selectors: {{ radio: [b, a] }}"));
        p.validate().unwrap();
        assert_eq!(p.selectors.len(), 1);
        assert!(serde_json::to_string(&p.mappings)
            .unwrap()
            .contains("radio.$radio.tx.ptt"));
    }

    #[test]
    fn no_panel_without_radio_or_beside_an_own_panel() {
        assert!(with("name: x").builtin_panel.is_none());
        assert!(
            with("endpoints: { h: { kind: http, base_url: \"http://x\" } }")
                .builtin_panel
                .is_none()
        );
        assert!(with(
            "endpoints: { sdr: { kind: tci, url: \"ws://x\" } }\nsurfaces: { mine: { kind: web } }"
        )
        .builtin_panel
        .is_none());
    }

    #[test]
    fn a_taken_name_is_left_alone() {
        let p = with("endpoints: { sdr: { kind: tci, url: \"ws://x\" } }\nsurfaces: { transceiver: { kind: midi, port: X } }");
        assert_eq!(p.builtin_panel.as_deref(), Some("transceiver_"));
    }
}
