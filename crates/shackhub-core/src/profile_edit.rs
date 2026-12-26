// SPDX-License-Identifier: GPL-3.0-or-later
//! Text edits of a profile file that keep the user's comments and layout:
//! add a mapping (e.g. from MIDI-learn) or remove one by name.

use crate::config::{Action, Feedback, Mapping, Memory, Profile, Qrz};
use serde_json::Value as Json;

/// One mapping as a YAML list item in compact flow style:
///
/// ```yaml
///   - name: RX1 volume
///     input: { surface: xtouch, channel: 1, pitch_bend: true }
///     control: { kind: absolute }
///     action: { set: { key: radio.thetis.rx1.volume } }
/// ```
pub fn mapping_yaml(m: &Mapping, indent: &str) -> String {
    let v = clean(serde_json::to_value(m).unwrap_or(Json::Null));
    item_yaml(&v, &["name", "when", "input", "control", "action"], indent)
}

/// A feedback rule as a YAML list item.
pub fn feedback_yaml(f: &Feedback, indent: &str) -> String {
    let v = clean(serde_json::to_value(f).unwrap_or(Json::Null));
    item_yaml(&v, &["key", "text", "when", "output"], indent)
}

fn item_yaml(v: &Json, order: &[&str], indent: &str) -> String {
    let mut out = String::new();
    let mut first = true;
    if let Json::Object(map) = v {
        // Known fields in their usual order, then any others, so no field
        // is ever lost (a missing `when` changed what a rule does).
        let rest = map.keys().filter(|k| !order.contains(&k.as_str()));
        let keys: Vec<&str> = order
            .iter()
            .copied()
            .chain(rest.map(String::as_str))
            .collect();
        for key in keys {
            let Some(val) = map.get(key) else { continue };
            let lead = if first {
                format!("{indent}- ")
            } else {
                format!("{indent}  ")
            };
            first = false;
            out.push_str(&format!("{lead}{key}: {}\n", flow(val)));
        }
    }
    out
}

/// Drop nulls and the defaults that only add noise.
pub(crate) fn clean(v: Json) -> Json {
    let accel_default =
        serde_json::to_value(crate::encoder::AccelerationConfig::default()).unwrap_or(Json::Null);
    clean_inner(v, &accel_default)
}

fn clean_inner(v: Json, accel_default: &Json) -> Json {
    match v {
        Json::Object(map) => Json::Object(
            map.into_iter()
                .filter(|(k, v)| {
                    let default = match k.as_str() {
                        "pitch_bend" | "invert" | "snap" | "retain" => v == &Json::Bool(false),
                        "curve" => v == "linear",
                        "takeover" => v == "jump",
                        "on" => v == "press",
                        "long_ms" => v.as_f64() == Some(500.0),
                        _ => false,
                    };
                    !v.is_null() && !default
                })
                .map(|(k, v)| {
                    if k == "acceleration" && &v == accel_default {
                        (k, Json::Object(Default::default()))
                    } else {
                        (k, clean_inner(v, accel_default))
                    }
                })
                .collect(),
        ),
        Json::Array(a) => Json::Array(
            a.into_iter()
                .map(|x| clean_inner(x, accel_default))
                .collect(),
        ),
        // 50.0 -> 50
        Json::Number(n) => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 && !n.is_i64() && !n.is_u64() => {
                Json::from(f as i64)
            }
            _ => Json::Number(n),
        },
        other => other,
    }
}

pub(crate) fn flow(v: &Json) -> String {
    match v {
        Json::Object(map) if map.is_empty() => "{}".into(),
        Json::Object(map) => {
            let inner: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{}: {}", scalar(k), flow(v)))
                .collect();
            format!("{{ {} }}", inner.join(", "))
        }
        Json::Array(a) => {
            let inner: Vec<String> = a.iter().map(flow).collect();
            format!("[{}]", inner.join(", "))
        }
        Json::String(s) => scalar(s),
        other => other.to_string(),
    }
}

/// A string as a YAML scalar: plain when that is unambiguous, else quoted.
pub(crate) fn scalar(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ' '))
        && !s.starts_with(['-', ' '])
        && !s.ends_with(' ')
        && s.parse::<f64>().is_err()
        && !matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "yes" | "no" | "on" | "off" | "null" | "y" | "n" | "~"
        );
    if plain {
        s.to_string()
    } else {
        serde_json::to_string(s).unwrap_or_default()
    }
}

fn is_top_level(line: &str) -> bool {
    line.chars()
        .next()
        .is_some_and(|c| !c.is_whitespace() && c != '#' && c != '-')
}

