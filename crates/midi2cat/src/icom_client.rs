// SPDX-License-Identifier: GPL-3.0-or-later
//! Icom CI-V over a serial port or a TCP bridge.
//!
//! CI-V is a shared half-duplex bus: one frame at a time, and the next only
//! after the radio answered (or a short wait). A newer set of the same kind
//! replaces a waiting one, so a fast jog wheel ends on the right frequency
//! without the queue growing.

use crate::endpoint_util::{drain, Reporter};
use crate::runtime::{EndpointCmd, Event};
use midi2cat_core::config::{civ_address, SerialPort};
use midi2cat_core::icom::{self, IcomCodec};
use midi2cat_core::state::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// How long to wait for the radio's answer before sending the next frame.
const REPLY_WAIT: Duration = Duration::from_millis(300);

pub struct IcomSettings {
    pub address: Option<String>,
    pub serial: Option<SerialPort>,
    pub civ_address: String,
    pub controller: String,
    pub max_power_w: f64,
    pub poll_ms: u64,
}

pub fn codec(s: &IcomSettings) -> IcomCodec {
    IcomCodec::new(
        civ_address(&s.civ_address).unwrap_or(0x94),
        civ_address(&s.controller).unwrap_or(0xE0),
        s.max_power_w,
    )
}

pub async fn run(
    name: String,
    s: IcomSettings,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let codec = codec(&s);
    let mut backoff = Duration::from_millis(500);
    loop {
        let (stream, label) = match crate::kenwood_client::open(&s.address, &s.serial).await {
            Ok(x) => x,
            Err(e) => {
                rep.log(format!(
                    "cannot open CI-V connection: {e}{}",
                    crate::probe::hint(&e)
                ));
                drain(None, &mut cmds);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(5));
                continue;
            }
        };
        backoff = Duration::from_millis(500);
        rep.log(format!(
            "connected to {label} (CI-V address {:02X})",
            codec.radio
        ));
        if let Err(e) = session(stream, &codec, &rep, s.poll_ms, &mut cmds).await {
            rep.log(format!("disconnected: {e}"));
        }
        tokio::time::sleep(backoff).await;
    }
}

async fn session(
    stream: Box<dyn crate::kenwood_client::Stream>,
    codec: &IcomCodec,
    rep: &Reporter,
    poll_ms: u64,
    cmds: &mut UnboundedReceiver<EndpointCmd>,
) -> std::io::Result<()> {
    let (mut rd, mut wr) = tokio::io::split(stream);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    let mut queue = Outbox::default();
    let mut awaiting: Option<tokio::time::Instant> = None;
    let mut next_poll = tokio::time::Instant::now();
    let mut cycle: u64 = 0;
    let mut ptt = false;
    let mut last_activity = Instant::now() - Duration::from_secs(60);
    let mut silent_since = Instant::now();
    // The plain mode and the data switch arrive apart; rx1.mode needs both.
    let mut mode: Option<String> = None;
    let mut data = false;
    loop {
        let send_at = awaiting.unwrap_or_else(tokio::time::Instant::now);
        tokio::select! {
            n = rd.read(&mut chunk) => {
                let n = n?;
                if n == 0 {
                    return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "connection closed"));
                }
                buf.extend_from_slice(&chunk[..n]);
                while let Some(f) = icom::take_frame(&mut buf) {
                    if f.from != codec.controller {
                        rep.traffic(format!("<- {:02X} {}", f.from, icom::hex(&f.body)));
                    }
                    if codec.is_reply(&f) {
                        awaiting = None;
                        silent_since = Instant::now();
                    }
                    if f.body == [icom::NG] {
                        rep.traffic("<- NG (the radio refused the last command)");
                    }
                    for (suffix, value) in codec.decode(&f) {
                        match (suffix.as_str(), &value) {
                            ("icom.mode", Value::Text(m)) => {
                                mode = Some(m.clone());
                                rep.state("rx1.mode", Value::Text(icom::canonical_mode(m, data)));
                            }
                            ("icom.data", Value::Bool(d)) => {
                                data = *d;
                                if let Some(m) = &mode {
                                    rep.state("rx1.mode", Value::Text(icom::canonical_mode(m, data)));
                                }
                            }
                            ("tx.ptt", Value::Bool(p)) => {
                                ptt = *p;
                                rep.state(&suffix, value);
                            }
                            _ => rep.state(&suffix, value),
                        }
                    }
                }
            }
            c = cmds.recv() => {
                let Some(c) = c else { return Ok(()) };
                let batch = drain(Some(c), cmds);
                last_activity = Instant::now();
                for (key, value) in &batch.sets {
                    if let Some(s) = rep.suffix(key) {
                        queue.push_sets(codec.encode(s, value));
                    }
                }
                for raw in batch.raws {
                    match icom::parse_hex(&raw) {
                        Some(body) => queue.push_sets(vec![codec.frame(&body)]),
                        None => rep.log(format!(
                            "raw CI-V command '{raw}' is not hex (e.g. \"14 01 01 28\")"
                        )),
                    }
                }
            }
            _ = tokio::time::sleep_until(next_poll) => {
                if !queue.has_queries() {
                    let mut polls = codec.polls(true);
                    if cycle.is_multiple_of(4) {
                        polls.extend(codec.polls(false));
                    }
                    if ptt {
                        polls.extend(codec.tx_polls());
                    }
                    queue.push_queries(polls);
                    cycle += 1;
                }
                if silent_since.elapsed() > Duration::from_secs(10) {
                    rep.log(format!(
                        "no answer from CI-V address {:02X} for 10 s: check the address, the baud rate and that CI-V USB echo/transceive settings match",
                        codec.radio
                    ));
                    silent_since = Instant::now();
                }
                let active = ptt || last_activity.elapsed() < Duration::from_secs(3);
                let wait = if active { (poll_ms / 3).max(100) } else { poll_ms };
                next_poll = tokio::time::Instant::now() + Duration::from_millis(wait);
            }
            _ = tokio::time::sleep_until(send_at), if !queue.is_empty() => {
                let Some(frame) = queue.pop() else { continue };
                rep.traffic(format!("-> {}", icom::hex(&frame[4..frame.len() - 1])));
                wr.write_all(&frame).await?;
                awaiting = Some(tokio::time::Instant::now() + REPLY_WAIT);
            }
        }
    }
}

