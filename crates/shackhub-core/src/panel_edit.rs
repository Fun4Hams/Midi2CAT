// SPDX-License-Identifier: GPL-3.0-or-later
//! Edit a web panel in the text of a profile: the panel itself together with
//! its mappings and feedback, in one step. What did not change keeps its
//! place and its comments.

use crate::config::{Feedback, Mapping, Profile, Surface};
use crate::engine::{Effect, Engine};
use crate::profile_edit::{
    clean, feedback_yaml, finish, flow, insert_item_text, is_section_item, mapping_yaml,
    put_map_entry, remove_map_entry_text, scalar, section_items,
};
use crate::state::Value;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::BTreeMap;

/// A panel with everything that belongs to it, as the editor sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelDoc {
    pub surface: Json,
    #[serde(default)]
    pub mappings: Vec<Json>,
    #[serde(default)]
    pub feedback: Vec<Json>,
    /// Selectors the panel needs, added when the profile lacks them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub selectors: BTreeMap<String, Vec<String>>,
}

/// In one form, so that two of them can be compared. Read as YAML, like the
/// file: `value: 7074000` is fine there, and not for the JSON reader.
fn normal<T: Serialize + for<'a> Deserialize<'a>>(
    what: &str,
    v: &Json,
) -> Result<(T, Json), String> {
    let text = v.to_string();
    let t: T = serde_yaml_ng::with::singleton_map_recursive::deserialize(
        serde_yaml_ng::Deserializer::from_str(&text),
    )
    .map_err(|e| format!("{what}: {e}"))?;
    let j = clean(serde_json::to_value(&t).map_err(|e| e.to_string())?);
    Ok((t, j))
}

fn whole(text: &str) -> Result<Json, String> {
    let mut v: serde_yaml_ng::Value = serde_yaml_ng::from_str(text).map_err(|e| e.to_string())?;
    v.apply_merge().map_err(|e| e.to_string())?;
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// The items of a list section as they are in the file, in file order.
/// (`Profile` splits and drops some of them.)
fn items(text: &str, section: &str) -> Result<Vec<Json>, String> {
    let all = whole(text)?;
    Ok(match all.get(section) {
        Some(Json::Array(a)) => a.clone(),
        _ => Vec::new(),
    })
}

fn surface_of(item: &Json, holder: &str) -> Vec<String> {
    match &item[holder]["surface"] {
        Json::String(s) => vec![s.clone()],
        Json::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(String::from))
            .collect(),
        _ => Vec::new(),
    }
}

/// Belongs to this panel alone. A rule for several surfaces is left as it is.
fn owned(item: &Json, holder: &str, name: &str) -> bool {
    surface_of(item, holder) == [name]
}

fn entry(text: &str, name: &str) -> Result<Option<Json>, String> {
    let all = whole(text)?;
    Ok(all["surfaces"].get(name).cloned())
}

/// The surface without `enabled`, and whether it is switched on.
fn split_enabled(mut v: Json) -> (Json, bool) {
    let on = v
        .as_object_mut()
        .and_then(|o| o.remove("enabled"))
        .and_then(|e| e.as_bool())
        .unwrap_or(true);
    (v, on)
}

/// Read a panel. `None`: there is no web panel of that name in the file.
pub fn read(text: &str, name: &str) -> Result<Option<PanelDoc>, String> {
    let Some(raw) = entry(text, name)? else {
        return Ok(None);
    };
    let (raw, _) = split_enabled(raw);
    let (surface, json) = normal::<Surface>(name, &raw)?;
    if !matches!(surface, Surface::Web { .. }) {
        return Ok(None);
    }
    let mut doc = PanelDoc {
        surface: json,
        mappings: Vec::new(),
        feedback: Vec::new(),
        selectors: BTreeMap::new(),
    };
    for m in items(text, "mappings")? {
        if owned(&m, "input", name) {
            doc.mappings.push(normal::<Mapping>("mapping", &m)?.1);
        }
    }
    for f in items(text, "feedback")? {
        if owned(&f, "output", name) {
            doc.feedback.push(normal::<Feedback>("feedback", &f)?.1);
        }
    }
    Ok(Some(doc))
}

