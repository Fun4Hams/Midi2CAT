// SPDX-License-Identifier: GPL-3.0-or-later
//! Telnet client for DX clusters: logs in with the callsign and passes on
//! the spots. It sends the login, the commands from the profile and, if the
//! profile allows it, spots a person enters on a page. Mappings and
//! automations can't send anything.

use crate::endpoint_util::Reporter;
use crate::runtime::{EndpointCmd, Event};
use shackhub_core::dxcluster::{
    is_answer, is_from, parse_spot, prompt, NewSpot, Prompt, Spot, Telnet,
};
use shackhub_core::state::Value;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::time::{sleep_until, timeout, Instant};

/// Some clusters ask in a way we don't know, or not at all.
const NO_PROMPT: Duration = Duration::from_secs(4);
/// Spots are passed on together, as the Reverse Beacon Network has many.
const GATHER: Duration = Duration::from_millis(500);
/// Clusters lock out who knocks too often.
const FIRST_PAUSE: Duration = Duration::from_secs(5);
const LONGEST_PAUSE: Duration = Duration::from_secs(300);

/// The same spot is not sent again so soon, unless the cluster objected.
const AGAIN: Duration = Duration::from_secs(300);
/// So long the cluster may take to show our spot or to say why not.
const ANSWER: Duration = Duration::from_secs(6);
/// An answer can have several lines.
const MORE_LINES: Duration = Duration::from_millis(700);

/// A spot to send, for the person `user`.
#[derive(Debug)]
pub struct Ask {
    pub spot: NewSpot,
    pub user: String,
    pub reply: oneshot::Sender<Result<Sent, String>>,
}

#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Sent {
    /// The cluster has passed the spot on.
    pub confirmed: bool,
    /// What it said instead.
    pub answer: String,
}

/// A spot that was sent and waits for what the cluster says. When it is
/// dropped, also because the connection is lost, the page is told.
struct Pending {
    spot: NewSpot,
    reply: Option<oneshot::Sender<Result<Sent, String>>>,
    confirmed: bool,
    answer: Vec<String>,
    until: Instant,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Ok(Sent {
                confirmed: self.confirmed,
                answer: self.answer.join(" "),
            }));
        }
    }
}

pub struct Config {
    pub address: String,
    pub call: String,
    pub password: Option<String>,
    pub commands: Vec<String>,
    pub max_age_min: u32,
    pub send_spots: bool,
}