/// Line range `(start, end)` of the body of the top-level `mappings:` key
/// (start = first line after the key, end = exclusive).
fn section_block(lines: &[&str], section: &str) -> Option<(usize, usize)> {
    let block = format!("{section}:");
    let inline = format!("{section}: ");
    let key = lines
        .iter()
        .position(|l| l.trim_end() == block || l.starts_with(&inline))?;
    let end = lines[key + 1..]
        .iter()
        .position(|l| is_top_level(l))
        .map(|p| key + 1 + p)
        .unwrap_or(lines.len());
    Some((key + 1, end))
}

/// Append a mapping to the profile text. The result is checked by parsing.
pub fn insert_mapping(text: &str, m: &Mapping) -> Result<String, String> {
    insert_item(text, "mappings", |indent| mapping_yaml(m, indent))
}

/// Append a feedback rule to the profile text.
pub fn insert_feedback(text: &str, f: &Feedback) -> Result<String, String> {
    insert_item(text, "feedback", |indent| feedback_yaml(f, indent))
}

fn insert_item(text: &str, section: &str, item: impl Fn(&str) -> String) -> Result<String, String> {
    let s = insert_item_text(text, section, item)?;
    Profile::from_yaml(&s).map_err(|e| e.to_string())?;
    Ok(s)
}

/// The same without checking the result.
pub(crate) fn insert_item_text(
    text: &str,
    section: &str,
    item: impl Fn(&str) -> String,
) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String>;
    match section_block(&lines, section) {
        Some((start, end)) => {
            let key_line = lines[start - 1].trim_end();
            // `section: []`: replace by a block.
            let inline = key_line != format!("{section}:");
            if inline && key_line != format!("{section}: []") {
                return Err(format!(
                    "`{section}:` is not a block list; add the entry by hand"
                ));
            }
            // Indent of the existing items, default two spaces.
            let indent = lines[start..end]
                .iter()
                .find(|l| l.trim_start().starts_with("- "))
                .map(|l| l[..l.len() - l.trim_start().len()].to_string())
                .unwrap_or_else(|| "  ".into());
            // Insert after the last line that belongs to the list.
            let mut at = end;
            while at > start && {
                let t = lines[at - 1].trim_start();
                t.is_empty() || (t.starts_with('#') && !lines[at - 1].starts_with(&indent))
            } {
                at -= 1;
            }
            out = lines[..at].iter().map(|s| s.to_string()).collect();
            if inline {
                out[start - 1] = format!("{section}:");
            }
            out.extend(item(&indent).lines().map(String::from));
            out.extend(lines[at..].iter().map(|s| s.to_string()));
        }
        None => {
            out = lines.iter().map(|s| s.to_string()).collect();
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(format!("{section}:"));
            out.extend(item("  ").lines().map(String::from));
        }
    }
    let mut s = out.join("\n");
    s.push('\n');
    Ok(s)
}

/// Whether a line can be part of a section's body.
pub(crate) fn is_section_item(line: &str) -> bool {
    !is_top_level(line)
}

/// Line ranges of the items of a block list section, and their indent.
/// Blank lines and comments before the next item are not part of one.
pub(crate) fn section_items(lines: &[&str], section: &str) -> Option<(Vec<(usize, usize)>, usize)> {
    let (start, end) = section_block(lines, section)?;
    let indent_of = |l: &str| l.len() - l.trim_start().len();
    let indent = lines[start..end]
        .iter()
        .find(|l| l.trim_start().starts_with("- "))
        .map(|l| indent_of(l))?;
    let firsts: Vec<usize> = (start..end)
        .filter(|&i| indent_of(lines[i]) == indent && lines[i].trim_start().starts_with("- "))
        .collect();
    let ranges = firsts
        .iter()
        .enumerate()
        .map(|(n, &first)| {
            let mut last = firsts.get(n + 1).copied().unwrap_or(end);
            while last > first + 1 && {
                let t = lines[last - 1].trim_start();
                t.is_empty() || t.starts_with('#')
            } {
                last -= 1;
            }
            (first, last)
        })
        .collect();
    Some((ranges, indent))
}

