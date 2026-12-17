// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge service: wires MIDI surfaces and endpoints to the engine.

use anyhow::{Context, Result};
use midi2cat_core::config::{Endpoint, Profile, Surface};
use midi2cat_core::engine::{Effect, Engine};
use midi2cat_core::midi::MidiMessage;
use midi2cat_core::state::Value;
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

pub enum Event {
    Midi {
        surface: String,
        msg: MidiMessage,
    },
    SurfaceUp(String),
    State {
        key: String,
        value: Value,
    },
    Log(String),
    /// Protocol traffic, shown with `--verbose`.
    Traffic(String),
    Api(crate::api::ApiRequest),
}

#[derive(Debug)]
pub enum EndpointCmd {
    Set {
        key: String,
        value: Value,
    },
    Raw(String),
    Publish {
        topic: String,
        payload: String,
        retain: bool,
    },
    Http {
        method: String,
        path: String,
        body: Option<String>,
    },
}

/// Where MIDI for a surface goes.
pub enum SurfaceOut {
    Midi(MidiOutputConnection),
    Udp(Arc<std::net::UdpSocket>, std::net::SocketAddr),
}

impl SurfaceOut {
    fn send(&mut self, bytes: &[u8]) {
        match self {
            SurfaceOut::Midi(c) => {
                let _ = c.send(bytes);
            }
            SurfaceOut::Udp(sock, addr) => {
                let _ = sock.send_to(bytes, *addr);
            }
        }
    }
}

pub type Outputs = Arc<Mutex<HashMap<String, SurfaceOut>>>;

pub fn run(path: &Path, verbose: bool) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let profile = Profile::from_yaml(&text).with_context(|| format!("in {}", path.display()))?;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(serve(profile, verbose))
}

