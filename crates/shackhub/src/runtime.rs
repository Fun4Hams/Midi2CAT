// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge service: wires MIDI surfaces and endpoints to the engine.

use crate::hub::Hub;
use crate::mic::{By, Mics, Route};
use anyhow::{Context, Result};
use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use shackhub_core::config::{Endpoint, Profile, Surface};
use shackhub_core::engine::{Effect, Engine, PanelInput};
use shackhub_core::midi::MidiMessage;
use shackhub_core::panel::{PanelClients, Rights};
use shackhub_core::state::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// A command from an MQTT bridge (checked against `bridge.commands`).
    Remote {
        endpoint: String,
        key: String,
        value: Value,
    },
    /// An MQTT bridge (re)connected: publish the full state.
    BridgeUp(String),
    /// New spots from a DX cluster.
    Spots {
        cluster: String,
        spots: Vec<shackhub_core::dxcluster::Spot>,
    },
    /// Protocol traffic, shown with `--verbose`.
    Traffic(String),
    Api(crate::api::ApiRequest),
    /// From a page with web panels.
    Panel(PanelMessage),
    /// Set a key as if from outside (Wavelog QSY). Never transmit keys.
    Command {
        key: String,
        value: Value,
    },
    /// A write from a CAT proxy client (rigctld server `from`).
    Proxy {
        from: String,
        key: String,
        value: Value,
    },
}

/// From a page that shows a web panel. `client` is its connection.
pub enum PanelMessage {
    /// Switch the page's microphone on for a radio, or off. `may`: whether
    /// the account may transmit.
    Mic {
        client: u64,
        may: bool,
        radio: Option<String>,
        reply: UnboundedSender<String>,
    },
    /// Sound from the page's microphone.
    Sound {
        client: u64,
        may: bool,
        packet: axum::body::Bytes,
    },
    /// The sound device behind a microphone failed.
    MicFailed {
        line: crate::mic::Line,
        why: String,
    },
    Input {
        client: u64,
        rights: Rights,
        panel: String,
        control: String,
        input: PanelInput,
        /// Where a refusal goes.
        reply: UnboundedSender<String>,
    },
    Alive {
        client: u64,
        rights: Rights,
    },
    Gone {
        client: u64,
    },
}

#[derive(Debug)]
pub enum EndpointCmd {
    Set {
        key: String,
        value: Value,
    },
    Raw(String),
    /// The PTT that follows is for this microphone.
    Talk(crate::mic::Line),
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
    /// A state change elsewhere, for endpoints that watch other radios
    /// (Wavelog).
    Observe {
        key: String,
        value: Value,
    },
    /// For a Wavelog endpoint, from a page's QSO form.
    Wavelog(crate::wavelog_client::Ask),
    /// For a DX cluster, from a page.
    Spot(crate::dxcluster_client::Ask),
}

/// Where MIDI for a surface goes.
pub enum SurfaceOut {
    Midi(MidiOutputConnection),
    Udp(Arc<std::net::UdpSocket>, std::net::SocketAddr),
    /// A surface thread that is not MIDI (Stream Deck) and decodes the bytes.
    #[allow(dead_code)] // unused without the `streamdeck` feature
    Channel(std::sync::mpsc::Sender<Vec<u8>>),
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
            SurfaceOut::Channel(tx) => {
                let _ = tx.send(bytes.to_vec());
            }
        }
    }
}

pub type Outputs = Arc<Mutex<HashMap<String, SurfaceOut>>>;

pub const DEFAULT_LISTEN: &str = "127.0.0.1:8737";

/// Set by the tray's Quit: stop like Ctrl+C.
static QUIT: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Stop the bridge (from another thread), releasing what it holds.
#[cfg_attr(not(feature = "tray"), allow(dead_code))]
pub fn request_quit() {
    QUIT.notify_one();
}

pub fn run(path: &Path, verbose: bool, listen: Option<String>) -> Result<()> {
    let profile = load(path)?;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(serve(path.to_path_buf(), profile, verbose, listen))
}

fn load(path: &Path) -> Result<Profile> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut p = Profile::from_yaml(&text).with_context(|| format!("in {}", path.display()))?;
    shackhub_core::default_panel::add(&mut p);
    Ok(p)
}