/// Line range `[first, last)` and indent of the entry `name:` in a map
/// section such as `surfaces:` or `endpoints:`.
fn map_entry_range(lines: &[&str], section: &str, name: &str) -> Option<(usize, usize, usize)> {
    let (start, end) = section_block(lines, section)?;
    let key_of = |l: &str| -> Option<String> {
        let t = l.trim_start();
        if t.starts_with('#') || t.starts_with('-') {
            return None;
        }
        if t.starts_with('"') {
            // The name itself may contain a colon.
            return serde_json::Deserializer::from_str(t)
                .into_iter::<String>()
                .next()?
                .ok();
        }
        let (k, _) = t.split_once(':')?;
        Some(k.trim().trim_matches(['"', '\'']).to_string())
    };
    let first = (start..end).find(|&i| {
        let ind = lines[i].len() - lines[i].trim_start().len();
        ind > 0 && key_of(lines[i]).as_deref() == Some(name)
    })?;
    let indent = lines[first].len() - lines[first].trim_start().len();
    let mut last = first + 1;
    while last < end {
        let t = lines[last].trim_start();
        let ind = lines[last].len() - t.len();
        if !t.is_empty() && ind <= indent {
            break;
        }
        last += 1;
    }
    // Trailing blank lines stay with what follows.
    while last > first + 1 && lines[last - 1].trim().is_empty() {
        last -= 1;
    }
    Some((first, last, indent))
}

/// Add or replace the entry `name` of a map section (`surfaces` or
/// `endpoints`), written as one flow-style line. The section is created when
/// missing. The result is checked by parsing.
pub fn upsert_map_entry(
    text: &str,
    section: &str,
    name: &str,
    value: &Json,
) -> Result<String, String> {
    let value = clean(value.clone());
    let new = put_map_entry(text, section, name, |indent| {
        vec![format!("{indent}{}: {}", scalar(name), flow(&value))]
    })?;
    finish(new.lines().map(String::from).collect())
}

/// The same with the entry's lines given, and without checking the result.
pub(crate) fn put_map_entry(
    text: &str,
    section: &str,
    name: &str,
    entry: impl Fn(&str) -> Vec<String>,
) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    if let Some((first, last, indent)) = map_entry_range(&lines, section, name) {
        out.splice(first..last, entry(&" ".repeat(indent)));
    } else if let Some((start, end)) = section_block(&lines, section) {
        let key_line = lines[start - 1].trim_end();
        if key_line != format!("{section}:") {
            if key_line != format!("{section}: {{}}") {
                return Err(format!(
                    "`{section}:` is not a block map; add the entry by hand"
                ));
            }
            out[start - 1] = format!("{section}:");
        }
        let indent = lines[start..end]
            .iter()
            .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
            .map(|l| l[..l.len() - l.trim_start().len()].to_string())
            .unwrap_or_else(|| "  ".into());
        let mut at = end;
        while at > start && lines[at - 1].trim().is_empty() {
            at -= 1;
        }
        out.splice(at..at, entry(&indent));
    } else {
        // Put a new section before `mappings:` when there is one.
        let at = lines
            .iter()
            .position(|l| l.trim_end() == "mappings:" || l.starts_with("mappings: "))
            .unwrap_or(lines.len());
        let mut block = vec![format!("{section}:")];
        block.extend(entry("  "));
        if at < lines.len() {
            block.push(String::new());
        } else if out.last().is_some_and(|l| !l.trim().is_empty()) {
            block.insert(0, String::new());
        }
        out.splice(at..at, block);
    }
    Ok(out.join("\n") + "\n")
}

/// Remove the entry `name` of a map section. Fails (by parsing) when
/// mappings or feedback still use it.
pub fn remove_map_entry(text: &str, section: &str, name: &str) -> Result<String, String> {
    let new = remove_map_entry_text(text, section, name)?;
    finish(new.lines().map(String::from).collect())
}

/// The same without checking the result.
pub(crate) fn remove_map_entry_text(
    text: &str,
    section: &str,
    name: &str,
) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let (first, last, _) = map_entry_range(&lines, section, name)
        .ok_or_else(|| format!("no {section} entry named '{name}'"))?;
    let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    out.drain(first..last);
    Ok(out.join("\n") + "\n")
}

/// Line range `[first, last)` and indent of the mapping called `name`.
/// Only items that start with `- name: ...` are found, which is how the
/// examples and MIDI-learn write them.
fn mapping_range(lines: &[&str], name: &str) -> Result<(usize, usize, usize), String> {
    let (start, end) = section_block(lines, "mappings").ok_or("no mappings in the profile")?;
    let item_name = |l: &str| -> Option<String> {
        let rest = l.trim_start().strip_prefix("- name:")?.trim();
        let rest = rest.split(" #").next().unwrap_or(rest).trim();
        Some(
            serde_yaml_ng::from_str::<String>(rest)
                .unwrap_or_else(|_| rest.trim_matches(['"', '\'']).to_string()),
        )
    };
    let first = (start..end)
        .find(|&i| item_name(lines[i]).as_deref() == Some(name))
        .ok_or_else(|| {
            format!("no mapping named '{name}' (or it does not start with `- name:`)")
        })?;
    let indent = lines[first].len() - lines[first].trim_start().len();
    // The item ends at the next line at the same indent that starts a new
    // item or a comment, or at the end of the block.
    let mut last = first + 1;
    while last < end {
        let l = lines[last];
        let t = l.trim_start();
        let ind = l.len() - t.len();
        if !t.is_empty() && ind <= indent {
            break;
        }
        if t.is_empty() {
            // A blank line followed by something at item level also ends it.
            let next = lines[last + 1..end].iter().find(|l| !l.trim().is_empty());
            if next.is_none_or(|n| n.len() - n.trim_start().len() <= indent) {
                break;
            }
        }
        last += 1;
    }
    Ok((first, last, indent))
}

