// SPDX-License-Identifier: GPL-3.0-or-later
//! 4O3A Antenna Genius client (TCP port 9007). Keys are listed in
//! `midi2cat_core::antenna_genius`.

use crate::endpoint_util::{drain, Reporter};
use crate::runtime::{EndpointCmd, Event};
use midi2cat_core::antenna_genius::{self as ag, Bands};
use std::collections::HashMap;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub async fn run(
    name: String,
    address: String,
    poll_ms: u64,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let mut backoff = Duration::from_millis(500);
    loop {
        let stream = match TcpStream::connect(&address).await {
            Ok(s) => s,
            Err(e) => {
                rep.log(format!(
                    "cannot connect to the Antenna Genius at {address}: {e}{}",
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
        rep.log(format!("connected to the Antenna Genius at {address}"));
        if let Err(e) = session(stream, &rep, poll_ms, &mut cmds).await {
            rep.log(format!("disconnected: {e}"));
        }
        tokio::time::sleep(backoff).await;
    }
}

struct Sender {
    writer: tokio::net::tcp::OwnedWriteHalf,
    seq: u32,
    /// Sequence number → command, to name a refused command.
    sent: HashMap<u32, String>,
}

impl Sender {
    async fn send(&mut self, cmd: &str, rep: &Reporter) -> std::io::Result<()> {
        self.seq = self.seq % 255 + 1;
        let line = format!("C{}|{cmd}", self.seq);
        rep.traffic(format!("-> {line}"));
        self.sent.insert(self.seq, cmd.to_string());
        self.writer.write_all(format!("{line}\r").as_bytes()).await
    }
}

async fn session(
    stream: TcpStream,
    rep: &Reporter,
    poll_ms: u64,
    cmds: &mut UnboundedReceiver<EndpointCmd>,
) -> std::io::Result<()> {
    let (r, w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    let mut tx = Sender {
        writer: w,
        seq: 0,
        sent: HashMap::new(),
    };
    let mut bands = Bands::new();
    // Names first, then the ports; status messages keep the ports current
    // where the firmware sends them, the poll covers the rest.
    for c in [
        "band list",
        "antenna list",
        "sub port all",
        "port get 1",
        "port get 2",
    ] {
        tx.send(c, rep).await?;
    }
    let mut poll = tokio::time::interval(Duration::from_millis(poll_ms.max(200)));
    poll.tick().await;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the Antenna Genius closed the connection",
                    ));
                };
                let line = line.trim_end_matches('\r');
                if line.is_empty() {
                    continue;
                }
                rep.traffic(format!("<- {line}"));
                if let Some((seq, code)) = ag::answer_of(line) {
                    let cmd = tx.sent.get(&seq).cloned().unwrap_or_default();
                    // `sub` is not known to every firmware; polling covers it.
                    if code != 0 && !cmd.starts_with("sub ") {
                        rep.log(format!("{cmd}: refused ({line})"));
                    }
                }
                let had_bands = bands.len();
                if let Some(msg) = ag::message(line) {
                    for (suffix, value) in ag::decode(msg, &mut bands) {
                        rep.state(&suffix, value);
                    }
                }
                // Band names arrived: read the ports again to name their bands.
                if had_bands == 0 && !bands.is_empty() {
                    tx.send("port get 1", rep).await?;
                    tx.send("port get 2", rep).await?;
                }
            }
            c = cmds.recv() => {
                let Some(c) = c else { return Ok(()) };
                let batch = drain(Some(c), cmds);
                for (key, value) in &batch.sets {
                    let Some(suffix) = rep.suffix(key) else { continue };
                    match ag::encode(suffix, value, &bands) {
                        Some(cmd) => {
                            tx.send(&cmd, rep).await?;
                            let port = if suffix.starts_with("port.b.") { 2 } else { 1 };
                            tx.send(&format!("port get {port}"), rep).await?;
                        }
                        None if suffix.ends_with(".band") && !value.to_string().is_empty() => rep.log(format!(
                            "{key} = {value}: the Antenna Genius has no band of that name"
                        )),
                        None => {}
                    }
                }
                for raw in &batch.raws {
                    tx.send(raw, rep).await?;
                }
            }
            _ = poll.tick() => {
                tx.send("port get 1", rep).await?;
                tx.send("port get 2", rep).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use midi2cat_core::state::Value;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    async fn wait_for(rx: &mut UnboundedReceiver<Event>, want_key: &str, want: Value) {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            if let Event::State { key, value } = ev {
                if key == want_key && value == want {
                    return;
                }
            }
        }
    }

    /// A tiny Antenna Genius: two bands, port 1 follows `port set`.
    #[tokio::test]
    async fn selects_a_band_by_name() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (r, mut w) = sock.into_split();
            w.write_all(b"V4.0.22 AG\n").await.unwrap();
            let mut r = BufReader::new(r);
            let mut band = 0;
            loop {
                let mut buf = Vec::new();
                if r.read_until(b'\r', &mut buf).await.unwrap() == 0 {
                    return;
                }
                let l = String::from_utf8_lossy(&buf).trim().to_string();
                let (seq, cmd) = l[1..].split_once('|').unwrap();
                let answer = if cmd == "band list" {
                    format!("R{seq}|0|band 3 name=40m\nR{seq}|0|band 5 name=20m\nR{seq}|0|\n")
                } else if cmd == "port get 1" {
                    format!("R{seq}|0|port 1 auto=0 source=MANUAL band={band} rxant=1 txant=1 tx=0 inhibit=0\n")
                } else if let Some(b) = cmd.strip_prefix("port set 1 auto=0 source=MANUAL band=") {
                    band = b.parse().unwrap();
                    format!("R{seq}|0|\n")
                } else {
                    format!("R{seq}|0|\n")
                };
                w.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        tokio::spawn(run("ag".into(), addr.to_string(), 200, cmd_rx, ev_tx));
        wait_for(&mut ev_rx, "radio.ag.port.a.rx", Value::Number(1.0)).await;
        cmd_tx
            .send(EndpointCmd::Set {
                key: "radio.ag.port.a.band".into(),
                value: Value::Text("20m".into()),
            })
            .unwrap();
        wait_for(
            &mut ev_rx,
            "radio.ag.port.a.band",
            Value::Text("20m".into()),
        )
        .await;
    }
}
