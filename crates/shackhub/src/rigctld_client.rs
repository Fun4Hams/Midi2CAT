// SPDX-License-Identifier: GPL-3.0-or-later
//! Hamlib rigctld client: request/response over TCP with adaptive polling.

use crate::endpoint_util::{drain, Reporter};
use crate::runtime::{EndpointCmd, Event};
use shackhub_core::commands::{CommandSet, CommandSpec};
use shackhub_core::rigctl::{self, Query, FAST_QUERIES, SLOW_QUERIES, TX_QUERIES};
use shackhub_core::state::Value;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(2);

/// A Hamlib server connection (rigctld, rotctld) with extended answers.
pub(crate) struct Conn {
    pub(crate) reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    pub(crate) writer: tokio::net::tcp::OwnedWriteHalf,
}

impl Conn {
    /// Send one command, return the answer lines up to and including `RPRT`.
    pub(crate) async fn ask(&mut self, cmd: &str, rep: &Reporter) -> std::io::Result<Vec<String>> {
        rep.traffic(format!("-> {cmd}"));
        self.writer.write_all(format!("{cmd}\n").as_bytes()).await?;
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let n = tokio::time::timeout(ANSWER_TIMEOUT, self.reader.read_line(&mut line))
                .await
                .map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "no answer from the server")
                })??;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the server closed the connection",
                ));
            }
            let line = line.trim_end().to_string();
            rep.traffic(format!("<- {line}"));
            let done = line.starts_with("RPRT");
            lines.push(line);
            if done {
                return Ok(lines);
            }
        }
    }
}