pub(crate) fn finish(out: Vec<String>) -> Result<String, String> {
    let mut s = out.join("\n");
    s.push('\n');
    Profile::from_yaml(&s).map_err(|e| e.to_string())?;
    Ok(s)
}

/// Check a web UI address: `host:port` with an IP address, e.g.
/// `127.0.0.1:8737` or `0.0.0.0:8737`.
pub fn check_listen(listen: &str) -> Result<(), String> {
    listen
        .trim()
        .parse::<std::net::SocketAddr>()
        .map(|_| ())
        .map_err(|_| format!("'{listen}' is not an address like 0.0.0.0:8737"))
}

/// Set `server: { listen: ... }`, replacing the `server:` section when
/// there is one, otherwise adding it after `name:` (or at the top).
pub fn set_server_listen(text: &str, listen: &str) -> Result<String, String> {
    check_listen(listen)?;
    let line = format!("server: {{ listen: \"{}\" }}", listen.trim());
    set_top_line(text, "server", line)
}

/// Set or remove the login for QRZ.com.
pub fn set_qrz(text: &str, qrz: Option<&Qrz>) -> Result<String, String> {
    // JSON strings are YAML strings.
    let quoted = |s: &str| serde_json::Value::from(s).to_string();
    let line = qrz.map(|q| {
        let (user, password) = (quoted(&q.username), quoted(&q.password));
        format!("qrz: {{ username: {user}, password: {password} }}")
    });
    set_top_line(text, "qrz", line)
}

/// Set `iaru_region: 1`, 2 or 3.
pub fn set_iaru_region(text: &str, region: u8) -> Result<String, String> {
    set_top_line(text, "iaru_region", format!("iaru_region: {region}"))
}

/// Store a memory. `was` is the name it had before; without it the name
/// must be new.
pub fn set_memory(
    text: &str,
    was: Option<&str>,
    name: &str,
    memory: &Memory,
) -> Result<String, String> {
    memory.check(name)?;
    let taken = Profile::from_yaml(text)
        .map_err(|e| e.to_string())?
        .memories
        .contains_key(name);
    if taken && was != Some(name) {
        return Err(format!("there is already a memory '{name}'"));
    }
    let line = |indent: &str| {
        let v = clean(serde_json::to_value(memory).unwrap_or(Json::Null));
        vec![format!("{indent}{}: {}", scalar(name), flow(&v))]
    };
    let new = match was {
        // Replaced where it stands.
        Some(was) => {
            let lines: Vec<&str> = text.lines().collect();
            let (first, last, indent) = map_entry_range(&lines, "memories", was)
                .ok_or_else(|| format!("there is no memory '{was}' any more"))?;
            let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
            out.splice(first..last, line(&" ".repeat(indent)));
            out.join("\n")
        }
        None => put_map_entry(text, "memories", name, line)?,
    };
    finish(new.lines().map(String::from).collect())
}

/// Set a top-level entry that fits on one line, in the place it has or
/// after `name:`; without a line it is removed.
fn set_top_line(text: &str, key: &str, line: impl Into<Option<String>>) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
    if let Some(first) = lines
        .iter()
        .position(|l| l.trim_end() == format!("{key}:") || l.starts_with(&format!("{key}: ")))
    {
        let mut last = first + 1;
        while last < lines.len() && (lines[last].starts_with(' ') || lines[last].trim().is_empty())
        {
            last += 1;
        }
        while last > first + 1 && lines[last - 1].trim().is_empty() {
            last -= 1;
        }
        out.splice(first..last, line.into());
    } else if let Some(line) = line.into() {
        let at = lines
            .iter()
            .position(|l| l.starts_with("name:"))
            .map(|i| i + 1)
            .unwrap_or(0);
        out.insert(at, line);
    }
    finish(out)
}

/// Remove the mapping called `name`.
pub fn remove_mapping(text: &str, name: &str) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let (first, last, _) = mapping_range(&lines, name)?;
    let mut out: Vec<String> = lines[..first].iter().map(|s| s.to_string()).collect();
    out.extend(lines[last..].iter().map(|s| s.to_string()));
    finish(out)
}

