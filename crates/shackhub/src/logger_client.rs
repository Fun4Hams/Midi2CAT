// SPDX-License-Identifier: GPL-3.0-or-later
//! Listens for N1MM Logger+ / DXLog.net UDP broadcasts; sets to this endpoint
//! are ignored. `send_qso` hands a QSO to a logging program. Keys are listed in `shackhub_core::logger`.

use crate::endpoint_util::{drain, Reporter};
use crate::runtime::{EndpointCmd, Event};
use shackhub_core::logger;
use shackhub_core::state::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub async fn run(
    name: String,
    listen: Vec<String>,
    my_locator: Option<String>,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let qsos = Arc::new(AtomicU64::new(0));
    rep.state("qsos", Value::Number(0.0));
    let mut _listeners = Vec::new();
    // `off`: only QSOs go out.
    if listen == ["off"] {
        rep.log("ready to send QSOs");
    }
    for addr in listen.into_iter().filter(|a| a != "off") {
        _listeners.push(crate::endpoint_util::AbortOnDrop(tokio::spawn(listen_on(
            addr,
            my_locator.clone(),
            rep.clone(),
            qsos.clone(),
        ))));
    }
    // Nothing to send: keep the queue empty.
    while let Some(c) = cmds.recv().await {
        let batch = drain(Some(c), &mut cmds);
        if !batch.sets.is_empty() || !batch.raws.is_empty() {
            rep.log("the logger endpoint is read only; ignoring a command");
        }
    }
}

async fn listen_on(addr: String, my_locator: Option<String>, rep: Reporter, qsos: Arc<AtomicU64>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        let sock = match bind(&addr) {
            Ok(s) => s,
            Err(e) => {
                rep.log(format!("cannot listen on UDP {addr}: {e}"));
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
                continue;
            }
        };
        rep.log(format!("listening for logger broadcasts on UDP {addr}"));
        let mut buf = vec![0u8; 65536];
        loop {
            let (n, from) = match sock.recv_from(&mut buf).await {
                Ok(r) => r,
                Err(e) => {
                    rep.log(format!("UDP {addr}: {e}"));
                    break;
                }
            };
            let text = String::from_utf8_lossy(&buf[..n]);
            let values = logger::decode(&text, my_locator.as_deref());
            if values.is_empty() {
                continue;
            }
            rep.traffic(format!("<- {from}: {}", first_line(&text)));
            let logged = values.iter().any(|(k, _)| k == "last.call");
            for (k, v) in values {
                rep.state(&k, v);
            }
            if logged && is_new_contact(&text) {
                let n = qsos.fetch_add(1, Ordering::Relaxed) + 1;
                rep.state("qsos", Value::Number(n as f64));
            }
        }
        tokio::time::sleep(backoff).await;
    }
}

/// A UDP socket that shares its port with other programs on the same
/// computer (several programs often listen for the same broadcasts).
fn bind(addr: &str) -> std::io::Result<UdpSocket> {
    let sa: std::net::SocketAddr = addr
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{e}")))?;
    let sock = socket2::Socket::new(
        socket2::Domain::for_address(sa),
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )?;
    sock.set_reuse_address(true)?;
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    sock.set_reuse_port(true)?;
    sock.set_broadcast(true)?;
    sock.bind(&sa.into())?;
    sock.set_nonblocking(true)?;
    UdpSocket::from_std(sock.into())
}

/// Send a QSO to a logging program (`host:port`). UDP has no answer, but a
/// computer that is there says if no program listens on the port.
pub async fn send_qso(to: &str, datagram: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("can't send to {to}: {e}");
    let addr = tokio::net::lookup_host(to)
        .await
        .map_err(failed)?
        // N1MM and the others listen on IPv4.
        .min_by_key(|a| a.is_ipv6())
        .ok_or_else(|| format!("{to} is not known"))?;
    let any = if addr.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let sock = UdpSocket::bind(any).await.map_err(failed)?;
    sock.set_broadcast(true).map_err(failed)?;
    sock.connect(addr).await.map_err(failed)?;
    sock.send(datagram.as_bytes()).await.map_err(failed)?;
    let answer = tokio::time::timeout(Duration::from_millis(300), sock.recv(&mut [0; 64])).await;
    match answer {
        Ok(Err(e))
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
            ) =>
        {
            Err(format!("no program listens at {to}"))
        }
        Ok(Err(e)) => Err(failed(e)),
        _ => Ok(()),
    }
}

/// `<contactinfo>` is a new QSO; `<contactreplace>` an edit of one.
fn is_new_contact(text: &str) -> bool {
    logger::parse_xml(text).is_some_and(|(root, _)| root.eq_ignore_ascii_case("contactinfo"))
}

fn first_line(text: &str) -> String {
    let t: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > 120 {
        format!("{}…", t.chars().take(120).collect::<String>())
    } else {
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sends_a_qso_and_notices_that_nobody_listens() {
        let logger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let to = logger.local_addr().unwrap().to_string();
        send_qso(&to, "<CALL:6>DL1ABC <EOR>").await.unwrap();
        let mut buf = [0; 100];
        let n = logger.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"<CALL:6>DL1ABC <EOR>");
        drop(logger);
        let e = send_qso(&to, "x").await.unwrap_err();
        assert!(e.contains("no program listens"), "{e}");
        assert!(send_qso("no port", "x").await.is_err());
    }
}
