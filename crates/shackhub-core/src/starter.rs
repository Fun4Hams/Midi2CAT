// SPDX-License-Identifier: GPL-3.0-or-later
//! Ready-made mappings: an example profile with one controller and one
//! radio, applied to the user's own controller and radio by renaming them.

use crate::config::{Endpoint, Feedback, Mapping, Profile, Surface};
use crate::profile_edit;
use serde_json::Value as Json;

pub struct Template {
    pub id: String,
    /// "X-Touch One + Thetis via TCI"
    pub title: String,
    /// The example's setup notes (its header comment), e.g. which mode to
    /// put the controller in.
    pub notes: String,
    pub surface_name: String,
    pub surface: Surface,
    pub endpoint_name: String,
    pub endpoint: Endpoint,
    pub profile: Profile,
}

/// A template from an example profile; `None` unless it has exactly one
/// surface and one endpoint.
pub fn parse(id: &str, text: &str) -> Option<Template> {
    let profile = Profile::from_yaml(text).ok()?;
    if profile.surfaces.len() != 1 || profile.endpoints.len() != 1 || profile.mappings.is_empty() {
        return None;
    }
    let (surface_name, surface) = profile.surfaces.iter().next()?;
    let (endpoint_name, endpoint) = profile.endpoints.iter().next()?;
    let header: Vec<String> = text
        .lines()
        .take_while(|l| l.starts_with('#'))
        .map(|l| {
            l.trim_start_matches('#')
                .trim_start_matches(' ')
                .to_string()
        })
        .collect();
    // The first paragraph is the title: "Example profile: X + Y: details".
    let first = header.iter().take_while(|l| !l.trim().is_empty()).count();
    let title = header[..first].join(" ");
    let title = title
        .trim()
        .trim_start_matches("Example profile:")
        .trim_start_matches("Example:")
        .trim();
    let title = title.split(": ").next().unwrap_or(title);
    let title = title
        .split(". ")
        .next()
        .unwrap_or(title)
        .trim_end_matches('.');
    let title = if title.is_empty() {
        profile.name.clone().unwrap_or_else(|| id.to_string())
    } else {
        title.to_string()
    };
    // Steps ("1. …") and paragraphs, without those about running the
    // example from the source tree.
    let mut items: Vec<String> = Vec::new();
    for l in header.iter().skip(first) {
        let step = l
            .split_once(". ")
            .is_some_and(|(n, _)| n.parse::<u32>().is_ok());
        if l.trim().is_empty() || step || items.is_empty() {
            items.push(String::new());
        }
        if !l.trim().is_empty() {
            let last = items.last_mut().unwrap();
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(l.trim());
        }
    }
    let notes = items
        .into_iter()
        .filter(|i| !i.is_empty() && !i.contains("cargo run") && !i.contains(".yaml"))
        .map(|i| i.replace(" below", ""))
        .collect::<Vec<_>>()
        .join("\n");
    Some(Template {
        id: id.to_string(),
        title,
        notes,
        surface_name: surface_name.clone(),
        surface: surface.clone(),
        endpoint_name: endpoint_name.clone(),
        endpoint: endpoint.clone(),
        profile: profile.clone(),
    })
}

impl Template {
    /// The device profile of the template's controller (`xtouch-one`, …).
    pub fn device(&self) -> Option<&str> {
        match &self.surface {
            Surface::Midi { profile, .. } | Surface::Xctl { profile, .. } => profile.as_deref(),
            Surface::Streamdeck { .. } => Some("streamdeck"),
            Surface::Web { .. } => None,
        }
    }

    /// The MIDI port name the template expects, if any.
    pub fn port(&self) -> Option<&str> {
        match &self.surface {
            Surface::Midi { port, .. } => Some(port),
            _ => None,
        }
    }

    /// Whether the template fits a configured controller.
    pub fn fits(&self, s: &Surface) -> bool {
        let dev = match s {
            Surface::Midi { profile, .. } | Surface::Xctl { profile, .. } => profile.as_deref(),
            Surface::Streamdeck { .. } => Some("streamdeck"),
            Surface::Web { .. } => None,
        };
        if dev.is_some() {
            return dev == self.device();
        }
        match (s, self.port()) {
            (Surface::Midi { port, .. }, Some(p)) => {
                let (a, b) = (port.to_lowercase(), p.to_lowercase());
                a.contains(&b) || b.contains(&a)
            }
            _ => false,
        }
    }