pub async fn run(
    name: String,
    cfg: Config,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let mut pause = FIRST_PAUSE;
    let mut recent = Vec::new();
    loop {
        let connect = timeout(Duration::from_secs(15), TcpStream::connect(&cfg.address));
        let connected = tokio::select! {
            r = connect => r,
            () = refuse(&mut cmds, &rep) => return,
        };
        match connected {
            Ok(Ok(s)) => {
                let since = Instant::now();
                let Err(e) = session(s, &cfg, &rep, &mut cmds, &mut recent).await;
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
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = refuse(&mut cmds, &rep) => return,
        }
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
}

/// Without a connection nothing is sent, nor kept for later: a spot is only
/// good now. Ends when the endpoint does.
async fn refuse(cmds: &mut UnboundedReceiver<EndpointCmd>, rep: &Reporter) {
    while let Some(c) = cmds.recv().await {
        if let Some(ask) = spot_only(c, rep) {
            let _ = ask.reply.send(Err(NOT_CONNECTED.into()));
        }
    }
}

const NOT_CONNECTED: &str = "No connection to the DX cluster now";

/// Everything else, such as from a mapping, is ignored.
fn spot_only(c: EndpointCmd, rep: &Reporter) -> Option<Ask> {
    match c {
        EndpointCmd::Spot(ask) => return Some(ask),
        EndpointCmd::Set { .. } | EndpointCmd::Raw(_) => {
            rep.log("mappings can't send anything to a DX cluster; ignoring a command");
        }
        _ => {}
    }
    None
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
    cmds: &mut UnboundedReceiver<EndpointCmd>,
    recent: &mut Vec<(NewSpot, Instant)>,
) -> std::io::Result<std::convert::Infallible> {
    // Nothing is sent for hours, so a dead connection would go unnoticed.
    let alive = socket2::TcpKeepalive::new().with_time(Duration::from_secs(60));
    let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(&alive);
    let mut telnet = Telnet::default();
    let mut step = Step::Greeting;
    let mut next = Instant::now() + NO_PROMPT;
    let mut spots: Vec<Spot> = Vec::new();
    let mut flush = Instant::now();
    let mut pending: Option<Pending> = None;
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
                    let Some(s) = parse_spot(&line, now) else {
                        if let Some(p) = pending.as_mut().filter(|_| is_answer(&line)) {
                            // Whatever a cluster says, it is shown to people.
                            p.answer.push(line.chars().filter(|c| !c.is_control()).take(200).collect());
                            p.until = p.until.min(Instant::now() + MORE_LINES);
                        }
                        continue;
                    };
                    let ours = |p: &mut Pending| {
                        s.live && is_from(&s.spotter, &cfg.call) && p.spot.is_like(&s.call, s.hz)
                    };
                    if let Some(mut p) = pending.take_if(ours) {
                        p.confirmed = true;
                    }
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
            c = cmds.recv(), if pending.is_none() => {
                // The endpoint ends.
                let Some(c) = c else { std::future::pending().await };
                let Some(ask) = spot_only(c, rep) else { continue };
                recent.retain(|(_, at)| at.elapsed() < AGAIN);
                let no = if !cfg.send_spots {
                    Some("Sending spots there is not allowed: tick it for this cluster under Devices")
                } else if step != Step::Ready {
                    Some(NOT_CONNECTED)
                } else if recent.iter().any(|(s, _)| s.is_like(&ask.spot.call, ask.spot.hz)) {
                    Some("This spot was sent there within the last 5 minutes")
                } else {
                    None
                };
                if let Some(no) = no {
                    let _ = ask.reply.send(Err(no.into()));
                    continue;
                }
                let command = ask.spot.command();
                rep.traffic(format!("-> {command}"));
                if let Err(e) = send(&mut stream, &command).await {
                    let _ = ask.reply.send(Err(format!("{NOT_CONNECTED}: {e}")));
                    return Err(e);
                }
                rep.log(format!("spot sent for {}: {command}", ask.user));
                recent.push((ask.spot.clone(), Instant::now()));
                let until = Instant::now() + ANSWER;
                pending = Some(Pending {
                    spot: ask.spot,
                    reply: Some(ask.reply),
                    confirmed: false,
                    answer: Vec::new(),
                    until,
                });
            }
            () = async { sleep_until(pending.as_ref().unwrap().until).await }, if pending.is_some() => {
                // It said something instead of showing the spot, most likely
                // no: another try is fine.
                if let Some(p) = pending.take().filter(|p| !p.answer.is_empty()) {
                    recent.retain(|(s, _)| !s.is_like(&p.spot.call, p.spot.hz));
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
    async fn sends_spots_and_says_what_the_cluster_did() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = l.local_addr().unwrap().to_string();
        let cluster = tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut heard = BufReader::new(r).lines();
            w.write_all(b"login: ").await.unwrap();
            heard.next_line().await.unwrap();
            w.write_all(b"password: ").await.unwrap();
            heard.next_line().await.unwrap();
            let one = heard.next_line().await.unwrap().unwrap();
            // Others go on meanwhile.
            w.write_all(b"To ALL de W1AW: hi\r\nDX de W3LPL: 14025.0 K1ABC cw 1811Z\r\nDX de DL1ABC: 14025.0 K1ABC up 2 1811Z\r\n").await.unwrap();
            let two = heard.next_line().await.unwrap().unwrap();
            w.write_all(b"Sorry, not registered\r\n").await.unwrap();
            let three = heard.next_line().await.unwrap().unwrap();
            w.write_all(b"ok now\r\n").await.unwrap();
            [one, two, three]
        });
        let (tx, cmds) = unbounded_channel();
        let (events, mut said) = unbounded_channel();
        let cfg = Config {
            address,
            call: "DL1ABC-2".into(),
            password: Some("x".into()),
            commands: Vec::new(),
            max_age_min: 30,
            send_spots: true,
        };
        let client = tokio::spawn(run("dx".into(), cfg, cmds, events));
        let ask = |call: &str| {
            let (reply, answer) = oneshot::channel();
            let spot = NewSpot {
                call: call.into(),
                hz: 14_025_000.0,
                comment: "up 2".into(),
            };
            let user = "deti".into();
            let _ = tx.send(EndpointCmd::Spot(Ask { spot, user, reply }));
            async { answer.await.unwrap() }
        };
        while !matches!(said.recv().await, Some(Event::Log(t)) if t.contains("connected to")) {}
        // Not from a mapping.
        let _ = tx.send(EndpointCmd::Raw("dx 14000 X1X".into()));
        let first = ask("K1ABC").await.unwrap();
        assert!(first.confirmed);
        assert!(ask("K1ABC").await.unwrap_err().contains("5 minutes"));
        let refused = ask("K2ABC").await.unwrap();
        assert!(!refused.confirmed);
        assert_eq!(refused.answer, "Sorry, not registered");
        assert_eq!(ask("K2ABC").await.unwrap().answer, "ok now");
        assert_eq!(
            cluster.await.unwrap(),
            [
                "dx 14025.0 K1ABC up 2",
                "dx 14025.0 K2ABC up 2",
                "dx 14025.0 K2ABC up 2"
            ]
        );
        client.abort();
    }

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
            send_spots: true,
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