/// Replace the mapping called `name` by `m`, at the same place. Comments
/// inside the old item are lost; everything else stays as it is.
pub fn replace_mapping(text: &str, name: &str, m: &Mapping) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let (first, last, indent) = mapping_range(&lines, name)?;
    let mut out: Vec<String> = lines[..first].iter().map(|s| s.to_string()).collect();
    out.extend(
        mapping_yaml(m, &" ".repeat(indent))
            .lines()
            .map(String::from),
    );
    out.extend(lines[last..].iter().map(|s| s.to_string()));
    finish(out)
}

/// The state key a mapping's action changes, if it has one.
pub fn action_key(a: &Action) -> Option<&str> {
    match a {
        Action::Set { key, .. } | Action::Step { key, .. } | Action::Cycle { key, .. } => Some(key),
        Action::Toggle(key) => Some(key),
        // e.g. toggle a variable, then send it over HTTP
        Action::Macro(list) => list.iter().find_map(action_key),
        _ => None,
    }
}

/// Replace the mapping called `name` by `m`, and move the feedback that
/// showed the old key on the same controller (its LED, fader, bar or
/// display) to the new key, so the control keeps showing what it changes.
/// Returns the new text and how many feedback rules moved.
pub fn replace_mapping_and_feedback(
    text: &str,
    name: &str,
    m: &Mapping,
) -> Result<(String, usize), String> {
    let old = Profile::from_yaml(text).map_err(|e| e.to_string())?;
    let old_m = old
        .mappings
        .iter()
        .find(|x| x.name.as_deref() == Some(name));
    let mut out = replace_mapping(text, name, m)?;
    let (Some(old_m), Some(new_key)) = (old_m, action_key(&m.action)) else {
        return Ok((out, 0));
    };
    let Some(old_key) = action_key(&old_m.action) else {
        return Ok((out, 0));
    };
    if old_key == new_key {
        return Ok((out, 0));
    }
    let hits: Vec<usize> = old
        .feedback
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.key.as_deref() == Some(old_key)
                && f.output
                    .surface
                    .iter()
                    .any(|s| old_m.input.surface.contains(s))
        })
        .map(|(i, _)| i)
        .collect();
    let mut moved = 0;
    for i in hits {
        let mut f = old.feedback[i].clone();
        f.key = Some(new_key.to_string());
        if let Some(t) = &f.when {
            f.when = Some(t.clone());
        }
        match replace_feedback(&out, i, &f) {
            Ok(t) => {
                out = t;
                moved += 1;
            }
            // Written in a form we can't edit item by item: leave it.
            Err(_) => break,
        }
    }
    Ok((out, moved))
}

