// SPDX-License-Identifier: GPL-3.0-or-later
//! CAT proxy: serves the Hamlib rigctld network protocol (protocol logic in
//! `shackhub_core::rigctld_server`). Reads are answered from the state the
//! bridge already has; writes go through the engine, with its safety rules.
//! A client that keyed the radio releases it when it disconnects.

use crate::endpoint_util::Reporter;
use crate::runtime::{EndpointCmd, Event};
use shackhub_core::engine::is_tx_key;
use shackhub_core::rigctld_server::{RadioView, Session};
use shackhub_core::state::Value;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub struct Config {
    pub listen: String,
    pub radio: String,
    pub allow_ptt: bool,
    pub allow: Vec<String>,
    pub interlock: bool,
}

/// Radio and selector keys, as the bridge reported them.
type Shared = Arc<Mutex<HashMap<String, Value>>>;
/// Addresses of the connected clients.
type Clients = Arc<Mutex<Vec<SocketAddr>>>;

/// Publish the client list as `clients` (count) and `client_list`.
fn report_clients(rep: &Reporter, clients: &Clients) {
    let list = clients.lock().unwrap().clone();
    rep.state("clients", Value::Number(list.len() as f64));
    let text: Vec<String> = list.iter().map(|a| a.ip().to_string()).collect();
    rep.state("client_list", Value::Text(text.join(", ")));
}

pub async fn run(
    name: String,
    cfg: Config,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events);
    let state: Shared = Arc::default();
    let clients: Clients = Arc::default();
    report_clients(&rep, &clients);
    let cfg = Arc::new(cfg);
    let _listener = crate::endpoint_util::AbortOnDrop(tokio::spawn(listen(
        cfg.clone(),
        state.clone(),
        clients,
        rep.clone(),
    )));
    while let Some(c) = cmds.recv().await {
        match c {
            EndpointCmd::Observe { key, value } => {
                state.lock().unwrap().insert(key, value);
            }
            EndpointCmd::Set { .. } | EndpointCmd::Raw(_) => {
                rep.log("a rigctld server has nothing to set; ignoring a command");
            }
            _ => {}
        }
    }
}

async fn listen(cfg: Arc<Config>, state: Shared, clients: Clients, rep: Reporter) {
    let mut backoff = Duration::from_secs(1);
    let listener = loop {
        match TcpListener::bind(&cfg.listen).await {
            Ok(l) => break l,
            Err(e) => {
                rep.log(format!("cannot listen on {}: {e}", cfg.listen));
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    };
    rep.log(format!(
        "listening on {} for rigctld clients (radio {}{})",
        cfg.listen,
        cfg.radio,
        if cfg.allow_ptt { ", PTT allowed" } else { "" }
    ));
    loop {
        let Ok((sock, peer)) = listener.accept().await else {
            continue;
        };
        if !shackhub_core::config::ip_allowed(&cfg.allow, peer.ip()) {
            rep.log(format!("refused client {peer}: not in allow"));
            continue;
        }
        tokio::spawn(client(
            sock,
            peer,
            cfg.clone(),
            state.clone(),
            clients.clone(),
            rep.clone(),
        ));
    }
}

struct View<'a> {
    state: &'a HashMap<String, Value>,
    radio: &'a str,
    interlock: bool,
}

impl RadioView for View<'_> {
    fn get(&self, suffix: &str) -> Option<Value> {
        self.state
            .get(&format!("radio.{}.{suffix}", self.radio))
            .cloned()
    }
    fn tx_locked(&self) -> bool {
        if self.get("tx.locked").is_some_and(|v| v.as_bool()) {
            return true;
        }
        let mine = format!("radio.{}.", self.radio);
        self.interlock
            && self
                .state
                .iter()
                .any(|(k, v)| is_tx_key(k) && !k.starts_with(&mine) && v.as_bool())
    }
}

/// The endpoint served now: a name, or `$var` for a selector.
fn resolve(radio: &str, state: &HashMap<String, Value>) -> Option<String> {
    match radio.strip_prefix('$') {
        Some(var) => state.get(&format!("var.{var}")).map(|v| v.to_string()),
        None => Some(radio.to_string()),
    }
}

async fn client(
    sock: TcpStream,
    peer: SocketAddr,
    cfg: Arc<Config>,
    state: Shared,
    clients: Clients,
    rep: Reporter,
) {
    // Some programs (WaveLogGate) open a connection for every command, so
    // joins and leaves go to the monitor, not the log.
    rep.traffic(format!("client {peer} joined"));
    clients.lock().unwrap().push(peer);
    report_clients(&rep, &clients);
    let _ = sock.set_nodelay(true);
    let (rd, mut wr) = sock.into_split();
    let mut lines = BufReader::new(rd).lines();
    let mut session = Session::default();
    // The radio this client keyed, to release it when the client goes.
    let mut keyed: Option<String> = None;
    while let Ok(Some(line)) = lines.next_line().await {
        let (out, radio) = {
            let st = state.lock().unwrap();
            // Before a selector picked a radio, only the protocol
            // questions (dump_state, ...) get answers.
            let radio = resolve(&cfg.radio, &st).unwrap_or_default();
            let view = View {
                state: &st,
                radio: &radio,
                interlock: cfg.interlock,
            };
            (session.handle(&line, &view, cfg.allow_ptt), radio)
        };
        rep.traffic(format!("{peer} <- {}", line.trim_end()));
        for (suffix, value) in out.sets.into_iter().filter(|_| !radio.is_empty()) {
            let key = format!("radio.{radio}.{suffix}");
            if is_tx_key(&key) {
                keyed = value.as_bool().then(|| key.clone());
            }
            let _ = rep.events.send(Event::Proxy {
                from: rep.name.clone(),
                key,
                value,
            });
        }
        if !out.reply.is_empty() {
            rep.traffic(format!(
                "{peer} -> {}",
                out.reply.trim_end().replace('\n', " | ")
            ));
        }
        if !out.reply.is_empty() && wr.write_all(out.reply.as_bytes()).await.is_err() {
            break;
        }
        if out.close {
            break;
        }
    }
    if let Some(key) = keyed {
        rep.log(format!("client {peer} left while keyed: releasing {key}"));
        let _ = rep.events.send(Event::Proxy {
            from: rep.name.clone(),
            key,
            value: Value::Bool(false),
        });
    }
    clients.lock().unwrap().retain(|c| *c != peer);
    report_clients(&rep, &clients);
    rep.traffic(format!("client {peer} left"));
}
