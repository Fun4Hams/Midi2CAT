// SPDX-License-Identifier: GPL-3.0-or-later
//! Listens for N1MM Logger+ / DXLog.net UDP broadcasts. Read only: sets to
//! this endpoint are ignored. Keys are listed in `shackhub_core::logger`.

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
    for addr in listen {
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