fn mtime(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The running surfaces and endpoints of one profile version.
struct Generation {
    /// Surfaces and endpoints as configured, to see if a reload changes them.
    key: String,
    outputs: Outputs,
    endpoints: HashMap<String, UnboundedSender<EndpointCmd>>,
    /// Endpoints that get every radio state change (Wavelog).
    observers: Vec<String>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

fn generation_key(p: &Profile) -> String {
    // Web panels have no connection: editing one must not drop the radio.
    let web = |n: &str| matches!(p.surfaces.get(n), Some(Surface::Web { .. }));
    let surfaces: Vec<_> = p.surfaces.iter().filter(|(n, _)| !web(n)).collect();
    // Switching a device on or off is a change too, though its settings stay.
    let off: Vec<_> = p.disabled.iter().filter(|n| !web(n)).collect();
    serde_json::json!({ "s": surfaces, "e": p.endpoints, "off": off }).to_string()
}

/// Web panels are ready as soon as they are in the profile.
fn panel_status(profile: &Profile, hub: &Hub) {
    let builtin = |n: &str| profile.builtin_panel.as_deref() == Some(n);
    hub.keep_status(|n| {
        !builtin(n) && (profile.surfaces.contains_key(n) || profile.endpoints.contains_key(n))
    });
    for (name, s) in &profile.surfaces {
        if matches!(s, Surface::Web { .. }) && !builtin(name) {
            let on = profile.is_enabled(name);
            let detail = if on { "ready" } else { "switched off" };
            hub.set_status(name, "surface", on, detail);
        }
    }
}

impl Generation {
    /// Pass a radio state change to the endpoints that watch radios.
    fn observe(&self, key: &str, value: &Value) {
        if !key.starts_with("radio.") && !key.starts_with("var.") {
            return;
        }
        for o in &self.observers {
            if key.starts_with("radio.")
                && key.len() > o.len() + 7
                && key[6..].starts_with(o.as_str())
                && key.as_bytes()[6 + o.len()] == b'.'
            {
                continue; // its own keys
            }
            if let Some(tx) = self.endpoints.get(o) {
                let _ = tx.send(EndpointCmd::Observe {
                    key: key.to_string(),
                    value: value.clone(),
                });
            }
        }
    }

    /// Give watching endpoints the state known so far.
    fn replay(&self, state: &shackhub_core::state::StateStore) {
        if self.observers.is_empty() {
            return;
        }
        for (k, v) in state.iter() {
            self.observe(k, v);
        }
    }

    fn start(profile: &Profile, path: &Path, ev_tx: &UnboundedSender<Event>, hub: &Hub) -> Self {
        hub.reset_status(
            profile
                .surfaces
                .keys()
                .map(|n| (n.clone(), "surface"))
                .chain(profile.endpoints.keys().map(|n| (n.clone(), "endpoint"))),
        );
        hub.keep_spots(|n| {
            profile.is_enabled(n)
                && matches!(profile.endpoints.get(n), Some(Endpoint::DxCluster { .. }))
        });
        for name in &profile.disabled {
            let kind = if profile.surfaces.contains_key(name) {
                "surface"
            } else {
                "endpoint"
            };
            hub.set_status(name, kind, false, "switched off");
        }
        let outputs: Outputs = Arc::new(Mutex::new(HashMap::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for (name, s) in profile
            .surfaces
            .iter()
            .filter(|(n, _)| profile.is_enabled(n))
        {
            let (tx, outs, stop) = (ev_tx.clone(), outputs.clone(), stop.clone());
            let name = name.clone();
            threads.push(match s {
                Surface::Web { .. } => continue,
                Surface::Midi {
                    port, output_port, ..
                } => {
                    let (inp, out) = (port.clone(), output_port.clone().unwrap_or(port.clone()));
                    std::thread::spawn(move || surface_manager(name, inp, out, tx, outs, stop))
                }
                Surface::Xctl { address, port, .. } => {
                    let (addr, port) = (
                        address.clone(),
                        port.unwrap_or(crate::xctl_surface::DEFAULT_PORT),
                    );
                    std::thread::spawn(move || {
                        crate::xctl_surface::run(name, addr, port, tx, outs, stop)
                    })
                }
                #[cfg(feature = "streamdeck")]
                Surface::Streamdeck { serial, brightness } => {
                    let (serial, brightness) = (serial.clone(), *brightness);
                    std::thread::spawn(move || {
                        crate::streamdeck_surface::run(name, serial, brightness, tx, outs, stop)
                    })
                }
                #[cfg(not(feature = "streamdeck"))]
                Surface::Streamdeck { .. } => {
                    let _ = tx.send(Event::Log(format!(
                        "surface {name}: this build has no Stream Deck support"
                    )));
                    continue;
                }
            });
        }

        let mut endpoints = HashMap::new();
        let mut observers = Vec::new();
        let mut tasks = Vec::new();
        for (name, e) in profile
            .endpoints
            .iter()
            .filter(|(n, _)| profile.is_enabled(n))
        {
            let (tx, rx) = unbounded_channel();
            endpoints.insert(name.clone(), tx);
            let (name, ev) = (name.clone(), ev_tx.clone());
            tasks.push(match e.clone() {
                Endpoint::Tci { url, commands } => {
                    tokio::spawn(crate::tci_client::run(name, url, commands, rx, ev))
                }
                Endpoint::Rigctld {
                    address,
                    poll_ms,
                    commands,
                    audio: _,
                    audio_out: _,
                } => tokio::spawn(crate::rigctld_client::run(
                    name, address, poll_ms, commands, rx, ev,
                )),
                Endpoint::Kenwood {
                    address,
                    serial,
                    dialect,
                    poll_ms,
                    commands,
                    audio: _,
                    audio_out: _,
                } => tokio::spawn(crate::kenwood_client::run(
                    name, address, serial, dialect, poll_ms, commands, rx, ev,
                )),
                Endpoint::Logger {
                    listen, my_locator, ..
                } => tokio::spawn(crate::logger_client::run(
                    name, listen.0, my_locator, rx, ev,
                )),
                Endpoint::DxCluster {
                    address,
                    call,
                    password,
                    commands,
                    max_age_min,
                    send_spots,
                } => tokio::spawn(crate::dxcluster_client::run(
                    name,
                    crate::dxcluster_client::Config {
                        address,
                        call,
                        password,
                        commands,
                        max_age_min,
                        send_spots,
                    },
                    rx,
                    ev,
                )),
                Endpoint::Wavelog {
                    url,
                    accounts,
                    radios,
                    qsy_listen,
                    cat_url,
                    qsy_secret,
                    insecure,
                } => {
                    observers.push(name.clone());
                    tokio::spawn(crate::wavelog_client::run(
                        name,
                        crate::wavelog_client::Config {
                            url,
                            accounts,
                            radios,
                            qsy_listen,
                            cat_url,
                            qsy_secret,
                            insecure,
                            qsos: crate::qso_store::Store::beside(path),
                        },
                        rx,
                        ev,
                    ))
                }
                Endpoint::RigctldServer {
                    listen,
                    radio,
                    allow_ptt,
                    allow,
                } => {
                    observers.push(name.clone());
                    tokio::spawn(crate::rigctld_server::run(
                        name,
                        crate::rigctld_server::Config {
                            listen,
                            radio,
                            allow_ptt,
                            allow,
                            interlock: profile.safety.interlock,
                        },
                        rx,
                        ev,
                    ))
                }
                Endpoint::AntennaSwitch(cfg) => {
                    tokio::spawn(crate::antenna_switch_client::run(name, cfg, rx, ev))
                }
                Endpoint::AntennaGenius { address, poll_ms } => tokio::spawn(
                    crate::antenna_genius_client::run(name, address, poll_ms, rx, ev),
                ),
                Endpoint::Rotctld {
                    address,
                    poll_ms,
                    min_az,
                    max_az,
                    min_el,
                    max_el,
                } => tokio::spawn(crate::rotctld_client::run(
                    name,
                    address,
                    poll_ms,
                    [min_az, max_az, min_el, max_el],
                    rx,
                    ev,
                )),
                Endpoint::Icom {
                    address,
                    serial,
                    civ_address,
                    controller,
                    max_power_w,
                    poll_ms,
                    audio: _,
                    audio_out: _,
                } => tokio::spawn(crate::icom_client::run(
                    name,
                    crate::icom_client::IcomSettings {
                        address,
                        serial,
                        civ_address,
                        controller,
                        max_power_w,
                        poll_ms,
                    },
                    rx,
                    ev,
                )),
                Endpoint::Mqtt {
                    url,
                    client_id,
                    username,
                    password,
                    subscribe,
                    bridge,
                } => {
                    let cfg = crate::mqtt_client::MqttSettings {
                        url,
                        client_id,
                        username,
                        password,
                        subscribe,
                        bridge,
                    };
                    tokio::spawn(crate::mqtt_client::run(name, cfg, rx, ev))
                }
                Endpoint::Http {
                    base_url,
                    headers,
                    username,
                    password,
                    poll,
                } => tokio::spawn(crate::http_client::run(
                    name,
                    base_url,
                    headers,
                    username.map(|u| (u, password)),
                    poll,
                    rx,
                    ev,
                )),
            });
        }
        Generation {
            key: generation_key(profile),
            outputs,
            endpoints,
            observers,
            stop,
            threads,
            tasks,
        }
    }

    /// Close every connection, and wait until ports and sockets are free.
    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in &self.tasks {
            t.abort();
        }
        tokio::task::block_in_place(|| {
            for t in self.threads {
                let _ = t.join();
            }
        });
        self.outputs.lock().unwrap().clear();
    }
}

struct Ctx {
    path: PathBuf,
    verbose: bool,
    hub: Hub,
    ev_tx: UnboundedSender<Event>,
    gen: Option<Generation>,
    engine: Engine,
    panels: PanelClients,
    mics: Mics,
    start: Instant,
    mtime: Option<std::time::SystemTime>,
}

impl Ctx {
    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn dispatch_all(&self, fx: Vec<Effect>) {
        let gen = self.gen.as_ref().expect("running");
        for e in fx {
            // Values set from a control (or a QSY) are stored before the
            // radio echoes them; watchers must see them now.
            if let Effect::Set { key, value, .. } | Effect::Local { key, value } = &e {
                gen.observe(key, value);
            }
            dispatch(e, &gen.outputs, &gen.endpoints, self.verbose, &self.hub);
        }
    }

    fn log(&self, s: &str) {
        println!("{s}");
        self.hub.log(s);
    }

    /// Load the profile file again. Surfaces and endpoints are restarted
    /// only when their settings changed; state carries over either way.
    fn reload(&mut self) -> Result<String, String> {
        self.mtime = mtime(&self.path);
        let profile = load(&self.path).map_err(|e| format!("{e:#}"))?;
        // A button held during the reload would never see its release.
        let now = self.now();
        let released = self.engine.release_buttons(None, now);
        self.dispatch_all(released);
        let old_state: Vec<(String, Value)> = self
            .engine
            .state()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let restart = self.gen.as_ref().map(|g| g.key.as_str()) != Some(&generation_key(&profile));
        if restart {
            let keys = self.mics.all_off("ShackHub connects to the devices again");
            let fx = release(&mut self.engine, keys, now);
            self.dispatch_all(fx);
        }
        if restart {
            if let Some(g) = self.gen.take() {
                g.stop();
            }
            self.gen = Some(Generation::start(
                &profile,
                &self.path,
                &self.ev_tx,
                &self.hub,
            ));
        }
        self.hub.clear_panels();
        panel_status(&profile, &self.hub);
        let mut engine = Engine::new(profile);
        engine.continue_from(&mut self.engine);
        self.engine = engine;
        for (k, v) in old_state {
            self.engine.seed_state(&k, v);
        }
        if restart {
            if let Some(g) = &self.gen {
                g.replay(self.engine.state());
            }
        }
        let now = self.now();
        let mut fx = self.engine.note_memories(now);
        fx.extend(self.engine.refresh_all(None, now));
        let bridged: Vec<String> = self
            .engine
            .profile()
            .endpoints
            .iter()
            .filter(|(_, e)| {
                matches!(
                    e,
                    Endpoint::Mqtt {
                        bridge: Some(_),
                        ..
                    }
                )
            })
            .map(|(n, _)| n.clone())
            .collect();
        for name in bridged {
            fx.extend(self.engine.bridge_snapshot(&name, now));
        }
        self.dispatch_all(fx);
        Ok(if restart {
            "profile reloaded, connections restarted".into()
        } else {
            "profile reloaded".into()
        })
    }

    fn reload_and_report(&mut self) -> Result<String, String> {
        let r = self.reload();
        match &r {
            Ok(m) => {
                self.log(m);
                self.hub.profile_changed(true, m);
            }
            Err(e) => {
                let m = format!("profile not reloaded: {e}");
                self.log(&m);
                self.hub.profile_changed(false, &m);
            }
        }
        r
    }
}

async fn serve(
    path: PathBuf,
    profile: Profile,
    verbose: bool,
    listen: Option<String>,
) -> Result<()> {
    let (ev_tx, mut ev_rx) = unbounded_channel::<Event>();
    let hub = Hub::new();
    let flag = listen.clone();
    let listen = listen
        .or_else(|| profile.server.as_ref().map(|s| s.listen.clone()))
        .unwrap_or_else(|| DEFAULT_LISTEN.to_string());
    if listen != "off" {
        start_port_watcher();
        tokio::spawn(crate::api::serve(
            listen,
            flag,
            ev_tx.clone(),
            hub.clone(),
            path.clone(),
        ));
    }

    let gen = Generation::start(&profile, &path, &ev_tx, &hub);
    panel_status(&profile, &hub);
    let mut ctx = Ctx {
        mtime: mtime(&path),
        path,
        verbose,
        hub,
        ev_tx,
        gen: Some(gen),
        engine: Engine::new(profile),
        panels: PanelClients::default(),
        mics: Mics::default(),
        start: Instant::now(),
    };
    let fx = ctx.engine.refresh_all(None, ctx.now());
    ctx.dispatch_all(fx);
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    let mut file_check = tokio::time::interval(Duration::from_secs(2));
    // Surfaces that connected recently get their LEDs, faders and displays
    // sent again: a device that was just plugged in or switched on often
    // drops what arrives while it is still starting up.
    let mut resync: Vec<(Instant, String)> = Vec::new();
    println!("ShackHub running. Press Ctrl+C to stop.");

    loop {
        let mut by = By::Other;
        let fx = tokio::select! {
            ev = ev_rx.recv() => {
                let Some(ev) = ev else { break };
                let now = ctx.now();
                match ev {
                    Event::Midi { surface, msg } => {
                        if verbose {
                            crate::console::line(format!("MIDI {surface} <- {msg}"));
                        }
                        ctx.hub.midi_msg(&surface, "in", &msg);
                        by = By::Controller;
                        ctx.engine.handle_midi(&surface, &msg, now)
                    }
                    Event::SurfaceUp(surface) => {
                        println!("surface {surface}: connected");
                        ctx.hub.set_status(&surface, "surface", true, "connected");
                        resync.retain(|(_, s)| *s != surface);
                        for ms in [700, 2000, 5000, 9000, 15000] {
                            resync.push((Instant::now() + Duration::from_millis(ms), surface.clone()));
                        }
                        // A release lost while it was away must not leave
                        // SHIFT or PTT on.
                        let mut fx = ctx.engine.release_buttons(Some(&surface), now);
                        fx.extend(ctx.engine.refresh_all(Some(&surface), now));
                        fx
                    }
                    Event::State { key, value } => {
                        let changed = ctx.engine.state().get(&key) != Some(&value);
                        if changed {
                            if verbose {
                                crate::console::line(format!("STATE {key} = {value}"));
                            }
                            ctx.hub.state(&key, &value);
                            if let Some(g) = &ctx.gen {
                                g.observe(&key, &value);
                            }
                        }
                        ctx.engine.handle_state(&key, value, now)
                    }
                    Event::Log(s) => { ctx.log(&s); Vec::new() }
                    Event::Spots { cluster, spots } => {
                        ctx.hub.spots(&cluster, spots);
                        Vec::new()
                    }
                    Event::Remote { endpoint, key, value } => {
                        if verbose {
                            crate::console::line(format!("MQTT {endpoint} set {key} = {value}"));
                        }
                        ctx.engine.remote_set(&endpoint, &key, value, now)
                    }
                    Event::BridgeUp(endpoint) => ctx.engine.bridge_snapshot(&endpoint, now),
                    Event::Api(crate::api::ApiRequest::Reload(reply)) => {
                        let _ = reply.send(ctx.reload_and_report());
                        Vec::new()
                    }
                    Event::Panel(m) => {
                        if let PanelMessage::Input { client, .. } = &m {
                            by = By::Page(*client);
                        }
                        handle_panel(&mut ctx, m, now)
                    }
                    Event::Api(req) => handle_api(&mut ctx, req, now),
                    Event::Command { key, value } => {
                        if shackhub_core::engine::is_tx_key(&key) {
                            ctx.log(&format!("refused {key}: it would transmit"));
                            Vec::new()
                        } else {
                            ctx.engine.set_external(&key, value, now)
                        }
                    }
                    Event::Proxy { from, key, value } => {
                        let ptt_ok = matches!(
                            ctx.engine.profile().endpoints.get(&from),
                            Some(Endpoint::RigctldServer { allow_ptt: true, .. })
                        );
                        if shackhub_core::engine::is_tx_key(&key) && value.as_bool() && !ptt_ok {
                            ctx.log(&format!("[{from}] refused {key}: PTT is not allowed"));
                            Vec::new()
                        } else {
                            ctx.engine.set_external(&key, value, now)
                        }
                    }
                    Event::Traffic(s) => {
                        if verbose { crate::console::line(s.clone()); }
                        ctx.hub.traffic(&s);
                        Vec::new()
                    }
                }
            }
            _ = tick.tick() => {
                let now = ctx.now();
                let mut fx = ctx.engine.tick(now);
                fx.extend(ctx.panels.tick(&mut ctx.engine, now));
                let keys = ctx.mics.tick(ctx.engine.state(), now);
                fx.extend(release(&mut ctx.engine, keys, now));
                let due: Vec<String> = resync
                    .iter()
                    .filter(|(t, _)| *t <= Instant::now())
                    .map(|(_, s)| s.clone())
                    .collect();
                if !due.is_empty() {
                    resync.retain(|(t, _)| *t > Instant::now());
                    for s in due {
                        fx.extend(ctx.engine.refresh_all(Some(&s), now));
                    }
                }
                fx
            }
            _ = file_check.tick() => {
                let m = mtime(&ctx.path);
                if m.is_some() && m != ctx.mtime {
                    ctx.log("profile file changed");
                    let _ = ctx.reload_and_report();
                }
                Vec::new()
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = QUIT.notified() => break,
        };
        let now = ctx.now();
        for (radio, line) in ctx.mics.keying(&fx, by, now) {
            if let Some(tx) = ctx.gen.as_ref().and_then(|g| g.endpoints.get(&radio)) {
                let _ = tx.send(EndpointCmd::Talk(line));
            }
        }
        ctx.dispatch_all(fx);
    }
    if let Some(g) = ctx.gen.take() {
        g.stop();
    }
    println!("stopped");
    Ok(())
}

/// Switch transmit keys off.
fn release(engine: &mut Engine, keys: crate::mic::Release, now: f64) -> Vec<Effect> {
    let mut fx = Vec::new();
    for key in keys {
        fx.push(Effect::Log(format!(
            "safety: {key} released: the microphone is off"
        )));
        fx.extend(engine.set_external(&key, Value::Bool(false), now));
    }
    fx
}

fn handle_panel(ctx: &mut Ctx, m: PanelMessage, now: f64) -> Vec<Effect> {
    let (panels, engine) = (&mut ctx.panels, &mut ctx.engine);
    match m {
        PanelMessage::Input {
            client,
            rights,
            panel,
            control,
            input,
            reply,
        } => {
            let (fx, r) = panels.input(engine, client, rights, &panel, &control, input, now);
            if let Err(why) = r {
                let _ = reply.send(crate::api::refusal(&panel, &control, &why));
            }
            fx
        }
        PanelMessage::Alive { client, rights } => panels.alive(engine, client, rights, now),
        PanelMessage::Gone { client } => {
            let mut fx = panels.gone(engine, client, now);
            fx.extend(release(engine, ctx.mics.off(client, ""), now));
            fx
        }
        PanelMessage::Mic {
            client,
            may,
            radio,
            reply,
        } => {
            let fx = release(engine, ctx.mics.off(client, ""), now);
            let Some(radio) = radio else { return fx };
            let route = if may {
                Route::of(engine.profile(), &radio)
            } else {
                Err("This account may not transmit".into())
            };
            let on = ctx
                .mics
                .on(&radio, client, route, engine.state(), reply, now);
            if let Some((Route::Device(name), line)) = on {
                let events = ctx.ev_tx.clone();
                std::thread::spawn(move || {
                    if let Err(why) = crate::audio_stream::play(&name, &line) {
                        let _ = events.send(Event::Panel(PanelMessage::MicFailed { line, why }));
                    }
                });
            }
            fx
        }
        PanelMessage::Sound {
            client,
            may,
            packet,
        } => {
            if !may {
                let keys = ctx.mics.off(client, "This account may not transmit");
                return release(engine, keys, now);
            }
            ctx.mics.sound(client, &packet, now);
            Vec::new()
        }
        PanelMessage::MicFailed { line, why } => release(engine, ctx.mics.failed(&line, &why), now),
    }
}

fn handle_api(ctx: &mut Ctx, req: crate::api::ApiRequest, now: f64) -> Vec<Effect> {
    use crate::api::ApiRequest;
    let engine = &mut ctx.engine;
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
            engine.take_refusal(); // of somebody else
            let fx = engine.set_external(&key, value, now);
            let _ = reply.send(engine.take_refusal().map_or(Ok(()), Err));
            fx
        }
        ApiRequest::Trigger {
            name,
            pressed,
            allow_tx,
            reply,
        } => {
            let (fx, refused) = engine.with_tx_right(allow_tx, |e| e.trigger(&name, pressed, now));
            if refused {
                ctx.hub.log(&format!(
                    "web UI: '{name}' could key the radio; this account has no TX right"
                ));
            }
            let _ = reply.send(fx.is_some().then_some(!refused));
            fx.unwrap_or_default()
        }
        ApiRequest::GetProfile(reply) => {
            let _ = reply.send(shackhub_core::default_panel::profile_json(engine.profile()));
            Vec::new()
        }
        ApiRequest::Wavelog { endpoint, ask } => {
            // Without the endpoint the question is dropped, and with it the
            // way back: that tells the page.
            if let Some(tx) = ctx.gen.as_ref().and_then(|g| g.endpoints.get(&endpoint)) {
                let _ = tx.send(EndpointCmd::Wavelog(ask));
            }
            Vec::new()
        }
        ApiRequest::Spot { cluster, ask } => {
            // As above.
            if let Some(tx) = ctx.gen.as_ref().and_then(|g| g.endpoints.get(&cluster)) {
                let _ = tx.send(EndpointCmd::Spot(ask));
            }
            Vec::new()
        }
        ApiRequest::Reload(_) => unreachable!("handled in the loop"),
    }
}

fn dispatch(
    e: Effect,
    outputs: &Outputs,
    endpoints: &HashMap<String, UnboundedSender<EndpointCmd>>,
    verbose: bool,
    hub: &Hub,
) {
    match e {
        Effect::Midi { surface, bytes } => {
            hub.midi(&surface, "out", &bytes);
            if verbose {
                if let Some(m) = MidiMessage::parse(&bytes) {
                    crate::console::line(format!("MIDI {surface} -> {m}"));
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
        } => {
            // Values set from a control are stored before the radio echoes
            // them, so the echo looks unchanged: tell the web UI here.
            hub.state(&key, &value);
            match endpoints.get(&endpoint) {
                Some(tx) => {
                    let _ = tx.send(EndpointCmd::Set { key, value });
                }
                None => println!("no endpoint '{endpoint}' for {key}"),
            }
        }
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
        Effect::Local { key, value } => hub.state(&key, &value),
        Effect::Panel {
            surface,
            control,
            show,
        } => hub.panel(&surface, &control, show),
        Effect::Log(s) => {
            println!("{s}");
            hub.log(&s);
        }
    }
}

/// MIDI ports (inputs, outputs) as last seen by the port watcher.
static MIDI_PORTS: Mutex<Option<(Vec<String>, Vec<String>)>> = Mutex::new(None);

fn list_ports() -> (Vec<String>, Vec<String>) {
    fn names<T: midir::MidiIO>(io: Option<T>) -> Vec<String> {
        io.map(|io| {
            io.ports()
                .iter()
                .filter_map(|p| io.port_name(p).ok())
                .collect()
        })
        .unwrap_or_default()
    }
    (
        names(MidiInput::new("shackhub-ports").ok()),
        names(MidiOutput::new("shackhub-ports").ok()),
    )
}

/// The MIDI ports of this computer, for the web UI. On macOS a device
/// plugged in after the start only shows up for a thread that runs a run
/// loop, so a watcher thread keeps the list; elsewhere it is listed now.
pub fn midi_ports() -> (Vec<String>, Vec<String>) {
    MIDI_PORTS
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(list_ports)
}

fn start_port_watcher() {
    std::thread::spawn(|| loop {
        let ports = list_ports();
        *MIDI_PORTS.lock().unwrap() = Some(ports);
        for _ in 0..10 {
            midi_idle(Duration::from_millis(100));
        }
    });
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
    stop: Arc<AtomicBool>,
) {
    let mut conn: Option<MidiInputConnection<()>> = None;
    let mut warned = false;
    loop {
        let present = MidiInput::new("shackhub-probe")
            .ok()
            .map(|i| find_port(&i, &in_pattern).is_some())
            .unwrap_or(false);
        if conn.is_some() && !present {
            conn = None;
            outputs.lock().unwrap().remove(&name);
            let _ = tx.send(Event::Log(format!(
                "surface {name}: disconnected (MIDI port '{in_pattern}' is gone), waiting for it again"
            )));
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
            let ports: Vec<String> = MidiInput::new("shackhub-probe")
                .map(|i| {
                    i.ports()
                        .iter()
                        .filter_map(|p| i.port_name(p).ok())
                        .collect()
                })
                .unwrap_or_default();
            let seen = if ports.is_empty() {
                "no MIDI inputs found: is it plugged in and switched on?".to_string()
            } else {
                format!("found: {}", ports.join(", "))
            };
            let _ = tx.send(Event::Log(format!(
                "surface {name}: waiting for MIDI port '{in_pattern}' ({seen})"
            )));
        }
        // Check often: a power cycle (e.g. to change the X-Touch mode) must
        // not go unnoticed, or the old connection stays open and deaf.
        for _ in 0..5 {
            if stop.load(Ordering::Relaxed) || tx.is_closed() {
                return;
            }
            midi_idle(Duration::from_millis(100));
        }
    }
}

/// Wait between device checks. On macOS CoreMIDI only updates its device
/// list (plugged in / unplugged) for a program that runs a run loop, so the
/// wait runs this thread's run loop instead of sleeping.
#[cfg(target_os = "macos")]
fn midi_idle(d: Duration) {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after: u8) -> i32;
    }
    // SAFETY: plain CoreFoundation calls with a valid constant mode name.
    unsafe {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, d.as_secs_f64(), 0);
    }
    // returns at once when the run loop has no sources yet
    std::thread::sleep(Duration::from_millis(5));
}

#[cfg(not(target_os = "macos"))]
fn midi_idle(d: Duration) {
    std::thread::sleep(d);
}

fn connect_surface(
    name: &str,
    in_pattern: &str,
    out_pattern: &str,
    tx: UnboundedSender<Event>,
) -> Result<(MidiInputConnection<()>, Option<MidiOutputConnection>)> {
    let input = MidiInput::new("shackhub")?;
    let port = find_port(&input, in_pattern).context("input port vanished")?;
    let surface = name.to_string();
    let tx_log = tx.clone();
    let conn = input
        .connect(
            &port,
            "shackhub-in",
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
    let output = MidiOutput::new("shackhub")?;
    let out = match find_port(&output, out_pattern) {
        Some(p) => Some(
            output
                .connect(&p, "shackhub-out")
                .map_err(|e| anyhow::anyhow!("cannot open output: {e}"))?,
        ),
        None => {
            let _ = tx_log.send(Event::Log(format!(
                "surface {name}: no MIDI output '{out_pattern}', so no LED or display feedback"
            )));
            None
        }
    };
    Ok((conn, out))
}

#[cfg(test)]
mod generation_tests {
    use super::*;

    #[test]
    fn editing_a_web_panel_keeps_the_connections() {
        let profile = |panel: &str| {
            Profile::from_yaml(&format!(
                "endpoints:\n  h: {{ kind: http, base_url: \"http://x\" }}\n{panel}"
            ))
            .unwrap()
        };
        let none = generation_key(&profile(""));
        for p in [
            "surfaces: { p: { kind: web, title: A } }",
            "surfaces: { p: { kind: web, enabled: false } }",
        ] {
            assert_eq!(none, generation_key(&profile(p)));
        }
    }

    #[test]
    fn switching_a_device_off_restarts_the_connections() {
        let profile = |enabled: bool| {
            Profile::from_yaml(&format!(
                "endpoints:\n  h: {{ kind: http, base_url: \"http://x\", enabled: {enabled} }}\n"
            ))
            .unwrap()
        };
        assert_ne!(
            generation_key(&profile(true)),
            generation_key(&profile(false))
        );
        assert_eq!(
            generation_key(&profile(true)),
            generation_key(&profile(true))
        );
    }
}
