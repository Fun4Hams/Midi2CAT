// SPDX-License-Identifier: GPL-3.0-or-later
//! Behringer X-Touch over Ethernet ("Xctl" mode).
//!
//! The X-Touch sends MIDI bytes in UDP datagrams to the host's port 10111
//! and pings every 2 s with `F0 00 20 32 58 54 00 F7`. The host must answer
//! with `F0 00 00 66 14 00 F7` (at least every 8 s), otherwise the device
//! shows "MIDI: No Link". Messages to the device go back to the address
//! and port the pings come from.

use crate::runtime::{Event, Outputs, SurfaceOut};
use midi2cat_core::midi::MidiMessage;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub const DEFAULT_PORT: u16 = 10111;
const PING: &[u8] = &[0xF0, 0x00, 0x20, 0x32, 0x58, 0x54, 0x00, 0xF7];
const PING_REPLY: &[u8] = &[0xF0, 0x00, 0x00, 0x66, 0x14, 0x00, 0xF7];
const LINK_TIMEOUT: Duration = Duration::from_secs(6);

/// Split a datagram into MIDI messages (running status is not used by the
/// X-Touch, but several messages may share one datagram).
pub fn split_messages(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let status = data[i];
        let len = match status {
            0xF0 => data[i..]
                .iter()
                .position(|&b| b == 0xF7)
                .map(|p| p + 1)
                .unwrap_or(data.len() - i),
            0x80..=0xBF | 0xE0..=0xEF => 3,
            0xC0..=0xDF => 2,
            _ => 1,
        };
        let end = (i + len).min(data.len());
        if status >= 0x80 {
            out.push(&data[i..end]);
        }
        i = end;
    }
    out
}

/// This computer's IP address on the route to `ip` (no packet is sent),
/// which is what the X-Touch must be given as its host address.
pub fn local_address_towards(ip: &str) -> Option<String> {
    let target: IpAddr = ip.trim().parse().ok()?;
    let s = UdpSocket::bind(if target.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .ok()?;
    s.connect((target, 10111)).ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

pub fn run(
    name: String,
    device: String,
    port: u16,
    tx: UnboundedSender<Event>,
    outputs: Outputs,
    stop: Arc<AtomicBool>,
) {
    let log = |s: String| {
        let _ = tx.send(Event::Log(format!("surface {name}: {s}")));
    };
    let device_ip: IpAddr = match device.parse() {
        Ok(ip) => ip,
        Err(_) => {
            log(format!("'{device}' is not an IP address"));
            return;
        }
    };
    let socket = match UdpSocket::bind(("0.0.0.0", port)) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            log(format!("cannot listen on UDP port {port}: {e}"));
            return;
        }
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(200)));
    let waiting = || {
        let host =
            local_address_towards(&device).unwrap_or_else(|| "this computer's address".into());
        format!(
            "waiting for packets from the X-Touch at {device}: put it in Xctl mode and set its host (DST) address to {host}, port {port}"
        )
    };
    log(waiting());
    let mut peer: Option<SocketAddr> = None;
    let mut last_seen = Instant::now();
    let mut buf = [0u8; 2048];
    loop {
        match socket.recv_from(&mut buf) {
            Ok((n, src)) if src.ip() == device_ip => {
                last_seen = Instant::now();
                let data = &buf[..n];
                if peer != Some(src) {
                    peer = Some(src);
                    outputs
                        .lock()
                        .unwrap()
                        .insert(name.clone(), SurfaceOut::Udp(socket.clone(), src));
                    log(format!("connected ({src})"));
                    if data == PING {
                        // answer the handshake before the state arrives
                        let _ = socket.send_to(PING_REPLY, src);
                    }
                    let _ = tx.send(Event::SurfaceUp(name.clone()));
                }
                if data == PING {
                    let _ = socket.send_to(PING_REPLY, src);
                    continue;
                }
                for m in split_messages(data) {
                    if let Some(msg) = MidiMessage::parse(m) {
                        let _ = tx.send(Event::Midi {
                            surface: name.clone(),
                            msg,
                        });
                    }
                }
            }
            Ok(_) => {} // someone else
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                log(format!("UDP error: {e}"));
                std::thread::sleep(Duration::from_secs(1));
            }
        }
        if peer.is_some() && last_seen.elapsed() > LINK_TIMEOUT {
            peer = None;
            outputs.lock().unwrap().remove(&name);
            log(format!(
                "link lost: no packets for {} s; {}",
                LINK_TIMEOUT.as_secs(),
                waiting()
            ));
        }
        if stop.load(Ordering::Relaxed) || tx.is_closed() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_datagrams() {
        let d = [
            0x90, 0x10, 0x7F, 0xF0, 0x00, 0x20, 0xF7, 0xE0, 0x00, 0x40, 0xD0, 0x15,
        ];
        let parts = split_messages(&d);
        assert_eq!(parts, vec![&d[0..3], &d[3..7], &d[7..10], &d[10..12]]);
    }

    #[test]
    fn local_address_for_loopback() {
        assert_eq!(
            local_address_towards("127.0.0.1").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(local_address_towards("not an ip"), None);
    }
}
