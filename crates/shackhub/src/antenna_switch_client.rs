// SPDX-License-Identifier: GPL-3.0-or-later
//! Antenna switch over MQTT or HTTP (`shackhub_core::switch_box`).
//!
//! `port.<n>.ant` asks for an antenna (0 = none), `port.<n>.at` is where the
//! port is: as the switch reports it, or, if it reports nothing, as soon as
//! the command went out.

use crate::endpoint_util::{drain, Reporter};
use crate::runtime::{EndpointCmd, Event};
use rumqttc::{AsyncClient, Event as MqttEvent, MqttOptions, Packet, QoS};
use shackhub_core::config::AntennaSwitch;
use shackhub_core::state::Value;
use shackhub_core::switch_box::{fill, port_of, read, Ports};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

struct Switch {
    cfg: AntennaSwitch,
    rep: Reporter,
    ports: Ports,
}

impl Switch {
    fn count(&self) -> usize {
        self.cfg.ports.len()
    }

    fn is_at(&mut self, port: usize, antenna: usize) {
        self.ports.set(port, Some(antenna));
        self.rep
            .state(&format!("port.{port}.at"), Value::Number(antenna as f64));
    }

    /// What to switch now: port and antenna.
    fn wanted(&self, sets: Vec<(String, Value)>) -> Vec<(usize, usize)> {
        let one = |(key, value): (String, Value)| {
            let suffix = self.rep.suffix(&key)?;
            let Some(port) = port_of(suffix, self.count()) else {
                self.rep.log(format!("{suffix} can't be set"));
                return None;
            };
            let n = value.to_string().parse::<usize>().ok();
            let Some(antenna) = n.filter(|n| *n <= self.cfg.antennas.len()) else {
                self.rep.log(format!("there is no antenna '{value}'"));
                return None;
            };
            Some((port, antenna))
        };
        sets.into_iter().filter_map(one).collect()
    }

    fn free(&self, port: usize, antenna: usize) -> bool {
        let Some(other) = self.ports.taken(port, antenna) else {
            return true;
        };
        let name = &self.cfg.antennas[antenna - 1];
        self.rep.log(format!(
            "port {port}: {name} is in use on port {other}, not switched"
        ));
        false
    }

    /// Topic or path, and payload.
    fn command(&self, port: usize, antenna: usize, url: bool) -> (String, Option<String>) {
        let names = &self.cfg.antennas;
        let what = fill(&self.cfg.set, port, antenna, names, url);
        let payload = self.cfg.payload.as_ref();
        (what, payload.map(|p| fill(p, port, antenna, names, false)))
    }

    /// Where each port reports: topic or path, by port.
    fn sources(&self) -> Vec<(String, usize)> {
        let names = &self.cfg.antennas;
        let state = self.cfg.state.iter();
        state
            .flat_map(|s| (1..=self.count()).map(|p| (fill(s, p, 0, names, false), p)))
            .collect()
    }

    fn report(&mut self, sources: &[(String, usize)], from: &str, text: &str) {
        self.rep.traffic(format!("<- {from} {text}"));
        for (_, port) in sources.iter().filter(|(s, _)| s == from) {
            let json = self.cfg.json.as_deref();
            match read(text, json, *port, &self.cfg.antennas) {
                Some(antenna) => self.is_at(*port, antenna),
                None => self
                    .rep
                    .traffic(format!("no antenna for port {port} in it")),
            }
        }
    }
}

pub async fn run(
    name: String,
    cfg: AntennaSwitch,
    cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    for (i, a) in cfg.antennas.iter().enumerate() {
        rep.state(&format!("antenna.{}", i + 1), Value::Text(a.clone()));
    }
    let sw = Switch {
        ports: Ports::new(cfg.ports.len(), cfg.shared),
        cfg,
        rep,
    };
    if sw.cfg.is_mqtt() {
        mqtt(sw, cmds).await
    } else {
        http(sw, cmds).await
    }
}

