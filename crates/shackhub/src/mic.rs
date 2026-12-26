// SPDX-License-Identifier: GPL-3.0-or-later
//! The microphone of a web page as a radio's transmit audio: over TCI, or
//! through a sound device on this computer (the USB port of a transceiver).
//!
//! A microphone that is on does nothing by itself. It goes on air only while
//! its own page or a controller in the shack holds PTT. Other programs that
//! key the radio (CAT proxy, MQTT, the API) keep the audio they bring. When
//! the page or its sound goes away on air, PTT is released.

use crate::opus::Reader;
use shackhub_core::audio::{TxBuffer, TxRequest};
use shackhub_core::config::{Endpoint, Profile};
use shackhub_core::engine::Effect;
use shackhub_core::state::StateStore;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

/// A page sends sound or a sign of life several times a second. Without any
/// for this long, its microphone is off.
const SILENCE_MS: f64 = 1500.0;
/// How long a radio may still report "not transmitting" after PTT.
const KEYED_GRACE_MS: f64 = 1500.0;

/// So long after PTT the radio must have asked for sound.
const NOT_TAKEN_MS: f64 = 1000.0;
const NOT_TAKEN: &str = "The radio transmits, but takes no sound from ShackHub. Does its software support transmit audio over TCI, and does no other program use it?";

/// Who pressed PTT.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum By {
    /// A page, by its connection.
    Page(u64),
    /// A MIDI controller, Stream Deck and the like.
    Controller,
    /// Anything else, for example another program.
    Other,
}

/// Where a radio takes its transmit audio.
#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Tci,
    /// The name or ID of a sound device.
    Device(String),
}

impl Route {
    pub fn of(profile: &Profile, radio: &str) -> Result<Route, String> {
        let e = profile.endpoints.get(radio);
        match e.filter(|_| profile.is_enabled(radio)) {
            None => Err(format!(
                "There is no radio “{radio}”, or it is switched off"
            )),
            Some(Endpoint::Tci { .. }) => Ok(Route::Tci),
            Some(
                Endpoint::Rigctld {
                    audio_out: Some(d), ..
                }
                | Endpoint::Kenwood {
                    audio_out: Some(d), ..
                }
                | Endpoint::Icom {
                    audio_out: Some(d), ..
                },
            ) => Ok(Route::Device(d.clone())),
            Some(_) => Err(format!(
                "“{radio}” has no sound device for transmit audio yet. Choose one under Devices, with Edit"
            )),
        }
    }
}

/// The sound between a page and a radio.
#[derive(Clone, Default)]
pub struct Line(Arc<Mutex<LineState>>);

#[derive(Default)]
struct LineState {
    live: bool,
    closed: bool,
    sound: TxBuffer,
    reader: Reader,
    /// Whether the radio took anything since PTT.
    taken: bool,
}

impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Line")
    }
}

impl Line {
    /// The next sample; silence unless on air.
    pub fn fill(&self, rate: u32, count: usize, mut put: impl FnMut(f32)) {
        let mut l = self.0.lock().unwrap();
        l.taken = true;
        for _ in 0..count {
            put(if l.live { l.sound.next(rate) } else { 0.0 });
        }
    }

    /// The frame for a TCI radio's request.
    pub fn answer(&self, r: &TxRequest) -> Vec<u8> {
        let mut l = self.0.lock().unwrap();
        l.taken = true;
        if l.live {
            r.answer(&mut l.sound)
        } else {
            r.answer(&mut TxBuffer::default())
        }
    }

    pub fn closed(&self) -> bool {
        self.0.lock().unwrap().closed
    }

    fn live(&self, on: bool) {
        let mut l = self.0.lock().unwrap();
        l.live = on;
        l.taken = false;
        // Nothing said before may go on air.
        l.sound = TxBuffer::default();
        l.reader = Reader::default();
    }

    fn close(&self) {
        self.live(false);
        self.0.lock().unwrap().closed = true;
    }
}

struct Mic {
    client: u64,
    reply: UnboundedSender<String>,
    route: Route,
    line: Line,
    heard: f64,
    /// On air since.
    live: Option<f64>,
    /// Whether the radio transmits, no matter why.
    tx: bool,
    /// Told that the radio takes no sound.
    warned: bool,
}

impl Mic {
    fn tell(&self, radio: &str, on: bool, why: &str) {
        let live = on && self.live.is_some();
        let _ = self.reply.send(status(radio, on, live, why));
    }
}

/// What a page gets to know about its microphone.
fn status(radio: &str, on: bool, live: bool, why: &str) -> String {
    serde_json::json!({ "t": "mic", "radio": radio, "on": on, "live": live, "message": why })
        .to_string()
}

/// The microphones that are on, by radio.
#[derive(Default)]
pub struct Mics(BTreeMap<String, Mic>);

/// Transmit keys to switch off.
pub type Release = Vec<String>;

fn ptt(radio: &str) -> String {
    format!("radio.{radio}.tx.ptt")
}

