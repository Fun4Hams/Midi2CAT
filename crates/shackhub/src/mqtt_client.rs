// SPDX-License-Identifier: GPL-3.0-or-later
//! MQTT endpoint: publishes actions, subscribes to topics for feedback.
//!
//! Incoming topic `a/b/c` on endpoint `shack` becomes the state key
//! `mqtt.shack.a.b.c`; JSON payloads are flattened below it. Setting a
//! key `mqtt.shack.a.b.c` publishes to `a/b/c`.
//!
//! With a `bridge` section the endpoint also mirrors the state store
//! (published by the engine) and turns messages on `<topic>/set/...` into
//! commands; `<topic>/status` is `online`, or `offline` via the last will.

use crate::endpoint_util::{parse_payload, Reporter};
use crate::runtime::{EndpointCmd, Event};
use rumqttc::{AsyncClient, Event as MqttEvent, LastWill, MqttOptions, Packet, QoS};
use shackhub_core::config::MqttBridge;
use shackhub_core::state::Value;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub struct MqttSettings {
    pub url: String,
    pub client_id: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub subscribe: Vec<String>,
    pub bridge: Option<MqttBridge>,
}

/// A bridge command: the state key and the value of a message on
/// `<topic>/set/...`. Only plain values are taken.
pub fn bridge_command(b: &MqttBridge, topic: &str, payload: &str) -> Option<(String, Value)> {
    let key = b.command_key(topic)?;
    let value = parse_payload(payload)
        .into_iter()
        .find(|(sub, _)| sub.is_empty())?
        .1;
    Some((key, value))
}

pub fn host_port(url: &str) -> (String, u16) {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let rest = rest.trim_end_matches('/');
    match rest.rsplit_once(':') {
        Some((h, p)) => (h.to_string(), p.parse().unwrap_or(1883)),
        None => (rest.to_string(), 1883),
    }
}

pub fn topic_to_key(topic: &str) -> String {
    topic.trim_matches('/').replace('/', ".")
}

pub async fn run(
    name: String,
    cfg: MqttSettings,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "mqtt", events);
    let (host, port) = host_port(&cfg.url);
    let id = cfg
        .client_id
        .clone()
        .unwrap_or_else(|| format!("shackhub-{}", std::process::id()));
    let mut opts = MqttOptions::new(id, host, port);
    opts.set_keep_alive(Duration::from_secs(15));
    if let (Some(u), Some(p)) = (&cfg.username, &cfg.password) {
        opts.set_credentials(u, p);
    }
    if let Some(b) = &cfg.bridge {
        opts.set_last_will(LastWill::new(
            b.status_topic(),
            "offline",
            QoS::AtLeastOnce,
            true,
        ));
    }
    let (client, mut eventloop) = AsyncClient::new(opts, 100);
    let mut connected = false;
    loop {
        tokio::select! {
            ev = eventloop.poll() => match ev {
                Ok(MqttEvent::Incoming(Packet::ConnAck(_))) => {
                    connected = true;
                    rep.log(format!("connected to {}", cfg.url));
                    for t in &cfg.subscribe {
                        if let Err(e) = client.subscribe(t, QoS::AtMostOnce).await {
                            rep.log(format!("subscribe {t}: {e}"));
                        }
                    }
                    if let Some(b) = &cfg.bridge {
                        if let Err(e) = client.subscribe(b.command_filter(), QoS::AtLeastOnce).await {
                            rep.log(format!("subscribe {}: {e}", b.command_filter()));
                        }
                        let _ = client.try_publish(b.status_topic(), QoS::AtLeastOnce, true, "online");
                        let _ = rep.events.send(Event::BridgeUp(name.clone()));
                    }
                }
                Ok(MqttEvent::Incoming(Packet::Publish(p))) => {
                    let text = String::from_utf8_lossy(&p.payload).to_string();
                    rep.traffic(format!("<- {} {}", p.topic, text));
                    if let Some(b) = &cfg.bridge {
                        if b.command_key(&p.topic).is_some() {
                            match bridge_command(b, &p.topic, &text) {
                                Some((key, value)) => {
                                    let _ = rep.events.send(Event::Remote {
                                        endpoint: name.clone(),
                                        key,
                                        value,
                                    });
                                }
                                None => rep.log(format!("{}: payload must be a plain value", p.topic)),
                            }
                            continue;
                        }
                    }
                    let base = topic_to_key(&p.topic);
                    for (sub, value) in parse_payload(&text) {
                        rep.state(&format!("{base}{sub}"), value);
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    if connected {
                        rep.log(format!("connection lost: {e}"));
                    } else {
                        rep.log(format!("cannot connect to {}: {e}", cfg.url));
                    }
                    connected = false;
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            },
            c = cmds.recv() => {
                let Some(c) = c else { return };
                let (topic, payload, retain) = match c {
                    EndpointCmd::Publish { topic, payload, retain } => (topic, payload, retain),
                    EndpointCmd::Set { key, value } => match rep.suffix(&key) {
                        Some(s) => (s.replace('.', "/"), value.to_string(), false),
                        None => continue,
                    },
                    EndpointCmd::Raw(r) => match r.split_once(' ') {
                        Some((t, p)) => (t.to_string(), p.to_string(), false),
                        None => continue,
                    },
                    EndpointCmd::Http { .. } | EndpointCmd::Observe { .. } | EndpointCmd::Wavelog(_) | EndpointCmd::Spot(_) | EndpointCmd::Talk(_) => continue,
                };
                rep.traffic(format!("-> {topic} {payload}"));
                if let Err(e) = client.try_publish(topic, QoS::AtLeastOnce, retain, payload) {
                    rep.log(format!("publish failed: {e}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_topics() {
        assert_eq!(
            host_port("mqtt://192.168.1.10:1884"),
            ("192.168.1.10".into(), 1884)
        );
        assert_eq!(host_port("mqtt://broker"), ("broker".into(), 1883));
        assert_eq!(topic_to_key("shack/antenna/state"), "shack.antenna.state");
    }

    #[test]
    fn bridge_commands() {
        let b: MqttBridge = serde_json::from_str(r#"{"topic":"m2c"}"#).unwrap();
        assert_eq!(
            bridge_command(&b, "m2c/set/radio/sdr/rx1/vfo/a/freq", "7074000"),
            Some((
                "radio.sdr.rx1.vfo.a.freq".into(),
                Value::Number(7_074_000.0)
            ))
        );
        assert_eq!(
            bridge_command(&b, "m2c/set/radio/sdr/tx/ptt", "ON"),
            Some(("radio.sdr.tx.ptt".into(), Value::Bool(true)))
        );
        assert_eq!(bridge_command(&b, "m2c/radio/sdr/tx/ptt", "ON"), None);
        assert_eq!(bridge_command(&b, "m2c/set/radio/x", r#"{"a":1}"#), None);
    }
}