async fn serve(profile: Profile, verbose: bool) -> Result<()> {
    let (ev_tx, mut ev_rx) = unbounded_channel::<Event>();
    let outputs: Outputs = Arc::new(Mutex::new(HashMap::new()));

    for (name, s) in &profile.surfaces {
        match s {
            Surface::Midi {
                port, output_port, ..
            } => {
                let (name, inp, out) = (
                    name.clone(),
                    port.clone(),
                    output_port.clone().unwrap_or(port.clone()),
                );
                let (tx, outs) = (ev_tx.clone(), outputs.clone());
                std::thread::spawn(move || surface_manager(name, inp, out, tx, outs));
            }
            Surface::Xctl { address, port, .. } => {
                let (name, addr, port) = (
                    name.clone(),
                    address.clone(),
                    port.unwrap_or(crate::xctl_surface::DEFAULT_PORT),
                );
                let (tx, outs) = (ev_tx.clone(), outputs.clone());
                std::thread::spawn(move || crate::xctl_surface::run(name, addr, port, tx, outs));
            }
        }
    }

    let mut endpoints: HashMap<String, UnboundedSender<EndpointCmd>> = HashMap::new();
    for (name, e) in &profile.endpoints {
        match e {
            Endpoint::Tci { url } => {
                let (tx, rx) = unbounded_channel();
                endpoints.insert(name.clone(), tx);
                tokio::spawn(crate::tci_client::run(
                    name.clone(),
                    url.clone(),
                    rx,
                    ev_tx.clone(),
                ));
            }
            Endpoint::Rigctld { address, poll_ms } => {
                let (tx, rx) = unbounded_channel();
                endpoints.insert(name.clone(), tx);
                tokio::spawn(crate::rigctld_client::run(
                    name.clone(),
                    address.clone(),
                    *poll_ms,
                    rx,
                    ev_tx.clone(),
                ));
            }
            Endpoint::Kenwood {
                address,
                serial,
                dialect,
                poll_ms,
            } => {
                let (tx, rx) = unbounded_channel();
                endpoints.insert(name.clone(), tx);
                tokio::spawn(crate::kenwood_client::run(
                    name.clone(),
                    address.clone(),
                    serial.clone(),
                    *dialect,
                    *poll_ms,
                    rx,
                    ev_tx.clone(),
                ));
            }
            Endpoint::Mqtt {
                url,
                client_id,
                username,
                password,
                subscribe,
            } => {
                let (tx, rx) = unbounded_channel();
                endpoints.insert(name.clone(), tx);
                let cfg = crate::mqtt_client::MqttSettings {
                    url: url.clone(),
                    client_id: client_id.clone(),
                    username: username.clone(),
                    password: password.clone(),
                    subscribe: subscribe.clone(),
                };
                tokio::spawn(crate::mqtt_client::run(
                    name.clone(),
                    cfg,
                    rx,
                    ev_tx.clone(),
                ));
            }
            Endpoint::Http {
                base_url,
                headers,
                poll,
            } => {
                let (tx, rx) = unbounded_channel();
                endpoints.insert(name.clone(), tx);
                tokio::spawn(crate::http_client::run(
                    name.clone(),
                    base_url.clone(),
                    headers.clone(),
                    poll.clone(),
                    rx,
                    ev_tx.clone(),
                ));
            }
        }
    }

    if let Some(server) = &profile.server {
        tokio::spawn(crate::api::serve(server.listen.clone(), ev_tx.clone()));
    }

    let mut engine = Engine::new(profile);
    let start = Instant::now();
    let now = || start.elapsed().as_secs_f64() * 1000.0;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    println!("Midi2CAT running. Press Ctrl+C to stop.");

    loop {
        let fx = tokio::select! {
            ev = ev_rx.recv() => {
                let Some(ev) = ev else { break };
                match ev {
                    Event::Midi { surface, msg } => {
                        if verbose {
                            println!("MIDI {surface} <- {msg}");
                        }
                        engine.handle_midi(&surface, &msg, now())
                    }
                    Event::SurfaceUp(surface) => {
                        println!("surface {surface}: connected");
                        engine.refresh_all(Some(&surface), now())
                    }
                    Event::State { key, value } => {
                        if verbose && engine.state().get(&key) != Some(&value) {
                            println!("STATE {key} = {value}");
                        }
                        engine.handle_state(&key, value, now())
                    }
                    Event::Log(s) => { println!("{s}"); Vec::new() }
                    Event::Api(req) => handle_api(&mut engine, req, now()),
                    Event::Traffic(s) => { if verbose { println!("{s}"); } Vec::new() }
                }
            }
            _ = tick.tick() => engine.tick(now()),
            _ = tokio::signal::ctrl_c() => break,
        };
        for e in fx {
            dispatch(e, &outputs, &endpoints, verbose);
        }
    }
    println!("stopped");
    Ok(())
}

fn handle_api(engine: &mut Engine, req: crate::api::ApiRequest, now: f64) -> Vec<Effect> {
    use crate::api::ApiRequest;
    match req {
        ApiRequest::GetState(reply) => {
            let all = engine
                .state()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let _ = reply.send(all);
            Vec::new()
        }
        ApiRequest::SetState { key, value, reply } => {
            let fx = engine.set_external(&key, value, now);
            let _ = reply.send(());
            fx
        }
        ApiRequest::Trigger {
            name,
            pressed,
            reply,
        } => {
            let fx = engine.trigger(&name, pressed, now);
            let _ = reply.send(fx.is_some());
            fx.unwrap_or_default()
        }
        ApiRequest::GetProfile(reply) => {
            let _ = reply.send(serde_json::to_value(engine.profile()).unwrap_or_default());
            Vec::new()
        }
    }
}