impl Mics {
    /// Switch a page's microphone on for a radio. The line is where its
    /// sound comes out. Switch it off for another radio before.
    pub fn on(
        &mut self,
        radio: &str,
        client: u64,
        route: Result<Route, String>,
        state: &StateStore,
        reply: UnboundedSender<String>,
        now: f64,
    ) -> Option<(Route, Line)> {
        let route = match route {
            Ok(_) if self.0.contains_key(radio) => {
                Err("Another page's microphone is on for this radio".into())
            }
            r => r,
        };
        let route = match route {
            Ok(r) => r,
            Err(why) => {
                let _ = reply.send(status(radio, false, false, &why));
                return None;
            }
        };
        let m = Mic {
            client,
            reply,
            route: route.clone(),
            line: Line::default(),
            heard: now,
            live: None,
            tx: state.get(&ptt(radio)).is_some_and(|v| v.as_bool()),
            warned: false,
        };
        m.tell(radio, true, "");
        let line = m.line.clone();
        self.0.insert(radio.to_string(), m);
        Some((route, line))
    }

    fn end(&mut self, why: &str, which: impl Fn(&str, &Mic) -> bool) -> Release {
        let mut release = Vec::new();
        self.0.retain(|radio, m| {
            if !which(radio, m) {
                return true;
            }
            m.line.close();
            m.tell(radio, false, why);
            if m.live.is_some() {
                release.push(ptt(radio));
            }
            false
        });
        release
    }

    /// The page switched its microphone off, or is gone.
    pub fn off(&mut self, client: u64, why: &str) -> Release {
        self.end(why, |_, m| m.client == client)
    }

    /// The sound device of a line failed.
    pub fn failed(&mut self, line: &Line, why: &str) -> Release {
        self.end(why, |_, m| Arc::ptr_eq(&m.line.0, &line.0))
    }

    /// All off, for example because the connections start again.
    pub fn all_off(&mut self, why: &str) -> Release {
        self.end(why, |_, _| true)
    }

    /// Sound from a page; an empty packet is a sign of life.
    pub fn sound(&mut self, client: u64, packet: &[u8], now: f64) {
        for m in self.0.values_mut().filter(|m| m.client == client) {
            let l = &mut *m.line.0.lock().unwrap();
            // On air only sound counts: without it the radio would transmit
            // nothing.
            if m.live.is_none() || (l.live && l.reader.read(packet, &mut l.sound)) {
                m.heard = now;
            }
        }
    }

    /// Look at what is about to go to the radios. Returns the lines that go
    /// on air over TCI: the radio has to know before PTT.
    pub fn keying(&mut self, fx: &[Effect], by: By, now: f64) -> Vec<(String, Line)> {
        let mut talk = Vec::new();
        for e in fx {
            let Effect::Set {
                endpoint,
                key,
                value,
            } = e
            else {
                continue;
            };
            let Some(m) = self.0.get_mut(endpoint) else {
                continue;
            };
            if *key != ptt(endpoint) {
                continue;
            }
            let was = std::mem::replace(&mut m.tx, value.as_bool());
            if !value.as_bool() {
                if m.live.take().is_some() {
                    m.line.live(false);
                    m.tell(endpoint, true, "");
                }
                continue;
            }
            let mine = match by {
                By::Page(client) => client == m.client,
                By::Controller => true,
                By::Other => false,
            };
            // Never into a transmission that somebody else started.
            if !mine || was {
                continue;
            }
            m.live = Some(now);
            m.warned = false;
            m.heard = now;
            m.line.live(true);
            m.tell(endpoint, true, "");
            if m.route == Route::Tci {
                talk.push((endpoint.clone(), m.line.clone()));
            }
        }
        talk
    }

