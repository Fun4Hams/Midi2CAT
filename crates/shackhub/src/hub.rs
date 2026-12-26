// SPDX-License-Identifier: GPL-3.0-or-later
//! Live events for the web UI: MIDI, state changes, logs, protocol traffic
//! and the connection status of surfaces and endpoints. Events are JSON
//! objects with a `t` field, sent over a broadcast channel to every
//! WebSocket client. Nothing is serialised while no client listens.

use serde::Serialize;
use serde_json::json;
use shackhub_core::dxcluster::Spot;
use shackhub_core::midi::MidiMessage;
use shackhub_core::state::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    /// `surface` or `endpoint`.
    pub kind: &'static str,
    pub up: bool,
    pub detail: String,
    /// When this status was reported (Unix time, ms).
    pub since: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub type Panels = BTreeMap<String, BTreeMap<String, serde_json::Value>>;

#[derive(Clone)]
pub struct Hub {
    tx: broadcast::Sender<Arc<str>>,
    /// Where radios are tuned to, for the spectrum: key and Hz.
    tuned: broadcast::Sender<(String, f64)>,
    status: Arc<Mutex<BTreeMap<String, Status>>>,
    /// The last messages, for clients that connect later.
    /// Recent log lines with the time they were logged (ms since the epoch).
    recent: Arc<Mutex<std::collections::VecDeque<(u64, String)>>>,
    /// What every web panel control shows now: panel → control → values.
    panels: Arc<Mutex<Panels>>,
    /// Spots from DX clusters, the latest last: one per cluster, call and
    /// band.
    spots: Arc<Mutex<Vec<(String, Spot)>>>,
}

