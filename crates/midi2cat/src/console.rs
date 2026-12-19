// SPDX-License-Identifier: GPL-3.0-or-later
//! `--verbose` output. A terminal can be much slower than a radio that
//! streams meters, so lines go through a bounded queue to a writer thread;
//! when it falls behind, lines are dropped (and counted) instead of holding
//! up the bridge. Meter traffic is left out unless `--meters` is given.

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::OnceLock;
use std::time::Duration;

static TX: OnceLock<SyncSender<String>> = OnceLock::new();
static DROPPED: AtomicU64 = AtomicU64::new(0);
static METERS: AtomicBool = AtomicBool::new(false);
static START: OnceLock<std::time::Instant> = OnceLock::new();

pub fn start(show_meters: bool) {
    METERS.store(show_meters, Ordering::Relaxed);
    START.get_or_init(std::time::Instant::now);
    let (tx, rx) = sync_channel::<String>(2000);
    if TX.set(tx).is_err() {
        return;
    }
    std::thread::spawn(move || {
        let mut out = std::io::BufWriter::new(std::io::stdout());
        loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(line) => {
                    let _ = writeln!(out, "{line}");
                    while let Ok(l) = rx.try_recv() {
                        let _ = writeln!(out, "{l}");
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => return,
            }
            let n = DROPPED.swap(0, Ordering::Relaxed);
            if n > 0 {
                let _ = writeln!(out, "… {n} lines skipped (terminal too slow)");
            }
            let _ = out.flush();
        }
    });
}

/// Print a line if `--verbose` is on; never blocks.
pub fn line(s: impl Into<String>) {
    let Some(tx) = TX.get() else { return };
    let s = s.into();
    if !METERS.load(Ordering::Relaxed) && is_meter(&s) {
        return;
    }
    // Seconds since start, so timing problems can be read from a log.
    let t = START
        .get()
        .map(|t| t.elapsed().as_secs_f64())
        .unwrap_or(0.0);
    if let Err(TrySendError::Full(_)) = tx.try_send(format!("{t:9.3} {s}")) {
        DROPPED.fetch_add(1, Ordering::Relaxed);
    }
}

/// Meter readings and their protocol messages, which arrive many times a
/// second.
fn is_meter(s: &str) -> bool {
    const MARKERS: &[&str] = &[
        ".meter.",
        "sensors",
        "rx_smeter",
        "tx_power",
        "tx_swr",
        "<- ZZSM",
        "<- ZZRM",
        "<- SM0",
        "<- RM",
        "-> ZZFA;ZZSM0;ZZTX;",
        "-> FA;SM0;TX;",
        "-> FA;SM0;IF;",
        "cc        90 ",
        "chan-at",
    ];
    MARKERS.iter().any(|m| s.contains(m))
}

#[cfg(test)]
mod tests {
    #[test]
    fn meters_are_recognised() {
        assert!(super::is_meter(
            "[thetis] <- rx_channel_sensors_ex:0,0,-93.5,-95,-90;"
        ));
        assert!(super::is_meter("STATE radio.thetis.rx1.meter.s = -93.5"));
        assert!(!super::is_meter("[thetis] -> VFO:0,0,14074010;"));
    }
}
