// SPDX-License-Identifier: GPL-3.0-or-later
//! TCI client: WebSocket connection with automatic reconnect and
//! coalescing of outgoing parameter changes.

use crate::mic::Line;
use crate::runtime::{EndpointCmd, Event};
use futures_util::{SinkExt, StreamExt};
use shackhub_core::audio::TxRequest;
use shackhub_core::commands::CommandSpec;
use shackhub_core::tci::TciCodec;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message;

pub async fn run(
    name: String,
    url: String,
    commands: Vec<CommandSpec>,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let mut backoff = Duration::from_millis(500);
    loop {
        let log = |s: String| {
            let _ = events.send(Event::Log(format!("[{name}] {s}")));
        };
        match tokio_tungstenite::connect_async(url.as_str()).await {
            Err(e) => {
                log(format!(
                    "cannot connect to {url}: {e}; retrying in {:.1} s",
                    backoff.as_secs_f64()
                ));
                // Drop commands queued while offline: they would be stale.
                while cmds.try_recv().is_ok() {}
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(5));
                continue;
            }
            Ok((ws, _)) => {
                backoff = Duration::from_millis(500);
                log(format!("connected to {url}"));
                let mut codec = TciCodec::with_commands(&name, &commands)
                    .unwrap_or_else(|_| TciCodec::new(&name));
                let (mut tx, mut rx) = ws.split();
                // The microphone on air.
                let mut talk: Option<Line> = None;
                loop {
                    tokio::select! {
                        msg = rx.next() => {
                            let text = match msg {
                                Some(Ok(Message::Text(t))) => t.to_string(),
                                Some(Ok(Message::Close(_))) | None => break,
                                Some(Ok(Message::Binary(b))) => {
                                    // The radio sets the pace of the
                                    // transmit audio.
                                    if let (Some(line), Some(r)) = (&talk, TxRequest::parse(&b)) {
                                        if tx.send(Message::binary(line.answer(&r))).await.is_err() { break; }
                                    }
                                    continue;
                                }
                                Some(Ok(_)) => continue,
                                Some(Err(e)) => { log(format!("connection error: {e}")); break; }
                            };
                            let _ = events.send(Event::Traffic(format!("[{name}] <- {text}")));
                            for (key, value) in codec.decode(&text) {
                                let ready = key.ends_with(".info.ready");
                                let _ = events.send(Event::State { key, value });
                                if ready {
                                    for c in codec.on_ready() {
                                        if tx.send(Message::text(c)).await.is_err() { break; }
                                    }
                                }
                            }
                        }
                        first = cmds.recv() => {
                            let Some(first) = first else { return };
                            // Coalesce: take everything queued, keep the newest value per key.
                            let mut batch = vec![first];
                            while let Ok(c) = cmds.try_recv() {
                                batch.push(c);
                            }
                            let lines = coalesce_talk(&codec, batch, &mut talk);
                            let mut failed = false;
                            for line in lines {
                                let _ = events.send(Event::Traffic(format!("[{name}] -> {line}")));
                                if tx.send(Message::text(line)).await.is_err() {
                                    failed = true;
                                    break;
                                }
                            }
                            if failed { break; }
                        }
                    }
                }
                log("disconnected".into());
                tokio::time::sleep(backoff).await;
            }
        }
    }
}

/// Like `coalesce`. PTT for a microphone asks the radio to take the audio
/// from this connection.
fn coalesce_talk(
    codec: &TciCodec,
    mut batch: Vec<EndpointCmd>,
    talk: &mut Option<Line>,
) -> Vec<String> {
    let mut new = None;
    batch.retain_mut(|c| match c {
        EndpointCmd::Talk(line) => {
            new = Some(line.clone());
            false
        }
        _ => true,
    });
    let mut out = coalesce(codec, batch);
    if let Some(at) = out.iter().position(|l| l == PTT) {
        *talk = new;
        if talk.is_some() {
            out[at] = "TRX:0,true,tci;".into();
            // Speech needs no more. Counts for this connection only.
            out.insert(at, "AUDIO_STREAM_CHANNELS:1;".into());
        }
    }
    out
}

const PTT: &str = "TRX:0,true;";