/// A page gets no more spots than this.
const MAX_SPOTS: usize = 2000;

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(4096);
        Self {
            tx,
            tuned: broadcast::channel(256).0,
            status: Arc::default(),
            recent: Arc::default(),
            panels: Arc::default(),
            spots: Arc::default(),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<str>> {
        self.tx.subscribe()
    }

    /// The `dds` and `vfo.a.freq` keys as they change.
    pub fn tuned(&self) -> broadcast::Sender<(String, f64)> {
        self.tuned.clone()
    }

    pub fn listening(&self) -> bool {
        self.tx.receiver_count() > 0
    }

    fn send(&self, v: serde_json::Value) {
        let _ = self.tx.send(v.to_string().into());
    }

    pub fn midi(&self, surface: &str, dir: &str, bytes: &[u8]) {
        if !self.listening() {
            return;
        }
        if let Some(msg) = MidiMessage::parse(bytes) {
            self.midi_msg(surface, dir, &msg);
        }
    }

    pub fn midi_msg(&self, surface: &str, dir: &str, msg: &MidiMessage) {
        if !self.listening() {
            return;
        }
        self.send(json!({
            "t": "midi", "dir": dir, "surface": surface,
            "text": msg.to_string(), "msg": midi_json(msg),
        }));
    }

    pub fn state(&self, key: &str, value: &Value) {
        if let (Value::Number(hz), true) =
            (value, key.ends_with(".dds") || key.ends_with(".vfo.a.freq"))
        {
            let _ = self.tuned.send((key.to_string(), *hz));
        }
        if self.listening() {
            self.send(json!({ "t": "state", "key": key, "value": value }));
        }
    }

    pub fn log(&self, text: &str) {
        self.update_status_from_log(text);
        let at = now_ms();
        {
            let mut r = self.recent.lock().unwrap();
            if r.len() >= 100 {
                r.pop_front();
            }
            r.push_back((at, text.to_string()));
        }
        if self.listening() {
            self.send(json!({ "t": "log", "text": text, "at": at }));
        }
    }

    /// A web panel control shows something new.
    pub fn panel(&self, panel: &str, control: &str, show: serde_json::Value) {
        // Sent while locked, so a page that connects now gets the snapshot
        // and the changes after it in the right order.
        let mut all = self.panels.lock().unwrap();
        if self.listening() {
            self.send(json!({ "t": "panel", "panel": panel, "control": control, "show": show }));
        }
        all.entry(panel.to_string())
            .or_default()
            .insert(control.to_string(), show);
    }

    pub fn panels(&self) -> Panels {
        self.panels.lock().unwrap().clone()
    }

    /// Forget what the panels show (after a profile load).
    pub fn clear_panels(&self) {
        self.panels.lock().unwrap().clear();
    }

    /// A DX cluster has new spots.
    pub fn spots(&self, cluster: &str, new: Vec<Spot>) {
        // Locked while sending for the same reason as in `panel`.
        let mut all = self.spots.lock().unwrap();
        if self.listening() {
            let list: Vec<_> = new.iter().map(|s| spot_json(cluster, s)).collect();
            self.send(json!({ "t": "spots", "spots": list }));
        }
        for s in new {
            all.retain(|(c, o)| c != cluster || o.call != s.call || o.band() != s.band());
            all.push((cluster.to_string(), s));
        }
        let over = all.len().saturating_sub(MAX_SPOTS);
        all.drain(..over);
    }

    pub fn spots_snapshot(&self) -> Vec<serde_json::Value> {
        let all = self.spots.lock().unwrap();
        all.iter().map(|(c, s)| spot_json(c, s)).collect()
    }

    /// Forget the spots of clusters that are no longer there.
    pub fn keep_spots(&self, keep: impl Fn(&str) -> bool) {
        self.spots.lock().unwrap().retain(|(c, _)| keep(c));
    }

    pub fn traffic(&self, text: &str) {
        if self.listening() {
            self.send(json!({ "t": "traffic", "text": text }));
        }
    }

    pub fn profile_changed(&self, ok: bool, message: &str) {
        self.send(json!({ "t": "profile", "ok": ok, "message": message }));
    }

    /// Recent log lines as `{at, text}`, oldest first.
    pub fn recent_logs(&self) -> Vec<serde_json::Value> {
        self.recent
            .lock()
            .unwrap()
            .iter()
            .map(|(at, text)| json!({ "at": at, "text": text }))
            .collect()
    }

    pub fn status_snapshot(&self) -> BTreeMap<String, Status> {
        self.status.lock().unwrap().clone()
    }

    pub fn set_status(&self, name: &str, kind: &'static str, up: bool, detail: &str) {
        let st = Status {
            kind,
            up,
            detail: detail.to_string(),
            since: now_ms(),
        };
        self.status
            .lock()
            .unwrap()
            .insert(name.to_string(), st.clone());
        self.send(json!({ "t": "status", "name": name, "status": st }));
    }

    /// Drop the status of components that are no longer there.
    pub fn keep_status(&self, keep: impl Fn(&str) -> bool) {
        self.status.lock().unwrap().retain(|n, _| keep(n));
    }

    /// Start a new set of components (after a profile load).
    pub fn reset_status(&self, entries: impl IntoIterator<Item = (String, &'static str)>) {
        let mut s = self.status.lock().unwrap();
        s.clear();
        for (name, kind) in entries {
            s.insert(
                name,
                Status {
                    kind,
                    up: false,
                    detail: "starting".into(),
                    since: now_ms(),
                },
            );
        }
    }

    /// The clients report connections in their log lines:
    /// `surface NAME: connected …` and `[NAME] connected …`.
    fn update_status_from_log(&self, text: &str) {
        let parsed = if let Some(rest) = text.strip_prefix("surface ") {
            rest.split_once(": ").map(|(n, m)| (n, "surface", m))
        } else if let Some(rest) = text.strip_prefix('[') {
            rest.split_once("] ").map(|(n, m)| (n, "endpoint", m))
        } else {
            None
        };
        let Some((name, kind, msg)) = parsed else {
            return;
        };
        if !self.status.lock().unwrap().contains_key(name) {
            return;
        }
        let lower = msg.to_lowercase();
        let up = if lower.starts_with("connected")
            || lower.starts_with("listening")
            || lower.starts_with("ready")
        {
            true
        } else if lower.starts_with("disconnected")
            || lower.starts_with("waiting")
            || lower.contains(" lost")
            || lower.contains("cannot")
            || lower.contains("failed")
            || lower.contains("error")
        {
            false
        } else {
            return;
        };
        self.set_status(name, kind, up, msg);
    }
}

/// The age instead of the time, as a page's clock may be wrong.
fn spot_json(cluster: &str, s: &Spot) -> serde_json::Value {
    json!({
        "cluster": cluster, "call": s.call, "hz": s.hz, "band": s.band(),
        "by": s.spotter, "text": s.comment,
        "age": (now_ms() / 1000).saturating_sub(s.at),
    })
}

pub fn midi_json(m: &MidiMessage) -> serde_json::Value {
    match m {
        MidiMessage::NoteOn {
            channel,
            note,
            velocity,
        } => json!({"kind": "note_on", "channel": channel, "note": note, "value": velocity}),
        MidiMessage::NoteOff {
            channel,
            note,
            velocity,
        } => json!({"kind": "note_off", "channel": channel, "note": note, "value": velocity}),
        MidiMessage::ControlChange { channel, cc, value } => {
            json!({"kind": "cc", "channel": channel, "cc": cc, "value": value})
        }
        MidiMessage::ProgramChange { channel, program } => {
            json!({"kind": "program", "channel": channel, "program": program})
        }
        MidiMessage::PitchBend { channel, value } => {
            json!({"kind": "pitch_bend", "channel": channel, "value": value})
        }
        MidiMessage::PolyPressure {
            channel,
            note,
            value,
        } => json!({"kind": "poly_pressure", "channel": channel, "note": note, "value": value}),
        MidiMessage::ChannelPressure { channel, value } => {
            json!({"kind": "channel_pressure", "channel": channel, "value": value})
        }
        MidiMessage::SysEx(b) => json!({"kind": "sysex", "len": b.len()}),
        MidiMessage::Other(b) => json!({"kind": "other", "len": b.len()}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_spot_replaces_the_old_one_on_the_band() {
        let hub = Hub::new();
        let spot = |call: &str, hz| Spot {
            call: call.into(),
            hz,
            spotter: "W3LPL".into(),
            comment: String::new(),
            at: 0,
            live: true,
        };
        hub.spots("a", vec![spot("K1ABC", 14e6), spot("K1ABC", 7e6)]);
        hub.spots("a", vec![spot("K1ABC", 14.02e6)]);
        hub.spots("b", vec![spot("K1ABC", 14.02e6)]);
        let hz = |h: &Hub| -> Vec<f64> {
            let all = h.spots_snapshot();
            all.iter().map(|s| s["hz"].as_f64().unwrap()).collect()
        };
        assert_eq!(hz(&hub), [7e6, 14.02e6, 14.02e6]);
        hub.keep_spots(|c| c == "b");
        assert_eq!(hz(&hub), [14.02e6]);
        let many = (0..3000).map(|i| spot(&format!("K{i}AB"), 7e6)).collect();
        hub.spots("a", many);
        assert_eq!(hub.spots_snapshot().len(), MAX_SPOTS);
    }

    #[test]
    fn status_from_logs() {
        let hub = Hub::new();
        hub.reset_status([
            ("xtouch".to_string(), "surface"),
            ("thetis".to_string(), "endpoint"),
        ]);
        hub.log("[thetis] connected to ws://1.2.3.4:50001");
        hub.log("surface xtouch: waiting for MIDI port 'X-Touch'");
        let s = hub.status_snapshot();
        assert!(s["thetis"].up);
        assert!(!s["xtouch"].up);
        hub.log("surface xtouch: connected (1.2.3.4:10111)");
        hub.log("[thetis] disconnected");
        let s = hub.status_snapshot();
        assert!(s["xtouch"].up);
        assert!(!s["thetis"].up);
        // Unknown names are ignored.
        hub.log("[other] connected");
        assert!(!hub.status_snapshot().contains_key("other"));
    }
}