/// Frames waiting for the bus. Sets go first; a newer set with the same
/// command and sub-command replaces a waiting one.
#[derive(Default)]
struct Outbox {
    items: VecDeque<(Vec<u8>, bool)>,
}

/// Command and sub-command of a frame (`05` for frequency, `14 01` for AF).
fn kind(frame: &[u8]) -> &[u8] {
    let body = &frame[4..frame.len().saturating_sub(1)];
    match body.first() {
        Some(0x14 | 0x15 | 0x16 | 0x1A | 0x1C) => &body[..body.len().min(2)],
        _ => &body[..body.len().min(1)],
    }
}

impl Outbox {
    fn push_sets(&mut self, frames: Vec<Vec<u8>>) {
        for f in frames {
            // A PTT change keeps its order; everything else coalesces.
            let is_ptt = kind(&f) == [0x1C, 0x00];
            if !is_ptt {
                if let Some(slot) = self
                    .items
                    .iter_mut()
                    .find(|(g, q)| !q && kind(g) == kind(&f))
                {
                    slot.0 = f;
                    continue;
                }
            }
            self.items.push_back((f, false));
        }
    }
    fn push_queries(&mut self, frames: Vec<Vec<u8>>) {
        for f in frames {
            if !self.items.iter().any(|(g, _)| *g == f) {
                self.items.push_back((f, true));
            }
        }
    }
    fn pop(&mut self) -> Option<Vec<u8>> {
        let i = self.items.iter().position(|(_, q)| !q).unwrap_or(0);
        self.items.remove(i).map(|(f, _)| f)
    }
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    fn has_queries(&self) -> bool {
        self.items.iter().any(|(_, q)| *q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_frequency_wins_and_ptt_keeps_order() {
        let c = IcomCodec::new(0x94, 0xE0, 100.0);
        let mut o = Outbox::default();
        o.push_queries(c.polls(true));
        o.push_sets(c.encode("rx1.vfo.a.freq", &Value::Number(7_000_000.0)));
        o.push_sets(c.encode("tx.ptt", &Value::Bool(true)));
        o.push_sets(c.encode("rx1.vfo.a.freq", &Value::Number(7_001_000.0)));
        o.push_sets(c.encode("tx.ptt", &Value::Bool(false)));
        let out: Vec<Vec<u8>> = std::iter::from_fn(|| o.pop()).collect();
        assert_eq!(
            out[0],
            c.encode("rx1.vfo.a.freq", &Value::Number(7_001_000.0))[0]
        );
        assert_eq!(out[1], c.frame(&[0x1C, 0x00, 0x01]));
        assert_eq!(out[2], c.frame(&[0x1C, 0x00, 0x00]));
        assert_eq!(out.len(), 3 + c.polls(true).len());
    }
}
