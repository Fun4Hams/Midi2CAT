// SPDX-License-Identifier: GPL-3.0-or-later
//! Fetches a receiver's signal over TCI for the spectrum on web panels: a
//! connection of its own, open only while a page shows it.

use futures_util::{SinkExt, StreamExt};
use shackhub_core::spectrum::{Analyzer, IqFrame, Row};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::Message;

/// The address of the TCI server and the receiver, from 0.
type Source = (String, u32);

/// The streams that run now, shared by all pages that show the same one.
#[derive(Clone, Default)]
pub struct Streams(Arc<Mutex<HashMap<Source, Stream>>>);

struct Stream {
    rows: broadcast::Sender<Arc<Row>>,
    says: watch::Receiver<&'static str>,
}

pub struct Watching {
    /// Slow readers miss rows instead of falling behind.
    pub rows: broadcast::Receiver<Arc<Row>>,
    /// Why there are no rows; empty while they come.
    pub says: watch::Receiver<&'static str>,
}

const CONNECTING: &str = "Waiting for the radio's signal";
const NO_CONNECTION: &str = "Can't connect to the radio's TCI server";
const NO_SIGNAL: &str =
    "The radio sends no signal data (IQ) over TCI. Is it switched on, and does its software support it?";
const NO_CENTER: &str = "The radio doesn't say where its signal data belongs (TCI: dds)";

impl Streams {
    pub fn watch(&self, url: &str, receiver: u32) -> Watching {
        let mut all = self.0.lock().unwrap();
        let source = (url.to_string(), receiver);
        let s = all.entry(source.clone()).or_insert_with(|| {
            let (rows, _) = broadcast::channel(2);
            let (says_tx, says) = watch::channel(CONNECTING);
            tokio::spawn(run(self.clone(), source, rows.clone(), says_tx));
            Stream { rows, says }
        });
        Watching {
            rows: s.rows.subscribe(),
            says: s.says.clone(),
        }
    }

    /// Forget the stream if nobody watches any more.
    fn unwatched(&self, source: &Source) -> bool {
        let mut all = self.0.lock().unwrap();
        let idle = all.get(source).is_none_or(|s| s.rows.receiver_count() == 0);
        if idle {
            all.remove(source);
        }
        idle
    }
}

async fn run(
    streams: Streams,
    source: Source,
    rows: broadcast::Sender<Arc<Row>>,
    says: watch::Sender<&'static str>,
) {
    let say = |s: &'static str| {
        says.send_if_modified(|now| std::mem::replace(now, s) != s);
    };
    let (url, receiver) = &source;
    while !streams.unwatched(&source) {
        let connect = tokio_tungstenite::connect_async(url.as_str());
        let Ok(Ok((ws, _))) = timeout(Duration::from_secs(5), connect).await else {
            say(NO_CONNECTION);
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        let (mut tx, mut rx) = ws.split();
        let start = format!("iq_start:{receiver};");
        let mut asked: Option<Instant> = None;
        let mut heard = Instant::now();
        let mut center: Option<f64> = None;
        let mut analyzer: Option<Analyzer> = None;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                msg = rx.next() => match msg {
                    Some(Ok(Message::Text(t))) => {
                        for c in t.split(';') {
                            let (name, args) = c.trim().split_once(':').unwrap_or((c.trim(), ""));
                            if name.eq_ignore_ascii_case("dds") {
                                if let Some(hz) = dds(args, *receiver) {
                                    center = Some(hz);
                                }
                            } else if name.eq_ignore_ascii_case("ready") && asked.is_none() {
                                asked = Some(Instant::now());
                                if tx.send(Message::text(start.clone())).await.is_err() { break; }
                            }
                        }
                    }
                    Some(Ok(Message::Binary(b))) => {
                        let Some(f) = IqFrame::parse(&b).filter(|f| f.receiver == *receiver) else {
                            continue;
                        };
                        heard = Instant::now();
                        let Some(center) = center else {
                            say(NO_CENTER);
                            continue;
                        };
                        if analyzer.as_ref().is_none_or(|a| a.rate() != f.rate) {
                            analyzer = Some(Analyzer::new(f.rate));
                        }
                        let a = analyzer.as_mut().expect("just set");
                        if let Some(row) = a.push(f.samples(), center) {
                            say("");
                            let _ = rows.send(Arc::new(row));
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                },
                _ = tick.tick() => {
                    if streams.unwatched(&source) {
                        let _ = tx.send(Message::text(format!("iq_stop:{receiver};"))).await;
                        let _ = tx.close().await;
                        // Read on until the radio has closed too. Leaving with
                        // unread data resets the connection, and the stop
                        // could get lost (seen on Windows).
                        let end = async { while let Some(Ok(_)) = rx.next().await {} };
                        let _ = timeout(Duration::from_secs(1), end).await;
                        return;
                    }
                    let quiet = heard.elapsed() > Duration::from_secs(4);
                    if quiet {
                        say(NO_SIGNAL);
                    }
                    // Again once in a while: the radio may have been off.
                    // Some servers never say that they are ready.
                    let due = match asked {
                        None => heard.elapsed() > Duration::from_secs(2),
                        Some(at) => quiet && at.elapsed() > Duration::from_secs(5),
                    };
                    if due {
                        asked = Some(Instant::now());
                        if tx.send(Message::text(start.clone())).await.is_err() { break; }
                    }
                }
            }
        }
        say(NO_CONNECTION);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// `<receiver>,<Hz>` of a `dds` message, if it is about this receiver.
fn dds(args: &str, receiver: u32) -> Option<f64> {
    let (rx, hz) = args.split_once(',')?;
    let hz: f64 = hz.trim().parse().ok()?;
    (rx.trim().parse() == Ok(receiver) && hz.is_finite()).then_some(hz)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(receiver: u32, n: usize) -> Message {
        let mut f = Vec::new();
        for w in [receiver, 48_000, 3, 0, 0, n as u32 * 2, 0, 2] {
            f.extend(w.to_le_bytes());
        }
        f.resize(64, 0);
        for _ in 0..n {
            f.extend(0.1f32.to_le_bytes());
            f.extend(0f32.to_le_bytes());
        }
        Message::binary(f)
    }

    #[tokio::test]
    async fn streams_only_while_someone_watches() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let radio = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            ws.send(Message::text("dds:0,7000000;DDS:1,14100000;ready;"))
                .await
                .unwrap();
            let mut heard = Vec::new();
            loop {
                match timeout(Duration::from_millis(20), ws.next()).await {
                    Err(_) if heard.is_empty() => {}
                    Err(_) => {
                        for rx in [0, 1] {
                            let _ = ws.send(frame(rx, 1024)).await;
                        }
                    }
                    Ok(Some(Ok(Message::Text(t)))) => heard.push(t.to_string()),
                    Ok(_) => return heard,
                }
            }
        });
        let streams = Streams::default();
        let mut a = streams.watch(&url, 1);
        let mut b = streams.watch(&url, 1);
        let row = timeout(Duration::from_secs(5), a.rows.recv()).await;
        assert_eq!(row.unwrap().unwrap().center, 14_100_000.0);
        assert_eq!(*a.says.borrow(), "");
        drop(a);
        // The second one still gets rows.
        tokio::time::sleep(Duration::from_millis(700)).await;
        while b.rows.try_recv().is_ok() {}
        assert!(timeout(Duration::from_secs(2), b.rows.recv()).await.is_ok());
        drop(b);
        let heard = timeout(Duration::from_secs(3), radio)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(heard, ["iq_start:1;", "iq_stop:1;"]);
        assert!(streams.0.lock().unwrap().is_empty());
    }
}