pub async fn run(
    name: String,
    address: String,
    poll_ms: u64,
    commands: Vec<CommandSpec>,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let custom = CommandSet::compile(&commands).unwrap_or_default();
    let mut backoff = Duration::from_millis(500);
    loop {
        let stream = match TcpStream::connect(&address).await {
            Ok(s) => s,
            Err(e) => {
                rep.log(format!(
                    "cannot connect to rigctld at {address}: {e}{}",
                    crate::probe::hint(&e)
                ));
                drain(None, &mut cmds);
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(5));
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        backoff = Duration::from_millis(500);
        rep.log(format!("connected to rigctld at {address}"));
        let (r, w) = stream.into_split();
        let mut conn = Conn {
            reader: BufReader::new(r),
            writer: w,
        };
        if let Err(e) = session(&mut conn, &custom, &rep, poll_ms, &mut cmds).await {
            rep.log(format!("disconnected: {e}"));
        }
        tokio::time::sleep(backoff).await;
    }
}

async fn session(
    conn: &mut Conn,
    custom: &CommandSet,
    rep: &Reporter,
    poll_ms: u64,
    cmds: &mut UnboundedReceiver<EndpointCmd>,
) -> std::io::Result<()> {
    let mut mode: Option<String> = None;
    let mut ptt = false;
    let mut last_activity = Instant::now() - Duration::from_secs(60);
    let mut cycle: u64 = 0;
    let mut pending = None;
    // Queries the server answers with RPRT -11 (not available), e.g. levels a
    // network bridge does not offer: asked once per connection, then skipped.
    // A query that fails three times in a row (e.g. RPRT -1 for a function the
    // rig's Hamlib driver lacks) is dropped the same way.
    let mut unsupported: std::collections::HashSet<String> = Default::default();
    let mut failures: std::collections::HashMap<String, u8> = Default::default();
    loop {
        // 1. Send queued changes (newest value per key).
        let batch = drain(pending.take(), cmds);
        if !batch.is_empty() {
            last_activity = Instant::now();
        }
        for (key, value) in &batch.sets {
            let Some(suffix) = rep.suffix(key) else {
                continue;
            };
            let cmd = custom
                .encode(suffix, value)
                .or_else(|| rigctl::encode(suffix, value, mode.as_deref()));
            if let Some(cmd) = cmd {
                let answer = conn.ask(&cmd, rep).await?;
                if answer.last().is_some_and(|l| l != "RPRT 0") {
                    rep.log(format!("{cmd}: {}", answer.last().unwrap()));
                }
                if suffix == "rx1.mode" {
                    mode = Some(value.to_string().to_ascii_uppercase());
                }
            }
        }
        for raw in &batch.raws {
            conn.ask(raw, rep).await?;
        }

        // 2. Poll.
        let mut queries: Vec<Query> = FAST_QUERIES.to_vec();
        if cycle.is_multiple_of(4) {
            queries.extend_from_slice(SLOW_QUERIES);
        }
        if ptt {
            queries.extend_from_slice(TX_QUERIES);
        }
        for q in queries {
            let command = q.command();
            if unsupported.contains(&command) {
                continue;
            }
            let answer = conn.ask(&command, rep).await?;
            let last = answer.last().map(String::as_str).unwrap_or("");
            if last != "RPRT 0" {
                let n = failures.entry(command.clone()).or_default();
                *n += 1;
                if last == "RPRT -11" || *n >= 3 {
                    rep.log(format!(
                        "{command}: not available here ({last}), no longer asked"
                    ));
                    unsupported.insert(command);
                }
                continue;
            }
            failures.remove(&command);
            for (suffix, value) in q.parse(&answer) {
                match (suffix.as_str(), &value) {
                    ("rx1.mode", Value::Text(m)) => mode = Some(m.clone()),
                    ("tx.ptt", Value::Bool(p)) => ptt = *p,
                    _ => {}
                }
                rep.state(&suffix, value);
            }
            // Changes from the controller go first.
            if let Ok(c) = cmds.try_recv() {
                pending = Some(c);
                break;
            }
        }
        // Own commands: the answer value (first line after the echo, the
        // part after `Name:`) is read with the `update` template.
        if pending.is_none() && cycle.is_multiple_of(4) {
            for c in custom.iter() {
                let Some(q) = c.query() else { continue };
                let answer = conn.ask(q, rep).await?;
                let value = answer
                    .iter()
                    .skip(1)
                    .find(|l| !l.starts_with("RPRT"))
                    .map(|l| {
                        l.split_once(':')
                            .map(|(_, v)| v)
                            .unwrap_or(l)
                            .trim()
                            .to_string()
                    });
                if let Some((suffix, value)) = value.and_then(|v| c.decode(&v)) {
                    rep.state(&suffix, value);
                }
            }
        }
        cycle += 1;

        // 3. Wait: fast while operating or transmitting.
        if pending.is_some() {
            continue;
        }
        let active = ptt || last_activity.elapsed() < Duration::from_secs(3);
        let wait = Duration::from_millis(if active {
            (poll_ms / 5).max(50)
        } else {
            poll_ms
        });
        tokio::select! {
            c = cmds.recv() => match c {
                Some(c) => pending = Some(c),
                None => return Ok(()),
            },
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    async fn wait_for(rx: &mut UnboundedReceiver<Event>, want: f64) {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            if let Event::State { key, value } = ev {
                if key == "radio.rig.rx1.vfo.a.freq" && value == Value::Number(want) {
                    return;
                }
            }
        }
    }

    /// Minimal rigctld: answers +f/+F and RPRT -11 for everything else.
    #[tokio::test]
    async fn polls_and_sets_frequency() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (r, mut w) = sock.into_split();
            let mut lines = BufReader::new(r).lines();
            let mut freq = 7_074_000i64;
            while let Ok(Some(l)) = lines.next_line().await {
                let answer = if l == "+f" {
                    format!("get_freq:\nFrequency: {freq}\nRPRT 0\n")
                } else if let Some(f) = l.strip_prefix("+F ") {
                    freq = f.parse().unwrap();
                    format!("set_freq: {f}\nRPRT 0\n")
                } else {
                    format!("{l}:\nRPRT -11\n")
                };
                w.write_all(answer.as_bytes()).await.unwrap();
            }
        });

        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        tokio::spawn(run(
            "rig".into(),
            addr.to_string(),
            100,
            Vec::new(),
            cmd_rx,
            ev_tx,
        ));
        wait_for(&mut ev_rx, 7_074_000.0).await;
        cmd_tx
            .send(EndpointCmd::Set {
                key: "radio.rig.rx1.vfo.a.freq".into(),
                value: Value::Number(14_074_000.0),
            })
            .unwrap();
        wait_for(&mut ev_rx, 14_074_000.0).await;
    }
}