/// Encode a batch of commands, keeping only the newest value per key while
/// preserving the order of first appearance.
pub fn coalesce(codec: &TciCodec, batch: Vec<EndpointCmd>) -> Vec<String> {
    let b = crate::endpoint_util::coalesce(batch);
    let mut out: Vec<String> = b
        .sets
        .iter()
        .filter_map(|(k, v)| codec.encode(k, v))
        .collect();
    out.extend(
        b.raws
            .into_iter()
            .map(|r| if r.ends_with(';') { r } else { format!("{r};") }),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use shackhub_core::state::Value;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn coalescing_keeps_newest() {
        let codec = TciCodec::new("sdr");
        let batch = (0..10)
            .map(|i| EndpointCmd::Set {
                key: "radio.sdr.rx1.vfo.a.freq".into(),
                value: Value::Number(7_000_000.0 + i as f64),
            })
            .chain([EndpointCmd::Set {
                key: "radio.sdr.rx1.nr".into(),
                value: Value::Bool(true),
            }])
            .collect();
        assert_eq!(
            coalesce(&codec, batch),
            vec!["VFO:0,0,7000009;", "RX_NR_ENABLE:0,true;"]
        );
    }

    #[test]
    fn ptt_with_and_without_a_microphone() {
        let codec = TciCodec::new("sdr");
        let set = |on| EndpointCmd::Set {
            key: "radio.sdr.tx.ptt".into(),
            value: Value::Bool(on),
        };
        let mut talk = None;
        let mic = EndpointCmd::Talk(Line::default());
        assert_eq!(
            coalesce_talk(&codec, vec![mic, set(true)], &mut talk),
            ["AUDIO_STREAM_CHANNELS:1;", "TRX:0,true,tci;"]
        );
        assert!(talk.is_some());
        assert_eq!(
            coalesce_talk(&codec, vec![set(false)], &mut talk),
            ["TRX:0,false;"]
        );
        // Somebody else's PTT: the radio's own microphone.
        assert_eq!(coalesce_talk(&codec, vec![set(true)], &mut talk), [PTT]);
        assert!(talk.is_none());
        // Pressed and released at once.
        let mic = EndpointCmd::Talk(Line::default());
        assert_eq!(
            coalesce_talk(&codec, vec![mic, set(true), set(false)], &mut talk),
            ["TRX:0,false;"]
        );
    }

    /// A tiny TCI server: announces itself, then records what it receives.
    #[tokio::test]
    async fn talks_to_simulated_tci_server() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (got_tx, mut got_rx) = unbounded_channel::<String>();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            ws.send(Message::text("protocol:Thetis,1.6;device:ANAN;"))
                .await
                .unwrap();
            ws.send(Message::text("vfo:0,0,7074000;modulation:0,usb;ready;"))
                .await
                .unwrap();
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Text(t) = m {
                    got_tx.send(t.to_string()).unwrap();
                }
            }
        });

        let (cmd_tx, cmd_rx) = unbounded_channel();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        tokio::spawn(run(
            "sdr".into(),
            format!("ws://{addr}"),
            Vec::new(),
            cmd_rx,
            ev_tx,
        ));

        // State arrives from the server.
        let mut saw_vfo = false;
        let mut saw_ready = false;
        while !(saw_vfo && saw_ready) {
            match tokio::time::timeout(Duration::from_secs(5), ev_rx.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::State { key, value } if key == "radio.sdr.rx1.vfo.a.freq" => {
                    assert_eq!(value, Value::Number(7_074_000.0));
                    saw_vfo = true;
                }
                Event::State { key, .. } if key == "radio.sdr.info.ready" => saw_ready = true,
                _ => {}
            }
        }

        // After READY the client enables meters.
        assert_eq!(got_rx.recv().await.unwrap(), "RX_SENSORS_ENABLE:true,100;");
        assert_eq!(got_rx.recv().await.unwrap(), "TX_SENSORS_ENABLE:true,100;");

        // A burst of frequency changes: the last one must arrive.
        for i in 1..=200 {
            cmd_tx
                .send(EndpointCmd::Set {
                    key: "radio.sdr.rx1.vfo.a.freq".into(),
                    value: Value::Number(7_074_000.0 + 10.0 * i as f64),
                })
                .unwrap();
        }
        let mut last = String::new();
        let mut count = 0;
        while last != "VFO:0,0,7076000;" {
            last = tokio::time::timeout(Duration::from_secs(5), got_rx.recv())
                .await
                .unwrap()
                .unwrap();
            count += 1;
        }
        assert!(count <= 200);
    }
}