async fn mqtt(mut sw: Switch, mut cmds: UnboundedReceiver<EndpointCmd>) {
    let (host, port) = crate::mqtt_client::host_port(&sw.cfg.url);
    let id = format!("shackhub-{}-{}", std::process::id(), sw.rep.name);
    let mut opts = MqttOptions::new(id, host, port);
    opts.set_keep_alive(Duration::from_secs(15));
    if let (Some(u), Some(p)) = (&sw.cfg.username, &sw.cfg.password) {
        opts.set_credentials(u, p);
    }
    let (client, mut eventloop) = AsyncClient::new(opts, 100);
    let sources = sw.sources();
    let mut topics: Vec<&String> = sources.iter().map(|(t, _)| t).collect();
    topics.dedup();
    let mut connected = false;
    loop {
        tokio::select! {
            ev = eventloop.poll() => match ev {
                Ok(MqttEvent::Incoming(Packet::ConnAck(_))) => {
                    connected = true;
                    sw.rep.log(format!("connected to {}", sw.cfg.url));
                    for t in &topics {
                        if let Err(e) = client.try_subscribe(t.as_str(), QoS::AtLeastOnce) {
                            sw.rep.log(format!("subscribe {t}: {e}"));
                        }
                    }
                }
                Ok(MqttEvent::Incoming(Packet::Publish(p))) => {
                    let text = String::from_utf8_lossy(&p.payload).to_string();
                    sw.report(&sources, &p.topic, &text);
                }
                Ok(_) => {}
                Err(e) => {
                    let what = if connected { "connection lost".into() } else { format!("cannot connect to {}", sw.cfg.url) };
                    sw.rep.log(format!("{what}: {e}"));
                    connected = false;
                    // Never switch later, when nobody expects it any more.
                    eventloop.pending.clear();
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
            },
            c = cmds.recv() => {
                if c.is_none() { return }
                for (port, antenna) in sw.wanted(drain(c, &mut cmds).sets) {
                    if !connected {
                        sw.rep.log(format!("port {port} not switched: cannot connect to {}", sw.cfg.url));
                        continue;
                    }
                    if !sw.free(port, antenna) { continue }
                    let (topic, payload) = sw.command(port, antenna, false);
                    let payload = payload.unwrap_or_else(|| antenna.to_string());
                    sw.rep.traffic(format!("-> {topic} {payload}"));
                    if let Err(e) = client.try_publish(topic, QoS::AtLeastOnce, false, payload) {
                        sw.rep.log(format!("publish failed: {e}"));
                    } else if sources.is_empty() {
                        sw.is_at(port, antenna);
                    } else {
                        sw.ports.set(port, Some(antenna));
                    }
                }
            }
        }
    }
}

async fn http(mut sw: Switch, mut cmds: UnboundedReceiver<EndpointCmd>) {
    crate::endpoint_util::ensure_tls();
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
    {
        Ok(c) => c,
        Err(e) => return sw.rep.log(format!("HTTP client: {e}")),
    };
    let sources = sw.sources();
    // Often one document has all ports.
    let mut paths: Vec<String> = sources.iter().map(|(p, _)| p.clone()).collect();
    paths.dedup();
    let mut up = None;
    if paths.is_empty() {
        sw.rep.log(format!("ready: {}", sw.cfg.url));
    }
    let mut poll = tokio::time::interval(Duration::from_millis(sw.cfg.poll_ms.max(200)));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = poll.tick(), if !paths.is_empty() => {
                for path in &paths {
                    match ask(&client, &sw, path, None).await {
                        Ok(text) => {
                            sw.report(&sources, path, &text);
                            works(&sw, &mut up);
                        }
                        Err(e) => {
                            failed(&sw, &mut up, &e, false);
                            break;
                        }
                    }
                }
            }
            c = cmds.recv() => {
                if c.is_none() { return }
                // One after the other: disconnect before connect.
                for (port, antenna) in sw.wanted(drain(c, &mut cmds).sets) {
                    if !sw.free(port, antenna) { continue }
                    let (path, payload) = sw.command(port, antenna, true);
                    let before = sw.ports.get(port);
                    sw.ports.set(port, Some(antenna));
                    match ask(&client, &sw, &path, payload).await {
                        Ok(_) => {
                            works(&sw, &mut up);
                            if sources.is_empty() {
                                sw.is_at(port, antenna);
                            }
                        }
                        Err(e) => {
                            // It stays the port's antenna for the others.
                            sw.ports.set(port, before);
                            failed(&sw, &mut up, &e, true);
                        }
                    }
                }
                poll.reset_immediately();
            }
        }
    }
}

fn works(sw: &Switch, up: &mut Option<bool>) {
    if *up != Some(true) {
        sw.rep.log(format!("connected to {}", sw.cfg.url));
    }
    *up = Some(true);
}

/// Failed polls are logged once, until it works again.
fn failed(sw: &Switch, up: &mut Option<bool>, why: &str, always: bool) {
    if *up != Some(false) || always {
        sw.rep.log(format!("request failed: {why}"));
    }
    *up = Some(false);
}

/// GET, or POST with a payload.
async fn ask(
    client: &reqwest::Client,
    sw: &Switch,
    path: &str,
    payload: Option<String>,
) -> Result<String, String> {
    let base = sw.cfg.url.trim_end_matches('/');
    let url = format!("{base}/{}", path.trim_start_matches('/'));
    let mut req = match payload {
        Some(p) => {
            sw.rep.traffic(format!("-> POST {url} {p}"));
            let kind = match p.trim_start().chars().next() {
                Some('{' | '[') => "application/json",
                _ if p.contains('=') => "application/x-www-form-urlencoded",
                _ => "text/plain",
            };
            client.post(&url).header("Content-Type", kind).body(p)
        }
        None => {
            sw.rep.traffic(format!("-> GET {url}"));
            client.get(&url)
        }
    };
    if let Some(u) = &sw.cfg.username {
        req = req.basic_auth(u, sw.cfg.password.as_deref());
    }
    let r = req.send().await.map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {} ({path})", r.status()));
    }
    r.text().await.map_err(|e| e.to_string())
}