    /// Call regularly.
    pub fn tick(&mut self, state: &StateStore, now: f64) -> Release {
        for (radio, m) in &mut self.0 {
            let tx = state.get(&ptt(radio)).is_some_and(|v| v.as_bool());
            match m.live {
                Some(since) if !tx && now - since > KEYED_GRACE_MS => {
                    m.live = None;
                    m.line.live(false);
                    m.tx = false;
                    m.tell(radio, true, "");
                }
                Some(since) => {
                    let taken = m.line.0.lock().unwrap().taken;
                    if !taken && !m.warned && now - since > NOT_TAKEN_MS {
                        m.warned = true;
                        m.tell(radio, true, NOT_TAKEN);
                    }
                }
                None => m.tx = tx,
            }
        }
        self.end("No sound comes from the microphone any more", |_, m| {
            now - m.heard > SILENCE_MS
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shackhub_core::state::Value;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    fn set(radio: &str, on: bool) -> Vec<Effect> {
        vec![Effect::Set {
            endpoint: radio.into(),
            key: ptt(radio),
            value: Value::Bool(on),
        }]
    }

    fn state(on: bool) -> StateStore {
        let mut s = StateStore::default();
        s.set("radio.a.tx.ptt", Value::Bool(on));
        s
    }

    fn sound() -> Vec<u8> {
        let mut p = 48_000u32.to_le_bytes().to_vec();
        p.extend(8000i16.to_le_bytes().repeat(9600));
        p
    }

    /// Page 1 has its microphone on for radio a.
    fn armed(tx: bool) -> (Mics, Line, UnboundedReceiver<String>) {
        let mut m = Mics::default();
        let (reply, got) = unbounded_channel();
        let (_, line) = m
            .on("a", 1, Ok(Route::Tci), &state(tx), reply, 0.0)
            .unwrap();
        (m, line, got)
    }

    fn heard(line: &Line) -> bool {
        let mut any = false;
        line.fill(48_000, 100, |s| any |= s != 0.0);
        any
    }

    #[test]
    fn on_air_only_while_its_own_ptt_is_held() {
        let (mut m, line, mut got) = armed(false);
        assert!(got.try_recv().unwrap().contains(r#""live":false"#));
        m.sound(1, &sound(), 10.0);
        assert!(!heard(&line));
        // Another page, or another program: not this microphone.
        assert!(m.keying(&set("a", true), By::Page(2), 20.0).is_empty());
        m.keying(&set("a", false), By::Page(2), 30.0);
        assert!(m.keying(&set("a", true), By::Other, 40.0).is_empty());
        // Nor into the transmission of that program.
        assert!(m.keying(&set("a", true), By::Page(1), 45.0).is_empty());
        m.keying(&set("a", false), By::Other, 50.0);
        assert!(got.try_recv().is_err());
        for by in [By::Page(1), By::Controller] {
            assert_eq!(m.keying(&set("a", true), by, 60.0).len(), 1);
            assert!(got.try_recv().unwrap().contains(r#""live":true"#));
            // What was said before PTT stays private.
            assert!(!heard(&line));
            m.sound(1, &sound(), 70.0);
            assert!(heard(&line));
            m.keying(&set("a", false), by, 80.0);
            assert!(!heard(&line));
            assert!(got.try_recv().unwrap().contains(r#""live":false"#));
        }
    }

    #[test]
    fn a_lost_microphone_releases_ptt() {
        // The page is gone.
        let (mut m, line, _got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        assert!(m.off(2, "").is_empty());
        assert_eq!(m.off(1, ""), ["radio.a.tx.ptt"]);
        assert!(line.closed());
        // Only signs of life, but no sound.
        let (mut m, _line, _got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        m.sound(1, &sound(), 1000.0);
        assert!(m.tick(&state(true), 2400.0).is_empty());
        m.sound(1, &[], 2450.0);
        assert_eq!(m.tick(&state(true), 2600.0), ["radio.a.tx.ptt"]);
        // Not on air: it is switched off, but nothing is released.
        let (mut m, line, mut got) = armed(true);
        m.sound(1, &[], 1000.0);
        assert!(m.tick(&state(true), 2000.0).is_empty() && !line.closed());
        assert!(m.tick(&state(true), 3000.0).is_empty() && line.closed());
        got.try_recv().unwrap();
        assert!(got.try_recv().unwrap().contains("No sound"));
    }

    #[test]
    fn ends_with_the_transmission() {
        let (mut m, line, _got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        // A slow radio still reports the old state.
        m.sound(1, &sound(), 1000.0);
        m.tick(&state(false), 1000.0);
        assert!(heard(&line));
        // It stopped by itself.
        m.sound(1, &sound(), 1600.0);
        assert!(m.tick(&state(false), 1600.0).is_empty());
        assert!(!heard(&line) && !line.closed());
        // Then another program transmits.
        m.tick(&state(true), 1700.0);
        assert!(m.keying(&set("a", true), By::Page(1), 1800.0).is_empty());
    }

    #[test]
    fn tells_when_the_radio_takes_no_sound() {
        let (mut m, line, mut got) = armed(false);
        m.keying(&set("a", true), By::Page(1), 0.0);
        m.sound(1, &sound(), 900.0);
        m.tick(&state(true), 900.0);
        got.try_recv().unwrap();
        got.try_recv().unwrap();
        assert!(got.try_recv().is_err());
        m.tick(&state(true), 1100.0);
        m.tick(&state(true), 1200.0);
        assert!(got.try_recv().unwrap().contains("takes no sound"));
        assert!(got.try_recv().is_err());
        m.keying(&set("a", false), By::Page(1), 1300.0);
        m.keying(&set("a", true), By::Page(1), 1400.0);
        heard(&line);
        got.try_recv().unwrap();
        got.try_recv().unwrap();
        m.sound(1, &sound(), 2500.0);
        m.tick(&state(true), 2500.0);
        assert!(got.try_recv().is_err());
    }

    #[test]
    fn one_microphone_for_each_radio() {
        let (mut m, _line, _got) = armed(false);
        let (reply, mut got) = unbounded_channel();
        let r = m.on("a", 2, Ok(Route::Tci), &state(false), reply, 0.0);
        assert!(r.is_none());
        assert!(got.try_recv().unwrap().contains("Another page"));
    }
}