fn dispatch(
    e: Effect,
    outputs: &Outputs,
    endpoints: &HashMap<String, UnboundedSender<EndpointCmd>>,
    verbose: bool,
) {
    match e {
        Effect::Midi { surface, bytes } => {
            if verbose {
                if let Some(m) = MidiMessage::parse(&bytes) {
                    println!("MIDI {surface} -> {m}");
                }
            }
            if let Some(out) = outputs.lock().unwrap().get_mut(&surface) {
                out.send(&bytes);
            }
        }
        Effect::Set {
            endpoint,
            key,
            value,
        } => match endpoints.get(&endpoint) {
            Some(tx) => {
                let _ = tx.send(EndpointCmd::Set { key, value });
            }
            None => println!("no endpoint '{endpoint}' for {key}"),
        },
        Effect::Raw { endpoint, command } => {
            if let Some(tx) = endpoints.get(&endpoint) {
                let _ = tx.send(EndpointCmd::Raw(command));
            }
        }
        Effect::MqttPublish {
            endpoint,
            topic,
            payload,
            retain,
        } => match endpoints.get(&endpoint) {
            Some(tx) => {
                let _ = tx.send(EndpointCmd::Publish {
                    topic,
                    payload,
                    retain,
                });
            }
            None => println!("no endpoint '{endpoint}' for MQTT topic {topic}"),
        },
        Effect::Http {
            endpoint,
            method,
            path,
            body,
        } => match endpoints.get(&endpoint) {
            Some(tx) => {
                let _ = tx.send(EndpointCmd::Http { method, path, body });
            }
            None => println!("no endpoint '{endpoint}' for HTTP {method} {path}"),
        },
        Effect::Log(s) => println!("{s}"),
    }
}

fn find_port<T: midir::MidiIO>(io: &T, pattern: &str) -> Option<T::Port> {
    let p = pattern.to_lowercase();
    io.ports().into_iter().find(|port| {
        io.port_name(port)
            .map(|n| n.to_lowercase().contains(&p))
            .unwrap_or(false)
    })
}

/// Keeps one surface connected: connects when the device appears,
/// reconnects after it was unplugged.
fn surface_manager(
    name: String,
    in_pattern: String,
    out_pattern: String,
    tx: UnboundedSender<Event>,
    outputs: Outputs,
) {
    let mut conn: Option<MidiInputConnection<()>> = None;
    let mut warned = false;
    loop {
        let present = MidiInput::new("midi2cat-probe")
            .ok()
            .map(|i| find_port(&i, &in_pattern).is_some())
            .unwrap_or(false);
        if conn.is_some() && !present {
            conn = None;
            outputs.lock().unwrap().remove(&name);
            let _ = tx.send(Event::Log(format!("surface {name}: disconnected")));
        }
        if conn.is_none() && present {
            match connect_surface(&name, &in_pattern, &out_pattern, tx.clone()) {
                Ok((c, out)) => {
                    conn = Some(c);
                    if let Some(out) = out {
                        outputs
                            .lock()
                            .unwrap()
                            .insert(name.clone(), SurfaceOut::Midi(out));
                    }
                    warned = false;
                    let _ = tx.send(Event::SurfaceUp(name.clone()));
                }
                Err(e) => {
                    let _ = tx.send(Event::Log(format!("surface {name}: {e}")));
                }
            }
        } else if conn.is_none() && !warned {
            warned = true;
            let _ = tx.send(Event::Log(format!(
                "surface {name}: waiting for MIDI port '{in_pattern}'"
            )));
        }
        std::thread::sleep(Duration::from_secs(2));
        if tx.is_closed() {
            return;
        }
    }
}

fn connect_surface(
    name: &str,
    in_pattern: &str,
    out_pattern: &str,
    tx: UnboundedSender<Event>,
) -> Result<(MidiInputConnection<()>, Option<MidiOutputConnection>)> {
    let input = MidiInput::new("midi2cat")?;
    let port = find_port(&input, in_pattern).context("input port vanished")?;
    let surface = name.to_string();
    let conn = input
        .connect(
            &port,
            "midi2cat-in",
            move |_ts, bytes, _| {
                if let Some(msg) = MidiMessage::parse(bytes) {
                    let _ = tx.send(Event::Midi {
                        surface: surface.clone(),
                        msg,
                    });
                }
            },
            (),
        )
        .map_err(|e| anyhow::anyhow!("cannot open input: {e}"))?;
    let output = MidiOutput::new("midi2cat")?;
    let out = match find_port(&output, out_pattern) {
        Some(p) => Some(
            output
                .connect(&p, "midi2cat-out")
                .map_err(|e| anyhow::anyhow!("cannot open output: {e}"))?,
        ),
        None => None,
    };
    Ok((conn, out))
}
