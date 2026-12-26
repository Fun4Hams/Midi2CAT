// SPDX-License-Identifier: GPL-3.0-or-later
//! Telnet client for DX clusters: logs in with the callsign and passes on
//! the spots. Read only: nothing but the login and the commands from the
//! profile is ever sent.

use crate::endpoint_util::{drain, Reporter};
use crate::runtime::{EndpointCmd, Event};
use shackhub_core::dxcluster::{parse_spot, prompt, Prompt, Spot, Telnet};
use shackhub_core::state::Value;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{sleep_until, timeout, Instant};

/// Some clusters ask in a way we don't know, or not at all.
const NO_PROMPT: Duration = Duration::from_secs(4);
/// Spots are passed on together, as the Reverse Beacon Network has many.
const GATHER: Duration = Duration::from_millis(500);
/// Clusters lock out who knocks too often.
const FIRST_PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(300);

pub struct Config {
    pub address: String,
    pub call: String,
    pub password: Option<String>,
    pub commands: Vec<String>,
    pub max_age_min: u32,
}

pub async fn run(
    name: String,
    cfg: Config,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let ignore = async {
        while let Some(c) = cmds.recv().await {
            if !drain(Some(c), &mut cmds).is_empty() {
                rep.log("the DX cluster is read only; ignoring a command");
            }
        }
    };
    let connect = async {
        let mut pause = FIRST_PAUSE;
        loop {
            match timeout(Duration::from_secs(15), TcpStream::connect(&cfg.address)).await {
                Ok(Ok(s)) => {
                    let since = Instant::now();
                    let Err(e) = session(s, &cfg, &rep).await;
                    rep.log(format!("disconnected: {e}"));
                    // Thrown out at once is no success.
                    if since.elapsed() > LONGEST_PAUSE {
                        pause = FIRST_PAUSE;
                    }
                }
                Ok(Err(e)) => rep.log(format!(
                    "cannot connect to the DX cluster at {}: {e}{}",
                    cfg.address,
                    crate::probe::hint(&e)
                )),
                Err(_) => rep.log(format!(
                    "cannot connect to the DX cluster at {}: no answer",
                    cfg.address
                )),
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(LONGEST_PAUSE);
        }
    };
    tokio::select! { _ = ignore => {}, () = connect => {} }
}

#[derive(PartialEq)]
enum Step {
    Greeting,
    /// The call is sent; a password may be asked for.
    Called,
    Ready,
}

async fn session(
    mut stream: TcpStream,
    cfg: &Config,
    rep: &Reporter,
) -> std::io::Result<std::convert::Infallible> {
    // Nothing is sent for hours, so a dead connection would go unnoticed.
    let alive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(60));
    let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(&alive);
    let mut telnet = Telnet::default();
    let mut step = Step::Greeting;
    let mut next = Instant::now() + NO_PROMPT;
    let mut spots: Vec<Spot> = Vec::new();
    let mut flush = Instant::now();
    let mut buf = [0u8; 4096];
    loop {
        tokio::select! {
            n = stream.read(&mut buf) => {
                let n = n?;
                if n == 0 {
                    report(rep, &mut spots);
                    return Err(std::io::Error::other("the DX cluster closed the connection"));
                }
                let now = unix_now();
                for line in telnet.feed(&buf[..n]) {
                    if line.is_empty() {
                        continue;
                    }
                    rep.traffic(format!("<- {line}"));
                    let Some(s) = parse_spot(&line, now) else { continue };
                    if now.saturating_sub(s.at) > u64::from(cfg.max_age_min) * 60 {
                        continue;
                    }
                    if spots.is_empty() {
                        flush = Instant::now() + GATHER;
                    }
                    spots.push(s);
                }
                match prompt(&telnet.rest()) {
                    Some(Prompt::Call) if step == Step::Greeting => {
                        telnet.clear();
                        send(&mut stream, &cfg.call).await?;
                        step = Step::Called;
                        next = Instant::now() + NO_PROMPT;
                    }
                    Some(Prompt::Password) if step != Step::Ready => {
                        telnet.clear();
                        let Some(p) = &cfg.password else {
                            return Err(std::io::Error::other("the DX cluster asks for a password"));
                        };
                        send(&mut stream, p).await?;
                        ready(&mut stream, cfg, rep).await?;
                        step = Step::Ready;
                    }
                    _ => {}
                }
            }
            () = sleep_until(next), if step != Step::Ready => {
                if step == Step::Greeting {
                    send(&mut stream, &cfg.call).await?;
                    step = Step::Called;
                    next = Instant::now() + NO_PROMPT;
                } else {
                    ready(&mut stream, cfg, rep).await?;
                    step = Step::Ready;
                }
            }
            () = sleep_until(flush), if !spots.is_empty() => report(rep, &mut spots),
        }
    }
}