fn panel_lines(name: &str, v: &Json, on: bool, indent: &str) -> Vec<String> {
    let step = if indent.len() >= 4 { "    " } else { "  " };
    let (i1, i2) = (format!("{indent}{step}"), format!("{indent}{step}{step}"));
    let mut out = vec![
        format!("{indent}{}:", scalar(name)),
        format!("{i1}kind: web"),
    ];
    if !on {
        out.push(format!("{i1}enabled: false"));
    }
    for key in ["title", "grid"] {
        if let Some(x) = v.get(key) {
            out.push(format!("{i1}{key}: {}", flow(x)));
        }
    }
    let controls = v["controls"].as_object().filter(|c| !c.is_empty());
    if let Some(controls) = controls {
        out.push(format!("{i1}controls:"));
        for (id, c) in controls {
            let c = c.as_object().cloned().unwrap_or_default();
            let first = ["type", "at", "size", "label"];
            let rest = c.keys().map(String::as_str).filter(|k| !first.contains(k));
            let fields: Vec<String> = first
                .into_iter()
                .chain(rest)
                .filter_map(|k| c.get(k).map(|x| format!("{k}: {}", flow(x))))
                .collect();
            out.push(format!("{i2}{}: {{ {} }}", scalar(id), fields.join(", ")));
        }
    }
    if let Some(layouts) = v["layouts"].as_object().filter(|l| !l.is_empty()) {
        let (i3, i4) = (format!("{i2}{step}"), format!("{i2}{step}{step}"));
        out.push(format!("{i1}layouts:"));
        for (screen, l) in layouts {
            out.push(format!("{i2}{screen}:"));
            out.push(format!("{i3}columns: {}", l["columns"]));
            let places = l["controls"].as_object().filter(|c| !c.is_empty());
            if let Some(places) = places {
                out.push(format!("{i3}controls:"));
                for (id, p) in places {
                    let (at, size) = (flow(&p["at"]), flow(&p["size"]));
                    out.push(format!("{i4}{}: {{ at: {at}, size: {size} }}", scalar(id)));
                }
            }
        }
    }
    out
}

/// Bring the panel's items of a list section to `new`. Unchanged ones stay;
/// a changed one is rewritten in place, matched by its control.
fn update_items<T: Serialize + for<'a> Deserialize<'a>>(
    text: &str,
    section: &str,
    holder: &str,
    name: &str,
    new: &[Json],
    yaml: impl Fn(&T, &str) -> String,
) -> Result<String, String> {
    let mut want: Vec<(T, Json)> = Vec::new();
    for v in new {
        if !owned(v, holder, name) {
            return Err(format!("{section}: an entry is not for the panel '{name}'"));
        }
        want.push(normal::<T>(section, v)?);
    }
    let old = items(text, section)?;
    let mine: Vec<(usize, Json)> = old
        .iter()
        .enumerate()
        .filter(|(_, v)| owned(v, holder, name))
        .map(|(i, v)| Ok((i, normal::<T>(section, v)?.1)))
        .collect::<Result<_, String>>()?;
    let mut changed = Vec::new();
    for (i, v) in mine {
        match want.iter().position(|(_, w)| *w == v) {
            Some(p) => {
                want.remove(p);
            }
            None => changed.push((i, v)),
        }
    }
    let mut out: Vec<String> = text.lines().map(String::from).collect();
    if !changed.is_empty() {
        let lines: Vec<&str> = text.lines().collect();
        let (ranges, indent) = section_items(&lines, section)
            .filter(|(r, _)| r.len() == old.len())
            .ok_or_else(|| {
                format!(
                    "`{section}:` is written in a way the editor can't change; use the Profile tab"
                )
            })?;
        let mut edits = Vec::new();
        for (i, v) in changed {
            let control = &v[holder]["control"];
            let by = want
                .iter()
                .position(|(_, w)| &w[holder]["control"] == control);
            let text = by.map(|p| yaml(&want.remove(p).0, &" ".repeat(indent)));
            edits.push((ranges[i], text));
        }
        for ((first, last), new) in edits.into_iter().rev() {
            let new: Vec<String> = new
                .iter()
                .flat_map(|t| t.lines())
                .map(String::from)
                .collect();
            out.splice(first..last, new);
        }
        // An emptied list reads as "nothing", which a list may not be.
        let lines: Vec<&str> = out.iter().map(String::as_str).collect();
        if let Some(key) = lines
            .iter()
            .position(|l| l.trim_end() == format!("{section}:"))
        {
            if !lines[key + 1..]
                .iter()
                .take_while(|l| is_section_item(l))
                .any(|l| l.trim_start().starts_with("- "))
            {
                out[key] = format!("{section}: []");
            }
        }
    }
    let mut text = out.join("\n") + "\n";
    for (t, _) in &want {
        text = insert_item_text(&text, section, |indent| yaml(t, indent))?;
    }
    Ok(text)
}

