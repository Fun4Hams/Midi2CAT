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

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

async fn open(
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
                rep.log(format!("cannot open CAT connection: {e}"));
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
    // Write commands: all at once, or one by one with a gap (Yaesu).
    async fn write_cmds<W: tokio::io::AsyncWrite + Unpin>(
        wr: &mut W,
        cmds: &[String],
        gap: Duration,
    ) -> std::io::Result<()> {
        if gap.is_zero() {
            wr.write_all(cmds.concat().as_bytes()).await
        } else {
            for c in cmds {
                wr.write_all(c.as_bytes()).await?;
                tokio::time::sleep(gap).await;
            }
            Ok(())
        }
    }
    let init: Vec<String> = codec.init().into_iter().map(send).collect();
    write_cmds(&mut wr, &init, gap).await?;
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
                write_cmds(&mut wr, &out, gap).await?;
            }
            _ = tokio::time::sleep_until(next_poll) => {
                let mut out = codec.polls(true);
                if cycle.is_multiple_of(4) {
                    out.extend(codec.polls(false));
                }
                rep.traffic(format!("-> {}", out.concat()));
                write_cmds(&mut wr, &out, gap).await?;
                cycle += 1;
                let active = codec.fast_poll_when_active()
                    && (ptt || last_activity.elapsed() < Duration::from_secs(3));
                let wait = if active { (poll_ms / 5).max(50) } else { poll_ms };
                next_poll = tokio::time::Instant::now() + Duration::from_millis(wait);
            }
        }
    }
}
