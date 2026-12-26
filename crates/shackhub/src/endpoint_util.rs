// SPDX-License-Identifier: GPL-3.0-or-later
//! Helpers shared by the endpoint clients.

use crate::runtime::{EndpointCmd, Event};
use shackhub_core::state::Value;
use std::collections::HashMap;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// Commands after coalescing: newest value per key (in order of first
/// appearance), then raw commands in order.
#[derive(Debug, Default)]
pub struct Batch {
    pub sets: Vec<(String, Value)>,
    pub raws: Vec<String>,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty() && self.raws.is_empty()
    }
}

pub fn coalesce(cmds: impl IntoIterator<Item = EndpointCmd>) -> Batch {
    let mut order: Vec<String> = Vec::new();
    let mut latest: HashMap<String, Value> = HashMap::new();
    let mut raws = Vec::new();
    for c in cmds {
        match c {
            EndpointCmd::Set { key, value } => {
                if !latest.contains_key(&key) {
                    order.push(key.clone());
                }
                latest.insert(key, value);
            }
            EndpointCmd::Raw(r) => raws.push(r),
            // Not used by the radio endpoints.
            EndpointCmd::Publish { .. }
            | EndpointCmd::Http { .. }
            | EndpointCmd::Observe { .. }
            | EndpointCmd::Wavelog(_)
            | EndpointCmd::Spot(_)
            | EndpointCmd::Talk(_) => {}
        }
    }
    let sets = order
        .into_iter()
        .map(|k| {
            let v = latest.remove(&k).expect("key present");
            (k, v)
        })
        .collect();
    Batch { sets, raws }
}

/// Take everything that is queued right now.
pub fn drain(first: Option<EndpointCmd>, rx: &mut UnboundedReceiver<EndpointCmd>) -> Batch {
    let mut all: Vec<EndpointCmd> = first.into_iter().collect();
    while let Ok(c) = rx.try_recv() {
        all.push(c);
    }
    coalesce(all)
}

/// Make HTTPS work for reqwest clients (Wavelog). ring builds on every
/// platform without extra tools; post-quantum key exchange is not needed
/// here. Safe to call more than once.
pub fn ensure_tls() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Stops a helper task when the endpoint task that started it ends
/// (a profile reload aborts the endpoint task, not what it spawned).
pub struct AbortOnDrop(pub tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Sends events tagged with the endpoint name.
#[derive(Clone)]
pub struct Reporter {
    pub name: String,
    pub prefix: String,
    pub events: UnboundedSender<Event>,
}

impl Reporter {
    pub fn new(name: &str, prefix: &str, events: UnboundedSender<Event>) -> Self {
        Self {
            name: name.to_string(),
            prefix: format!("{prefix}.{name}."),
            events,
        }
    }
    pub fn log(&self, s: impl AsRef<str>) {
        let _ = self
            .events
            .send(Event::Log(format!("[{}] {}", self.name, s.as_ref())));
    }
    pub fn traffic(&self, s: impl AsRef<str>) {
        let _ = self
            .events
            .send(Event::Traffic(format!("[{}] {}", self.name, s.as_ref())));
    }
    /// `suffix` is the key without `<prefix>.<endpoint>.`.
    pub fn state(&self, suffix: &str, value: Value) {
        let _ = self.events.send(Event::State {
            key: format!("{}{suffix}", self.prefix),
            value,
        });
    }
    pub fn suffix<'a>(&self, key: &'a str) -> Option<&'a str> {
        key.strip_prefix(&self.prefix)
    }
}

/// Turns a text payload (MQTT message, HTTP body) into state values.
/// JSON objects are flattened: `{"a":{"b":1}}` gives `.a.b = 1`.
/// Returns (key suffix to append, value); the suffix is empty for scalars.
pub fn parse_payload(text: &str) -> Vec<(String, Value)> {
    let t = text.trim();
    if t.starts_with('{') || t.starts_with('[') {
        if let Ok(j) = serde_json::from_str::<serde_json::Value>(t) {
            let mut out = Vec::new();
            flatten_json("", &j, &mut out);
            return out;
        }
    }
    vec![(String::new(), scalar(t))]
}

pub fn json_to_value(j: &serde_json::Value) -> Option<Value> {
    match j {
        serde_json::Value::Bool(b) => Some(Value::Bool(*b)),
        serde_json::Value::Number(n) => n.as_f64().map(Value::Number),
        serde_json::Value::String(s) => Some(scalar(s)),
        _ => None,
    }
}

fn flatten_json(prefix: &str, j: &serde_json::Value, out: &mut Vec<(String, Value)>) {
    match j {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                flatten_json(&format!("{prefix}.{k}"), v, out);
            }
        }
        serde_json::Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                flatten_json(&format!("{prefix}.{i}"), v, out);
            }
        }
        other => {
            if let Some(v) = json_to_value(other) {
                out.push((prefix.to_string(), v));
            }
        }
    }
}

fn scalar(t: &str) -> Value {
    if let Ok(n) = t.parse::<f64>() {
        return Value::Number(n);
    }
    match t.to_ascii_lowercase().as_str() {
        "true" | "on" => Value::Bool(true),
        "false" | "off" => Value::Bool(false),
        _ => Value::Text(t.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads() {
        assert_eq!(
            parse_payload("42.5"),
            vec![(String::new(), Value::Number(42.5))]
        );
        assert_eq!(
            parse_payload("ON"),
            vec![(String::new(), Value::Bool(true))]
        );
        assert_eq!(
            parse_payload(r#"{"POWER":"OFF","ENERGY":{"Power":12}}"#),
            // Fields in the order of the document.
            vec![
                (".POWER".into(), Value::Bool(false)),
                (".ENERGY.Power".into(), Value::Number(12.0))
            ]
        );
    }
}