/// Add or replace the panel `name`. `was` is what the editor started from
/// (nothing for a new panel): if the file says something else by now,
/// nothing is changed.
pub fn write(
    text: &str,
    name: &str,
    new: &PanelDoc,
    was: Option<&PanelDoc>,
) -> Result<String, String> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err("a panel's name may have letters, digits, _ and -".into());
    }
    let now = read(text, name)?;
    match (&now, was) {
        (Some(_), None) => return Err(format!("there already is a panel '{name}'")),
        (None, Some(_)) => return Err(format!("the panel '{name}' was removed meanwhile")),
        (Some(n), Some(w))
            if (&n.surface, &n.mappings, &n.feedback) != (&w.surface, &w.mappings, &w.feedback) =>
        {
            return Err(
                "the panel was changed elsewhere meanwhile; cancel and edit it again".into(),
            )
        }
        _ => {}
    }
    let p = Profile::from_yaml(text).map_err(|e| e.to_string())?;
    if now.is_none() && (p.surfaces.contains_key(name) || p.endpoints.contains_key(name)) {
        return Err(format!("there already is a device called '{name}'"));
    }
    let (surface, json) = normal::<Surface>(name, &new.surface)?;
    if !matches!(surface, Surface::Web { .. }) {
        return Err("not a web panel".into());
    }
    let mut out = text.to_string();
    for (s, choices) in &new.selectors {
        if !p.selectors.contains_key(s) {
            let line = format!("{}: {}", scalar(s), flow(&serde_json::json!(choices)));
            out = put_map_entry(&out, "selectors", s, |indent| {
                vec![format!("{indent}{line}")]
            })?;
        }
    }
    if now.as_ref().map(|n| &n.surface) != Some(&json) {
        let on = entry(text, name)?.is_none_or(|e| split_enabled(e).1);
        out = put_map_entry(&out, "surfaces", name, |i| panel_lines(name, &json, on, i))?;
    }
    out = update_items::<Mapping>(&out, "mappings", "input", name, &new.mappings, mapping_yaml)?;
    out = update_items::<Feedback>(
        &out,
        "feedback",
        "output",
        name,
        &new.feedback,
        feedback_yaml,
    )?;
    finish(out.lines().map(String::from).collect())
}

/// What the controls of a panel that is being edited would show now:
/// control → values. Rules that are not finished yet show nothing.
pub fn preview<'a>(
    text: &str,
    name: &str,
    doc: &PanelDoc,
    state: impl IntoIterator<Item = (&'a String, &'a Value)>,
) -> Result<BTreeMap<String, Json>, String> {
    let mut p = Profile::from_yaml(text).map_err(|e| e.to_string())?;
    let (surface, _) = normal::<Surface>(name, &doc.surface)?;
    p.surfaces = [(name.to_string(), surface)].into_iter().collect();
    p.mappings.clear();
    p.sync.clear();
    // Rules shared with other surfaces are not part of `doc`.
    p.feedback.retain(|f| {
        f.output.surface.iter().count() > 1 && f.output.surface.iter().any(|s| s == name)
    });
    p.feedback.extend(
        doc.feedback
            .iter()
            .filter_map(|f| Some(normal::<Feedback>("feedback", f).ok()?.0)),
    );
    for (s, choices) in &doc.selectors {
        if !p.selectors.contains_key(s) {
            p.selectors.insert(s.clone(), choices.clone());
        }
    }
    let mut engine = Engine::new(p);
    for (k, v) in state {
        engine.seed_state(k, v.clone());
    }
    let shows = engine.refresh_all(Some(name), 0.0);
    Ok(shows
        .into_iter()
        .filter_map(|e| match e {
            Effect::Panel { control, show, .. } => Some((control, show)),
            _ => None,
        })
        .collect())
}

