// SPDX-License-Identifier: GPL-3.0-or-later
//! Kenwood-style / Thetis ZZ CAT over TCP or a serial port.

use crate::endpoint_util::{drain, Reporter};
use crate::runtime::{EndpointCmd, Event};
use midi2cat_core::commands::CommandSpec;
use midi2cat_core::config::{KenwoodDialect, SerialPort};
use midi2cat_core::kenwood::KenwoodCodec;
use midi2cat_core::state::Value;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub(crate) async fn open(
    address: &Option<String>,
    serial: &Option<SerialPort>,
) -> std::io::Result<(Box<dyn Stream>, String)> {
    if let Some(a) = address {
        let s = tokio::net::TcpStream::connect(a).await?;
        let _ = s.set_nodelay(true);
        return Ok((Box::new(s), a.clone()));
    }
    if let Some(sp) = serial {
        use tokio_serial::SerialPortBuilderExt;
        let s = tokio_serial::new(&sp.port, sp.baud)
            .open_native_async()
            .map_err(std::io::Error::other)?;
        return Ok((Box::new(s), format!("{} @ {} baud", sp.port, sp.baud)));
    }
    Err(std::io::Error::other(
        "kenwood endpoint needs `address` or `serial`",
    ))
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    name: String,
    address: Option<String>,
    serial: Option<SerialPort>,
    dialect: KenwoodDialect,
    poll_ms: u64,
    commands: Vec<CommandSpec>,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let codec = KenwoodCodec::with_commands(dialect, &commands)
        .unwrap_or_else(|_| KenwoodCodec::new(dialect));
    let mut backoff = Duration::from_millis(500);
    loop {
        let (stream, label) = match open(&address, &serial).await {
            Ok(s) => s,
            Err(e) => {
                rep.log(format!(
                    "cannot open CAT connection: {e}{}",
                    crate::probe::hint(&e)
                ));
                drain(None, &mut cmds);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(5));
                continue;
            }
        };
        backoff = Duration::from_millis(500);
        rep.log(format!("connected to {label}"));
        if let Err(e) = session(stream, &codec, &rep, poll_ms, &mut cmds).await {
            rep.log(format!("disconnected: {e}"));
        }
        tokio::time::sleep(backoff).await;
    }
}

async fn session(
    stream: Box<dyn Stream>,
    codec: &KenwoodCodec,
    rep: &Reporter,
    poll_ms: u64,
    cmds: &mut UnboundedReceiver<EndpointCmd>,
) -> std::io::Result<()> {
    let (mut rd, mut wr) = tokio::io::split(stream);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    let mut ptt = false;
    let mut last_activity = Instant::now() - Duration::from_secs(60);
    let mut cycle: u64 = 0;
    let send = |line: String| {
        rep.traffic(format!("-> {line}"));
        line
    };
    let gap = Duration::from_millis(codec.pacing_ms());
    // Paced radios (Yaesu) get one command at a time, and after a query the
    // next command waits for an answer (or REPLY_WAIT). Some network bridges
    // hold a small input buffer and close the connection when it overflows.
    let paced = !gap.is_zero();
    let mut queue = Outbox::default();
    let mut awaiting: Option<tokio::time::Instant> = None;
    let mut next_send = tokio::time::Instant::now();
    let init: Vec<String> = codec.init().into_iter().map(send).collect();
    if paced {
        queue.extend(init, false);
    } else {
        wr.write_all(init.concat().as_bytes()).await?;
    }
    let mut next_poll = tokio::time::Instant::now();
    loop {
        tokio::select! {
            n = rd.read(&mut chunk) => {
                let n = n?;
                if n == 0 {
                    return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "connection closed"));
                }
                buf.extend_from_slice(&chunk[..n]);
                while let Some(pos) = buf.iter().position(|&b| b == b';') {
                    let msg: Vec<u8> = buf.drain(..=pos).collect();
                    let msg = String::from_utf8_lossy(&msg[..msg.len() - 1]).trim().to_string();
                    rep.traffic(format!("<- {msg};"));
                    awaiting = None;
                    for (suffix, value) in codec.decode(&msg) {
                        if let ("tx.ptt", Value::Bool(p)) = (suffix.as_str(), &value) {
                            ptt = *p;
                        }
                        rep.state(&suffix, value);
                    }
                }
            }
            c = cmds.recv() => {
                let Some(c) = c else { return Ok(()) };
                let batch = drain(Some(c), cmds);
                last_activity = Instant::now();
                let mut out = Vec::new();
                for (key, value) in &batch.sets {
                    if let Some(line) = rep.suffix(key).and_then(|s| codec.encode(s, value)) {
                        out.push(send(line));
                    }
                }
                for raw in batch.raws {
                    out.push(send(if raw.ends_with(';') { raw } else { format!("{raw};") }));
                }
                if paced {
                    queue.extend(out, false);
                } else {
                    wr.write_all(out.concat().as_bytes()).await?;
                }
            }
            _ = tokio::time::sleep_until(next_poll) => {
                if paced && queue.has_queries() {
                    // The last round is still going out: don't pile up.
                    next_poll = tokio::time::Instant::now() + Duration::from_millis(poll_ms);
                    continue;
                }
                let mut out = codec.polls(true);
                if cycle.is_multiple_of(4) {
                    out.extend(codec.polls(false));
                }
                rep.traffic(format!("-> {}", out.concat()));
                if paced {
                    queue.extend(out, true);
                } else {
                    wr.write_all(out.concat().as_bytes()).await?;
                }
                cycle += 1;
                let active = codec.fast_poll_when_active()
                    && (ptt || last_activity.elapsed() < Duration::from_secs(3));
                let wait = if active { (poll_ms / 5).max(50) } else { poll_ms };
                next_poll = tokio::time::Instant::now() + Duration::from_millis(wait);
            }
            _ = tokio::time::sleep_until(pump_at(awaiting, next_send)), if paced && !queue.is_empty() => {
                let Some((line, query)) = queue.pop() else { continue };
                wr.write_all(line.as_bytes()).await?;
                let now = tokio::time::Instant::now();
                // A set gets no answer, so give the radio time to take it.
                next_send = now + if query { gap } else { gap.max(SET_GAP) };
                awaiting = query.then_some(now + REPLY_WAIT);
            }
        }
    }
}