/// Replace the feedback rule number `index` (from 0, in file order).
fn replace_feedback(text: &str, index: usize, f: &Feedback) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let (items, indent) =
        section_items(&lines, "feedback").ok_or("feedback is not a block list")?;
    let (first, last) = *items.get(index).ok_or("feedback item not found")?;
    let mut out: Vec<String> = lines[..first].iter().map(|s| s.to_string()).collect();
    out.extend(
        feedback_yaml(f, &" ".repeat(indent))
            .lines()
            .map(String::from),
    );
    out.extend(lines[last..].iter().map(|s| s.to_string()));
    let s = finish(out)?;
    // The rule must still be number `index`, with the new key.
    let p = Profile::from_yaml(&s).map_err(|e| e.to_string())?;
    if p.feedback.get(index).and_then(|x| x.key.as_deref()) != f.key.as_deref() {
        return Err("feedback item not found".into());
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memories_are_stored_renamed_and_removed() {
        let m = |f: f64| Memory {
            freq: f,
            mode: Some("USB".into()),
            filter: None,
        };
        let s = "name: t # mine\n\nmappings: []\n";
        let s = set_memory(s, None, "Net 20 m", &m(14.2e6)).unwrap();
        let s = set_memory(&s, None, "14:00 \"DX\"", &m(14.195e6)).unwrap();
        let s = set_memory(&s, None, "7.100", &m(7.1e6)).unwrap();
        assert!(s.contains("  Net 20 m: { "), "{s}");
        assert!(s.contains("# mine"));
        let names = |s: &str| {
            let p = Profile::from_yaml(s).unwrap();
            p.memories.keys().cloned().collect::<Vec<_>>().join("|")
        };
        assert_eq!(names(&s), "14:00 \"DX\"|7.100|Net 20 m");
        assert!(set_memory(&s, None, "7.100", &m(1e6)).is_err());
        assert!(set_memory(&s, Some("7.100"), "Net 20 m", &m(1e6)).is_err());
        assert!(set_memory(&s, Some("gone"), "x", &m(1e6)).is_err());
        assert!(set_memory(&s, None, "a{b}", &m(1e6)).is_err());
        let s = set_memory(&s, Some("14:00 \"DX\""), "DX", &m(14.195e6)).unwrap();
        assert_eq!(names(&s), "7.100|DX|Net 20 m");
        let mut s = set_memory(&s, Some("DX"), "DX", &m(14.19e6)).unwrap();
        for n in ["7.100", "Net 20 m", "DX"] {
            s = remove_map_entry(&s, "memories", n).unwrap();
        }
        assert_eq!(names(&s), "");
        assert_eq!(names(&set_memory(&s, None, "x", &m(1e6)).unwrap()), "x");
    }

    #[test]
    fn the_qrz_login_comes_and_goes() {
        let text = "name: t\nmappings: []\n";
        let q = Qrz {
            username: "DL1ABC".into(),
            password: "a \"b\" # {c}: \\ü".into(),
        };
        let s = set_qrz(text, Some(&q)).unwrap();
        assert_eq!(Profile::from_yaml(&s).unwrap().qrz, Some(q));
        assert_eq!(set_qrz(&s, None).unwrap(), text);
        assert_eq!(set_qrz(text, None).unwrap(), text);
    }

    #[test]
    fn region_is_one_line() {
        let s = set_iaru_region("name: t\nmappings: []\n", 2).unwrap();
        assert_eq!(s, "name: t\niaru_region: 2\nmappings: []\n");
        let s = set_iaru_region(&s, 3).unwrap();
        assert_eq!(s, "name: t\niaru_region: 3\nmappings: []\n");
        assert!(set_iaru_region(&s, 4).is_err());
    }

    const BASE: &str = r#"name: Test
surfaces:
  x1: { kind: midi, port: "X-Touch One", profile: xtouch-one }
endpoints:
  thetis: { kind: tci, url: "ws://127.0.0.1:50001" }

mappings:
  # Jog
  - name: Jog
    input: { surface: x1, cc: 88 }
    control: { kind: relative, encoding: twos_complement }
    action: { step: { key: "radio.thetis.rx1.vfo.a.freq", base: 10 } }

  - name: "Mute: RX1"
    input: { surface: x1, note: 16 }
    control: { kind: button, mode: latching }
    action: { toggle: "radio.thetis.rx1.mute" }

# Feedback below
feedback: []
"#;

    fn learned() -> Mapping {
        serde_json::from_value(serde_json::json!({
            "name": "Learned CC 70",
            "input": { "surface": "x1", "cc": 70 },
            "control": { "kind": "absolute", "range": [0, 100] },
            "action": { "set": { "key": "radio.thetis.tx.drive" } }
        }))
        .unwrap()
    }

    #[test]
    fn inserts_keeping_comments() {
        let s = insert_mapping(BASE, &learned()).unwrap();
        assert!(s.contains("  # Jog"));
        assert!(s.contains("# Feedback below"));
        assert!(s.contains("  - name: Learned CC 70\n    input: { surface: x1, cc: 70 }"));
        let p = Profile::from_yaml(&s).unwrap();
        assert_eq!(p.mappings.len(), 3);
        assert_eq!(p.mappings[2].name.as_deref(), Some("Learned CC 70"));
        // Inserted before the blank line and the top-level comment.
        let at = s.find("Learned").unwrap();
        assert!(at < s.find("# Feedback below").unwrap());
    }

    #[test]
    fn inserts_into_empty_and_missing_lists() {
        let empty = BASE.split("mappings:").next().unwrap().to_string() + "mappings: []\n";
        let s = insert_mapping(&empty, &learned()).unwrap();
        assert_eq!(Profile::from_yaml(&s).unwrap().mappings.len(), 1);
        let none = BASE.split("mappings:").next().unwrap();
        let s = insert_mapping(none, &learned()).unwrap();
        assert_eq!(Profile::from_yaml(&s).unwrap().mappings.len(), 1);
    }

    #[test]
    fn inserts_feedback() {
        let f: Feedback = serde_json::from_value(serde_json::json!({
            "key": "radio.thetis.rx1.mute",
            "output": { "surface": "x1", "led": { "cc": 16 } }
        }))
        .unwrap();
        let s = insert_feedback(BASE, &f).unwrap();
        assert!(s.contains("feedback:\n  - key: radio.thetis.rx1.mute\n    output: { surface: x1, led: { cc: 16 } }"), "{s}");
        assert_eq!(Profile::from_yaml(&s).unwrap().feedback.len(), 1);
    }

    #[test]
    fn replaces_in_place() {
        let mut m = learned();
        m.name = Some("Mute: RX1".into());
        let s = replace_mapping(BASE, "Mute: RX1", &m).unwrap();
        let p = Profile::from_yaml(&s).unwrap();
        assert_eq!(p.mappings.len(), 2);
        assert_eq!(p.mappings[1].name.as_deref(), Some("Mute: RX1"));
        assert!(s.contains("cc: 70"));
        assert!(!s.contains("rx1.mute\" }"));
        assert!(s.contains("  # Jog") && s.contains("# Feedback below"));
        assert!(replace_mapping(BASE, "nope", &m).is_err());
    }

    #[test]
    fn removes_by_name() {
        let s = remove_mapping(BASE, "Mute: RX1").unwrap();
        let p = Profile::from_yaml(&s).unwrap();
        assert_eq!(p.mappings.len(), 1);
        assert!(s.contains("# Feedback below"));
        let s = remove_mapping(BASE, "Jog").unwrap();
        assert_eq!(Profile::from_yaml(&s).unwrap().mappings.len(), 1);
        assert!(remove_mapping(BASE, "nope").is_err());
    }

    #[test]
    fn roundtrips_every_example_mapping() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "yaml"))
            .collect();
        files.sort();
        assert!(files.len() >= 3);
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let p = Profile::from_yaml(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            for m in &p.mappings {
                let y = format!("mappings:\n{}", mapping_yaml(m, "  "));
                let back: serde_yaml_ng::Value = serde_yaml_ng::from_str(&y).unwrap();
                let back = back["mappings"][0].clone();
                let back: Mapping = serde_yaml_ng::with::singleton_map_recursive::deserialize(back)
                    .unwrap_or_else(|e| panic!("{y}: {e}"));
                assert_eq!(
                    clean(serde_json::to_value(&back).unwrap()),
                    clean(serde_json::to_value(m).unwrap()),
                    "{y}"
                );
            }
        }
    }

    const MAPS: &str = "name: t\nsurfaces:\n  # controller\n  x1:\n    kind: midi\n    port: \"X-Touch One\"\n\nendpoints:\n  r1: { kind: tci, url: \"ws://127.0.0.1:50001\" }\n\nmappings: []\n";

    #[test]
    fn map_entry_add_replace_remove() {
        let v = serde_json::json!({"kind": "rigctld", "address": "127.0.0.1:4532"});
        let s = upsert_map_entry(MAPS, "endpoints", "ftx1", &v).unwrap();
        assert!(s.contains("  r1: { kind: tci"));
        assert!(s.contains("  ftx1: { kind: rigctld, address: \"127.0.0.1:4532\" }\n\nmappings"));
        let v2 = serde_json::json!({"kind": "midi", "port": "X-Touch"});
        let s = upsert_map_entry(&s, "surfaces", "x1", &v2).unwrap();
        assert!(s.contains("  # controller\n  x1: { kind: midi, port: X-Touch }\n\nendpoints"));
        let s = remove_map_entry(&s, "endpoints", "ftx1").unwrap();
        assert!(!s.contains("ftx1"));
        assert!(remove_map_entry(&s, "endpoints", "nope").is_err());
    }

    #[test]
    fn map_entry_creates_section() {
        let text = "name: t\nendpoints: {}\nmappings: []\n";
        let v = serde_json::json!({"kind": "midi", "port": "X"});
        let s = upsert_map_entry(text, "surfaces", "x", &v).unwrap();
        assert!(
            s.contains("surfaces:\n  x: { kind: midi, port: X }\n\nmappings"),
            "{s}"
        );
        let v = serde_json::json!({"kind": "tci", "url": "ws://h:1"});
        let s = upsert_map_entry(&s, "endpoints", "r", &v).unwrap();
        assert!(s.contains("endpoints:\n  r: { kind: tci"), "{s}");
    }

    #[test]
    fn removing_a_used_surface_is_refused() {
        let text = "name: t\nsurfaces:\n  x: { kind: midi, port: X }\nendpoints: {}\nmappings:\n  - name: m\n    input: { surface: x, cc: 1 }\n    control: { kind: button }\n    action: { set: { key: var.a, value: 1 } }\n";
        assert!(crate::config::Profile::from_yaml(text).is_ok());
        let e = remove_map_entry(text, "surfaces", "x").unwrap_err();
        assert!(e.contains("x"), "{e}");
    }

    #[test]
    fn selectors_are_added_and_removed() {
        let text = "name: t\nsurfaces:\n  x: { kind: midi, port: X }\nmappings:\n  - name: m\n    input: { surface: x, note: 1 }\n    control: { kind: button }\n    action: { select: { name: radio } }\n";
        assert!(crate::config::Profile::from_yaml(text).is_err());
        let v = serde_json::json!(["thetis", "ftx1"]);
        let s = upsert_map_entry(text, "selectors", "radio", &v).unwrap();
        assert!(
            s.contains("selectors:\n  radio: [thetis, ftx1]\n\nmappings"),
            "{s}"
        );
        // Still used by the mapping.
        assert!(remove_map_entry(&s, "selectors", "radio").is_err());
    }

    #[test]
    fn feedback_keeps_its_condition() {
        let p = crate::config::Profile::from_yaml(
            "surfaces: { x: { kind: midi, port: X } }
feedback:
  - text: \"DRIVE\"
    when: var.shift
    output: { surface: x, display: lcd, color: red }
",
        )
        .unwrap();
        let y = feedback_yaml(&p.feedback[0], "  ");
        assert!(y.contains("when: var.shift"), "{y}");
    }

    #[test]
    fn editing_a_mapping_moves_its_feedback() {
        let text = "surfaces:
  x1: { kind: midi, port: X }
  x2: { kind: midi, port: Y }
endpoints:
  radio: { kind: tci, url: \"ws://h:1\" }
mappings:
  - name: Volume
    input: { surface: x1, cc: 70 }
    control: { kind: absolute }
    action: { set: { key: radio.radio.volume } }
feedback:
  - key: radio.radio.rx1.nr
    output: { surface: x1, led: { cc: 2 } }
  # fader follows the volume
  - key: radio.radio.volume
    output: { surface: x1, fader: { cc: 70 } }

  - key: radio.radio.volume
    output: { surface: x2, fader: { cc: 70 } }
";
        let mut m = Profile::from_yaml(text).unwrap().mappings[0].clone();
        m.action = serde_json::from_value(
            serde_json::json!({ "set": { "key": "radio.radio.rx1.volume" } }),
        )
        .unwrap();
        let (out, n) = replace_mapping_and_feedback(text, "Volume", &m).unwrap();
        assert_eq!(n, 1, "{out}");
        let p = Profile::from_yaml(&out).unwrap();
        assert_eq!(p.feedback[0].key.as_deref(), Some("radio.radio.rx1.nr"));
        assert_eq!(p.feedback[1].key.as_deref(), Some("radio.radio.rx1.volume"));
        // another controller's feedback is left alone
        assert_eq!(p.feedback[2].key.as_deref(), Some("radio.radio.volume"));
        assert!(out.contains("# fader follows the volume"), "{out}");
        // same key: nothing moves
        let (_, n) = replace_mapping_and_feedback(&out, "Volume", &m).unwrap();
        assert_eq!(n, 0);
    }
    #[test]
    fn server_listen_is_added_or_replaced() {
        let base = "name: t\nsurfaces: {}\nendpoints: {}\nmappings: []\n";
        let a = set_server_listen(base, "0.0.0.0:8737").unwrap();
        assert_eq!(
            a.lines().nth(1),
            Some("server: { listen: \"0.0.0.0:8737\" }")
        );
        let block = "name: t\nserver:\n  listen: \"127.0.0.1:8737\"\n\nsurfaces: {}\nendpoints: {}\nmappings: []\n";
        let b = set_server_listen(block, "0.0.0.0:9000").unwrap();
        assert!(
            b.contains("server: { listen: \"0.0.0.0:9000\" }\n\nsurfaces"),
            "{b}"
        );
        assert!(!b.contains("127.0.0.1"));
        let p = Profile::from_yaml(&b).unwrap();
        assert_eq!(p.server.unwrap().listen, "0.0.0.0:9000");
        assert!(set_server_listen(base, "everywhere").is_err());
        assert!(set_server_listen(base, "0.0.0.0").is_err());
    }

    #[test]
    fn formulas_survive_a_round_trip() {
        let src = "name: t\nsurfaces:\n  x: { kind: midi, port: X }\nmappings:\n  - input: { surface: x, cc: 1 }\n    control: { kind: button }\n    action: { set: { key: radio.a.x, value: \"= max({radio.a.y}, 1) + ': q'\" } }\n";
        let m = Profile::from_yaml(src).unwrap().mappings.remove(0);
        let text =
            insert_mapping("name: t\nsurfaces:\n  x: { kind: midi, port: X }\n", &m).unwrap();
        let p = Profile::from_yaml(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        match &p.mappings[0].action {
            Action::Set { value, .. } => {
                assert_eq!(value.as_deref(), Some("= max({radio.a.y}, 1) + ': q'"))
            }
            a => panic!("{a:?}"),
        }
    }
}