/// Remove the panel with its mappings and feedback.
pub fn remove(text: &str, name: &str) -> Result<String, String> {
    if read(text, name)?.is_none() {
        return Err(format!("no web panel '{name}' in the profile"));
    }
    let mut out = update_items::<Mapping>(text, "mappings", "input", name, &[], mapping_yaml)?;
    out = update_items::<Feedback>(&out, "feedback", "output", name, &[], feedback_yaml)?;
    out = remove_map_entry_text(&out, "surfaces", name)?;
    finish(out.lines().map(String::from).collect())
}

/// The ready-made panel for the radios of this profile, to start from.
pub fn template(profile: &Profile) -> Option<PanelDoc> {
    let mut p = profile.clone();
    p.surfaces.retain(|_, s| !matches!(s, Surface::Web { .. }));
    p.builtin_panel = None;
    let before: Vec<String> = p.selectors.keys().cloned().collect();
    p.mappings.clear();
    p.feedback.clear();
    crate::default_panel::add(&mut p);
    let name = p.builtin_panel.clone()?;
    let json = |v: Json| clean(v);
    Some(PanelDoc {
        surface: json(serde_json::to_value(&p.surfaces[&name]).ok()?),
        mappings: p
            .mappings
            .iter()
            .filter_map(|m| serde_json::to_value(m).ok())
            .map(json)
            .collect(),
        feedback: p
            .feedback
            .iter()
            .filter_map(|f| serde_json::to_value(f).ok())
            .map(json)
            .collect(),
        selectors: p
            .selectors
            .into_iter()
            .filter(|(k, _)| !before.contains(k))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BASE: &str = r#"# my station
name: Test
endpoints:
  sdr: { kind: tci, url: "ws://x" }
surfaces:
  desk: { kind: midi, port: X }   # the controller
  other: { kind: web, controls: { vol: { type: led, at: [0, 0] } } }
  shack:
    kind: web
    title: Shack
    controls:
      ptt: { type: button, at: [0, 0] }
      vol: { type: fader, at: [1, 0], size: [3, 1] }
mappings:
  # volume by hand
  - name: Desk volume
    input: { surface: desk, cc: 1 }
    control: { kind: absolute }
    action: { set: { key: radio.sdr.volume } }
  - name: Panel PTT
    input: { surface: shack, control: ptt }
    control: { kind: button }
    action: { set: { key: radio.sdr.tx.ptt, value: "{pressed}" } }   # careful

  # after it
  - name: Panel go
    input: { surface: shack, control: ptt }
    control: { kind: button }
    action: { set: { key: radio.sdr.rx1.vfo.a.freq, value: 7074000 } }
  - name: Panel volume
    input: { surface: shack, control: vol }
    control: { kind: absolute }
    action: { set: { key: radio.sdr.volume } }
feedback:
  - { key: radio.sdr.volume, output: { surface: [other, shack], control: vol } }
  - { key: radio.sdr.tx.ptt, output: { surface: shack, control: ptt } }
"#;

    #[test]
    fn preview_shows_what_is_not_saved_yet() {
        let mut d = read(BASE, "shack").unwrap().unwrap();
        d.surface["controls"]["s"] =
            json!({ "type": "analog_meter", "at": [0, 1], "unit": "dBm", "range": [-127, -27] });
        d.surface["controls"]["new"] = json!({ "type": "display", "at": [4, 1] });
        let out = |c: &str| json!({ "surface": "shack", "control": c });
        d.feedback
            .push(json!({ "key": "radio.sdr.rx1.meter.s", "output": out("s") }));
        d.feedback.push(json!({ "key": "", "output": out("new") }));
        let state = BTreeMap::from([
            ("radio.sdr.rx1.meter.s".to_string(), Value::Number(-77.0)),
            ("radio.sdr.volume".to_string(), Value::Number(0.25)),
        ]);
        let shows = preview(BASE, "shack", &d, &state).unwrap();
        assert_eq!(shows["s"]["pos"], 0.5);
        assert_eq!(
            shows["vol"]["pos"], 0.25,
            "from a rule shared with another panel"
        );
        assert!(shows["new"].get("value").is_none());
    }

    #[test]
    fn a_phone_layout_is_saved_and_checked() {
        let mut d = read(BASE, "shack").unwrap().unwrap();
        let was = d.clone();
        d.surface["layouts"] = json!({ "phone": { "columns": 4,
            "controls": { "ptt": { "at": [0, 0], "size": [4, 3] } } } });
        let t = write(BASE, "shack", &d, Some(&was)).unwrap();
        assert!(t.contains("ptt: { at: [0, 0], size: [4, 3] }"), "{t}");
        let back = read(&t, "shack").unwrap().unwrap();
        assert_eq!(back.surface["layouts"], d.surface["layouts"]);
        for (from, to) in [
            ("size\":[4", "size\":[5"),
            ("\"ptt\":{\"at", "\"gone\":{\"at"),
        ] {
            let l = d.surface["layouts"].to_string().replacen(from, to, 1);
            let mut bad = d.clone();
            bad.surface["layouts"] = serde_json::from_str(&l).unwrap();
            assert!(write(BASE, "shack", &bad, Some(&was)).is_err(), "{l}");
        }
    }

    #[test]
    fn unchanged_is_untouched() {
        let d = read(BASE, "shack").unwrap().unwrap();
        assert_eq!((d.mappings.len(), d.feedback.len()), (3, 1));
        assert_eq!(write(BASE, "shack", &d, Some(&d)).unwrap(), BASE);
        assert!(read(BASE, "desk").unwrap().is_none());
    }

    #[test]
    fn changes_only_what_changed() {
        let was = read(BASE, "shack").unwrap().unwrap();
        let mut d = was.clone();
        d.mappings[2]["action"]["set"]["key"] = json!("radio.sdr.tx.drive");
        d.surface["controls"]["led"] = json!({ "type": "led", "at": [5, 0], "size": [1, 1] });
        d.feedback.push(json!({ "key": "radio.sdr.tx.ptt", "output": { "surface": "shack", "control": "led" } }));
        let t = write(BASE, "shack", &d, Some(&was)).unwrap();
        assert!(t.contains("radio.sdr.tx.drive"), "{t}");
        for kept in [
            "# my station",
            "# the controller",
            "# volume by hand",
            "# careful",
            "# after it",
        ] {
            assert!(t.contains(kept), "{kept} lost in\n{t}");
        }
        assert_eq!(read(&t, "shack").unwrap().unwrap(), d);
        // The rule for two surfaces is not this panel's to change.
        assert!(t.contains("[other, shack]"));
        // Someone else saved in between.
        assert!(write(&t, "shack", &d, Some(&was))
            .unwrap_err()
            .contains("elsewhere"));
        assert!(write(&t, "shack", &d, None)
            .unwrap_err()
            .contains("already"));
        assert!(write(&t, "desk", &d, None).is_err());
    }

    #[test]
    fn removes_a_panel_with_its_rules() {
        let shared = BASE.replace("[other, shack], control: vol", "shack, control: vol");
        let t = remove(&shared, "shack").unwrap();
        assert!(!t.contains("shack"), "{t}");
        assert!(
            t.contains("Desk volume") && t.contains("feedback: []"),
            "{t}"
        );
        assert!(remove(&t, "shack").is_err());
    }

    #[test]
    fn the_ready_made_panel_can_be_saved() {
        let text = "name: T\nendpoints:\n  a: { kind: tci, url: \"ws://x\" }\n  b: { kind: rigctld, address: \"x:1\" }\n";
        let p = Profile::from_yaml(text).unwrap();
        let mut d = template(&p).unwrap();
        assert_eq!(d.selectors.len(), 1);
        // As the page does it: under its own name.
        let s = serde_json::to_string(&d)
            .unwrap()
            .replace("\"transceiver\"", "\"mine\"");
        d = serde_json::from_str(&s).unwrap();
        let t = write(text, "mine", &d, None).unwrap();
        let back = read(&t, "mine").unwrap().unwrap();
        assert_eq!(
            (back.mappings, back.feedback),
            (d.mappings.clone(), d.feedback.clone())
        );
        // And gone again, down to the text it started from.
        let t = remove(&t, "mine").unwrap();
        assert!(!t.contains("mine"), "{t}");
        assert!(template(&Profile::from_yaml("name: T").unwrap()).is_none());
    }
}