/// How long to wait for the answer to a query before sending the next command.
const REPLY_WAIT: Duration = Duration::from_millis(400);
/// Time after a set before the next command; a newer set of the same kind
/// replaces a waiting one, so fast turning still ends on the right value.
const SET_GAP: Duration = Duration::from_millis(120);

fn pump_at(
    awaiting: Option<tokio::time::Instant>,
    next_send: tokio::time::Instant,
) -> tokio::time::Instant {
    awaiting.map_or(next_send, |a| a.max(next_send))
}

/// Commands waiting to go out to a paced radio. A newer set replaces a queued
/// one of the same kind (e.g. frequency while the jog wheel turns), so the
/// queue never grows while the radio is slow.
#[derive(Default)]
struct Outbox {
    items: std::collections::VecDeque<(String, bool)>,
}

impl Outbox {
    fn extend(&mut self, lines: Vec<String>, queries: bool) {
        for line in lines {
            if !queries && line.len() >= 6 {
                let key = &line[..3];
                if let Some(slot) = self
                    .items
                    .iter_mut()
                    .find(|(l, q)| !q && l.len() >= 6 && &l[..3] == key)
                {
                    slot.0 = line;
                    continue;
                }
            }
            if queries && self.items.iter().any(|(l, _)| *l == line) {
                continue;
            }
            self.items.push_back((line, queries));
        }
    }
    /// Sets (what the user just did) go ahead of queued polls.
    fn pop(&mut self) -> Option<(String, bool)> {
        match self.items.iter().position(|(_, q)| !q) {
            Some(i) => self.items.remove(i),
            None => self.items.pop_front(),
        }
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
    use super::Outbox;

    #[test]
    fn outbox_keeps_only_the_latest_frequency() {
        let mut o = Outbox::default();
        o.extend(vec!["FA014074000;".into(), "TX1;".into()], false);
        o.extend(vec!["FA;".into(), "MD0;".into()], true);
        o.extend(vec!["FA014075000;".into(), "TX0;".into()], false);
        o.extend(vec!["FA;".into()], true);
        let all: Vec<String> = std::iter::from_fn(|| o.pop().map(|x| x.0)).collect();
        assert_eq!(all, ["FA014075000;", "TX1;", "TX0;", "FA;", "MD0;"]);
    }
}