    /// The template's mappings and feedback, for `surface` and `endpoint`.
    pub fn rewrite(&self, surface: &str, endpoint: &str) -> (Vec<Mapping>, Vec<Feedback>) {
        let fix = |v: Json| {
            rename(
                v,
                &self.surface_name,
                surface,
                &self.endpoint_name,
                endpoint,
            )
        };
        let mappings = self
            .profile
            .mappings
            .iter()
            .filter_map(|m| serde_json::from_value(fix(serde_json::to_value(m).ok()?)).ok())
            .collect();
        let feedback = self
            .profile
            .feedback
            .iter()
            .filter_map(|f| serde_json::from_value(fix(serde_json::to_value(f).ok()?)).ok())
            .collect();
        (mappings, feedback)
    }

    /// Add the template's mappings and feedback to the profile text.
    /// Mappings whose name is already taken are skipped.
    /// Returns the new text and the numbers added.
    pub fn apply(
        &self,
        text: &str,
        surface: &str,
        endpoint: &str,
    ) -> Result<(String, usize, usize), String> {
        let current = Profile::from_yaml(text).map_err(|e| e.to_string())?;
        if !current.surfaces.contains_key(surface) {
            return Err(format!("no controller named '{surface}'"));
        }
        if !current.endpoints.contains_key(endpoint) {
            return Err(format!("no radio named '{endpoint}'"));
        }
        let taken: std::collections::HashSet<String> = current
            .mappings
            .iter()
            .filter_map(|m| m.name.clone())
            .collect();
        let (mappings, feedback) = self.rewrite(surface, endpoint);
        let mut out = text.to_string();
        let mut n = 0;
        for m in mappings {
            if m.name.as_ref().is_some_and(|n| taken.contains(n)) {
                continue;
            }
            out = profile_edit::insert_mapping(&out, &m)?;
            n += 1;
        }
        let mut k = 0;
        if n > 0 {
            for f in feedback {
                out = profile_edit::insert_feedback(&out, &f)?;
                k += 1;
            }
        }
        Ok((out, n, k))
    }
}

/// Rename the template's controller and radio in every string.
fn rename(v: Json, s_old: &str, s_new: &str, e_old: &str, e_new: &str) -> Json {
    match v {
        Json::String(s) if s == s_old => Json::String(s_new.into()),
        Json::String(s) if s == e_old => Json::String(e_new.into()),
        Json::String(s) => {
            Json::String(s.replace(&format!("radio.{e_old}."), &format!("radio.{e_new}.")))
        }
        Json::Array(a) => Json::Array(
            a.into_iter()
                .map(|v| rename(v, s_old, s_new, e_old, e_new))
                .collect(),
        ),
        Json::Object(m) => Json::Object(
            m.into_iter()
                .map(|(k, v)| (k, rename(v, s_old, s_new, e_old, e_new)))
                .collect(),
        ),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EX: &str = include_str!("../../../examples/thetis-xtouch-one.yaml");

    #[test]
    fn example_becomes_a_template() {
        let t = parse("thetis-xtouch-one", EX).unwrap();
        assert_eq!(t.title, "X-Touch One + Thetis via TCI");
        assert!(t.notes.contains("CChgRel"), "{}", t.notes);
        assert!(!t.notes.contains("cargo"), "{}", t.notes);
        assert!(t.notes.starts_with("1. Put the X-Touch One"), "{}", t.notes);
        assert_eq!(t.device(), Some("xtouch-one"));
    }

    #[test]
    fn applies_to_own_names() {
        let t = parse("x", EX).unwrap();
        let text = "name: t\nsurfaces:\n  my_one: { kind: midi, port: X-Touch One, profile: xtouch-one }\nendpoints:\n  ftx1: { kind: kenwood, address: \"h:1\", dialect: yaesu }\nmappings: []\n";
        let (out, n, k) = t.apply(text, "my_one", "ftx1").unwrap();
        assert_eq!(n, t.profile.mappings.len());
        assert_eq!(k, t.profile.feedback.len());
        assert!(!out.contains("thetis") && !out.contains("xtouch1"), "{out}");
        assert!(out.contains("radio.ftx1.rx1.vfo.a.freq"));
        let p = Profile::from_yaml(&out).unwrap();
        assert_eq!(p.mappings.len(), n);
        // A second time adds nothing.
        let (_, n2, _) = t.apply(&out, "my_one", "ftx1").unwrap();
        assert_eq!(n2, 0);
    }

    #[test]
    fn fits_by_device_or_port() {
        let t = parse("x", EX).unwrap();
        let s: Surface =
            serde_json::from_value(serde_json::json!({"kind":"midi","port":"x-touch one"}))
                .unwrap();
        assert!(t.fits(&s));
        let s: Surface = serde_json::from_value(
            serde_json::json!({"kind":"midi","port":"X-Touch One","profile":"mackie"}),
        )
        .unwrap();
        assert!(!t.fits(&s));
    }
}