async fn ready(stream: &mut TcpStream, cfg: &Config, rep: &Reporter) -> std::io::Result<()> {
    rep.log(format!(
        "connected to the DX cluster at {} as {}",
        cfg.address, cfg.call
    ));
    for c in &cfg.commands {
        rep.traffic(format!("-> {c}"));
        send(stream, c).await?;
    }
    Ok(())
}

async fn send(stream: &mut TcpStream, text: &str) -> std::io::Result<()> {
    let line: String = text.chars().filter(|c| !c.is_control()).collect();
    stream.write_all(format!("{line}\r\n").as_bytes()).await
}

fn report(rep: &Reporter, spots: &mut Vec<Spot>) {
    if let Some(s) = spots.iter().rev().find(|s| s.live) {
        rep.state("last.freq", Value::Number(s.hz));
        for (k, v) in [
            ("last.band", s.band()),
            ("last.spotter", &s.spotter),
            ("last.comment", &s.comment),
            ("last.call", &s.call),
        ] {
            rep.state(k, Value::Text(v.to_string()));
        }
    }
    if !spots.is_empty() {
        let _ = rep.events.send(Event::Spots {
            cluster: rep.name.clone(),
            spots: std::mem::take(spots),
        });
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    #[tokio::test]
    async fn logs_in_and_passes_spots_on() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = l.local_addr().unwrap().to_string();
        let cluster = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut heard = BufReader::new(r).lines();
            w.write_all(b"\xff\xfb\x01Welcome\r\nlogin: ")
                .await
                .unwrap();
            let call = heard.next_line().await.unwrap().unwrap();
            w.write_all(b"password: ").await.unwrap();
            let password = heard.next_line().await.unwrap().unwrap();
            let command = heard.next_line().await.unwrap().unwrap();
            w.write_all(
                b"14010.0 OLD1A 1-Jan-2020 1811Z gone <W3LPL>\r\nDX de W3LPL: 14025.0 K1ABC CW\r\n",
            )
            .await
            .unwrap();
            // Stay until the other side leaves.
            let _ = heard.next_line().await;
            [call, password, command]
        });
        let (_keep, cmds) = unbounded_channel();
        let (tx, mut rx) = unbounded_channel();
        let cfg = Config {
            address,
            call: "DL1ABC-2".into(),
            password: Some("secret".into()),
            commands: vec!["sh/dx 50".into()],
            max_age_min: 30,
        };
        let client = tokio::spawn(run("dx".into(), cfg, cmds, tx));
        let mut said = String::new();
        let spots = timeout(Duration::from_secs(5), async {
            loop {
                match rx.recv().await.unwrap() {
                    Event::Spots { cluster, spots } => {
                        assert_eq!(cluster, "dx");
                        break spots;
                    }
                    Event::Log(t) | Event::Traffic(t) => said += &t,
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(spots.len(), 1, "the old one is left out");
        assert_eq!(spots[0].call, "K1ABC");
        assert!(said.contains("[dx] connected to"));
        assert!(!said.contains("secret"));
        client.abort();
        assert_eq!(cluster.await.unwrap(), ["DL1ABC-2", "secret", "sh/dx 50"]);
    }
}
