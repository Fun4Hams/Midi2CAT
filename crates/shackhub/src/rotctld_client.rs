// SPDX-License-Identifier: GPL-3.0-or-later
//! Hamlib rotctld client: polls the rotator's position and sends where to
//! turn. Keys are listed in `shackhub_core::rotctl`.

use crate::endpoint_util::{drain, Reporter};
use crate::rigctld_client::Conn;
use crate::runtime::{EndpointCmd, Event};
use shackhub_core::rotctl::{self, Limits, Target, POSITION_QUERY};
use shackhub_core::state::Value;
use std::time::{Duration, Instant};
use tokio::io::BufReader;
use tokio::net::TcpStream;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub async fn run(
    name: String,
    address: String,
    poll_ms: u64,
    limits: [Option<f64>; 4],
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
                    "cannot connect to rotctld at {address}: {e}{}",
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
        rep.log(format!("connected to rotctld at {address}"));
        let (r, w) = stream.into_split();
        let mut conn = Conn {
            reader: BufReader::new(r),
            writer: w,
        };
        if let Err(e) = session(&mut conn, &rep, poll_ms, limits, &mut cmds).await {
            rep.log(format!("disconnected: {e}"));
        }
        tokio::time::sleep(backoff).await;
    }
}

/// The rotator's limits: its own (from `dump_caps`), overridden by the
/// profile.
async fn limits(conn: &mut Conn, rep: &Reporter, own: [Option<f64>; 4]) -> std::io::Result<Limits> {
    let answer = conn.ask("+\\dump_caps", rep).await?;
    let mut l = rotctl::parse_limits(&answer, Limits::default());
    let [a, b, c, d] = own;
    l.min_az = a.unwrap_or(l.min_az);
    l.max_az = b.unwrap_or(l.max_az);
    l.min_el = c.unwrap_or(l.min_el);
    l.max_el = d.unwrap_or(l.max_el);
    for (k, v) in [
        ("rot.min_az", l.min_az),
        ("rot.max_az", l.max_az),
        ("rot.min_el", l.min_el),
        ("rot.max_el", l.max_el),
    ] {
        rep.state(k, Value::Number(v));
    }
    Ok(l)
}

fn report_target(rep: &Reporter, t: &Target) {
    rep.state("rot.target.az", Value::Number(t.az));
    rep.state("rot.target.el", Value::Number(t.el));
    rep.state("rot.target.heading", Value::Number(t.az.rem_euclid(360.0)));
}

async fn session(
    conn: &mut Conn,
    rep: &Reporter,
    poll_ms: u64,
    own_limits: [Option<f64>; 4],
    cmds: &mut UnboundedReceiver<EndpointCmd>,
) -> std::io::Result<()> {
    let lim = limits(conn, rep, own_limits).await?;
    let mut target: Option<Target> = None;
    let mut pos: Option<(f64, f64)> = None;
    let mut speed = 50.0;
    let mut last_activity = Instant::now() - Duration::from_secs(60);
    let mut moving = false;
    let mut pending = None;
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
            if suffix == "rot.speed" {
                if let Some(v) = value.as_f64() {
                    speed = v.clamp(1.0, 100.0);
                }
                continue;
            }
            let now = pos.map_or(0.0, |(az, _)| az);
            // Until the first position is known, a target turns from 0/0.
            let t = target.get_or_insert_with(|| {
                let (az, el) = pos.unwrap_or((lim.min_az.max(0.0), lim.min_el.max(0.0)));
                Target { az, el }
            });
            let Some(cmd) = rotctl::encode(suffix, value, t, &lim, now, speed) else {
                if suffix == "rot.target.heading" {
                    rep.log(format!(
                        "cannot turn to {value}: outside the rotator's limits"
                    ));
                    report_target(rep, t);
                }
                continue;
            };
            let answer = conn.ask(&cmd, rep).await?;
            if answer.last().is_some_and(|l| l != "RPRT 0") {
                rep.log(format!("{cmd}: {}", answer.last().unwrap()));
            }
            if cmd.starts_with("+P") {
                report_target(rep, t);
            }
            if cmd == "+S" || cmd == "+K" {
                // The next position read becomes the target again.
                target = None;
            }
        }
        for raw in &batch.raws {
            conn.ask(raw, rep).await?;
        }

        // 2. Poll the position.
        let answer = conn.ask(POSITION_QUERY, rep).await?;
        if let Some((az, el)) = rotctl::parse_position(&answer) {
            moving = pos.is_some_and(|(a, e)| (a - az).abs() > 0.05 || (e - el).abs() > 0.05);
            pos = Some((az, el));
            rep.state("rot.az", Value::Number(az));
            rep.state("rot.el", Value::Number(el));
            rep.state("rot.heading", Value::Number(az.rem_euclid(360.0)));
            rep.state("rot.moving", Value::Bool(moving));
            if target.is_none() {
                report_target(rep, target.insert(Target { az, el }));
            }
        }

        // 3. Wait: fast while turning or operating.
        let active = moving || last_activity.elapsed() < Duration::from_secs(3);
        let wait = Duration::from_millis(if active {
            (poll_ms / 5).max(100)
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
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    async fn wait_for(rx: &mut UnboundedReceiver<Event>, want_key: &str, want: f64) {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
            if let Event::State { key, value } = ev {
                if key == want_key && value == Value::Number(want) {
                    return;
                }
            }
        }
    }

    /// Minimal rotctld: a rotator that jumps to its target.
    #[tokio::test]
    async fn reads_position_and_turns() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (r, mut w) = sock.into_split();
            let mut lines = BufReader::new(r).lines();
            let (mut az, mut el) = (120.0f64, 5.0f64);
            while let Ok(Some(l)) = lines.next_line().await {
                let answer = if l == "+p" {
                    format!("get_pos:\nAzimuth: {az:.2}\nElevation: {el:.2}\nRPRT 0\n")
                } else if let Some(args) = l.strip_prefix("+P ") {
                    let v: Vec<f64> = args.split(' ').map(|x| x.parse().unwrap()).collect();
                    (az, el) = (v[0], v[1]);
                    format!("set_pos: {args}\nRPRT 0\n")
                } else if l == "+\\dump_caps" {
                    "dump_caps:\nMax Azimuth: 450.00\nRPRT 0\n".to_string()
                } else {
                    format!("{l}:\nRPRT -11\n")
                };
                w.write_all(answer.as_bytes()).await.unwrap();
            }
        });

        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        tokio::spawn(run(
            "rot".into(),
            addr.to_string(),
            100,
            [None; 4],
            cmd_rx,
            ev_tx,
        ));
        wait_for(&mut ev_rx, "radio.rot.rot.max_az", 450.0).await;
        wait_for(&mut ev_rx, "radio.rot.rot.az", 120.0).await;
        // Beyond 360 is fine: this rotator reports 450 as its limit.
        cmd_tx
            .send(EndpointCmd::Set {
                key: "radio.rot.rot.target.az".into(),
                value: Value::Number(400.0),
            })
            .unwrap();
        wait_for(&mut ev_rx, "radio.rot.rot.az", 400.0).await;
        // As a heading: the short way, here beyond 360 again.
        cmd_tx
            .send(EndpointCmd::Set {
                key: "radio.rot.rot.target.heading".into(),
                value: Value::Text("50".into()),
            })
            .unwrap();
        wait_for(&mut ev_rx, "radio.rot.rot.az", 410.0).await;
        wait_for(&mut ev_rx, "radio.rot.rot.heading", 50.0).await;
    }
}
