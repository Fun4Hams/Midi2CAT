// SPDX-License-Identifier: GPL-3.0-or-later
//! Helpers shared by the endpoint clients.

use crate::runtime::{EndpointCmd, Event};
use midi2cat_core::state::Value;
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
