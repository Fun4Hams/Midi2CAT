// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge's own REST API.
//!
//! - `GET  /api/state`              all state values
//! - `GET  /api/state/{key}`        one value
//! - `PUT  /api/state/{key}`        set a value (JSON: number, bool or string)
//! - `POST /api/mappings/{name}`    run a mapping's action (`?pressed=false` to release)
//! - `GET  /api/profile`            the active profile (JSON)
//! - `GET  /api/profile/yaml`       the profile file as text
//! - `PUT  /api/profile/yaml`       replace the profile file (validated) and reload
//! - `POST /api/profile/check`      validate profile text without saving
//! - `POST /api/profile/reload`     load the profile file again
//! - `POST /api/mappings`           add a mapping (JSON), e.g. from MIDI-learn
//! - `PUT  /api/mappings/{name}`    replace a mapping (JSON), in place
//! - `DELETE /api/mappings/{name}`  remove a mapping
//! - `POST /api/feedback`           add a feedback rule (JSON)
//! - `GET  /api/status`             surfaces and endpoints: connected or not
//! - `GET  /api/midi/ports`         MIDI ports of this computer
//! - `GET  /api/serial/ports`       serial ports of this computer
//! - `GET  /api/host?to=IP`         this computer's address on the way to IP
//! - `PUT  /api/surfaces/{name}`    add or replace a surface (JSON)
//! - `DELETE /api/surfaces/{name}`  remove a surface
//! - `PUT  /api/endpoints/{name}`   add or replace an endpoint (JSON)
//! - `DELETE /api/endpoints/{name}` remove an endpoint
//! - `PUT  /api/selectors/{name}`   add or replace a selector (JSON list of choices)
//! - `DELETE /api/selectors/{name}` remove a selector
//! - `POST /api/endpoints/test`     connect to an endpoint once and read the frequency
//! - `GET  /api/starters`           ready-made mappings (from the examples)
//! - `POST /api/starters/{id}`      add them for `{surface, endpoint}`
//! - `GET  /api/ws`                 WebSocket with live events (see `hub.rs`)
//! - `GET  /`                       the web UI

use crate::endpoint_util::json_to_value;
use crate::hub::Hub;
use crate::runtime::Event;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use midi2cat_core::config::{Endpoint, Feedback, Mapping, Profile, Surface};
use midi2cat_core::profile_edit;
use midi2cat_core::state::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::sync::broadcast;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use tokio::sync::watch;

pub enum ApiRequest {
    GetState(oneshot::Sender<BTreeMap<String, Value>>),
    SetState {
        key: String,
        value: Value,
        reply: oneshot::Sender<()>,
    },
    Trigger {
        name: String,
        pressed: bool,
        reply: oneshot::Sender<bool>,
    },
    GetProfile(oneshot::Sender<serde_json::Value>),
    Reload(oneshot::Sender<Result<String, String>>),
}

#[derive(Clone)]
struct Api {
    events: UnboundedSender<Event>,
    hub: Hub,
    path: PathBuf,
    /// The web UI's address; a change moves the server to it.
    listen: std::sync::Arc<watch::Sender<String>>,
    /// The `--listen` given on the command line, which wins over the profile
    /// at the next start.
    flag: Option<String>,
}

impl Api {
    async fn ask<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<T>) -> ApiRequest,
    ) -> Result<T, StatusCode> {
        let (tx, rx) = oneshot::channel();
        self.events
            .send(Event::Api(make(tx)))
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        rx.await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
    }
}

pub async fn serve(
    listen: String,
    flag: Option<String>,
    events: UnboundedSender<Event>,
    hub: Hub,
    path: PathBuf,
) {
    let (listen_tx, mut listen_rx) = watch::channel(listen);
    let app = Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route(
            "/app.js",
            get(|| async { static_file("text/javascript", APP_JS) }),
        )
        .route(
            "/style.css",
            get(|| async { static_file("text/css", STYLE_CSS) }),
        )
        .route(
            "/commands.json",
            get(|| async { static_file("application/json", COMMANDS_JSON) }),
        )
        .route("/api/state", get(all_state))
        .route("/api/state/{key}", get(one_state).put(set_state))
        .route("/api/mappings", post(add_mapping))
        .route("/api/feedback", post(add_feedback))
        .route(
            "/api/mappings/{name}",
            post(trigger).put(update_mapping).delete(delete_mapping),
        )
        .route("/api/profile", get(profile))
        .route(
            "/api/profile/yaml",
            get(profile_yaml).put(save_profile_yaml),
        )
        .route("/api/profile/check", post(check_profile))
        .route("/api/profile/reload", post(reload))
        .route("/api/status", get(status))
        .route("/api/midi/ports", get(midi_ports))
        .route("/api/serial/ports", get(serial_ports))
        .route("/api/host", get(host_address))
        .route("/api/server", get(get_server).put(put_server))
        .route(
            "/api/surfaces/{name}",
            axum::routing::put(put_surface).delete(delete_surface),
        )
        .route(
            "/api/endpoints/{name}",
            axum::routing::put(put_endpoint).delete(delete_endpoint),
        )
        .route(
            "/api/selectors/{name}",
            axum::routing::put(put_selector).delete(delete_selector),
        )
        .route("/api/endpoints/test", post(test_endpoint))
        .route("/api/starters", get(starters))
        .route("/api/starters/{id}", post(apply_starter))
        .route("/api/ws", get(ws))
        .with_state(Api {
            events: events.clone(),
            hub,
            path,
            listen: std::sync::Arc::new(listen_tx),
            flag,
        });
    let mut current: Option<String> = None;
    loop {
        let wanted = listen_rx.borrow_and_update().clone();
        let listener = match tokio::net::TcpListener::bind(&wanted).await {
            Ok(l) => Some((wanted.clone(), l)),
            Err(e) => {
                let _ = events.send(Event::Log(format!(
                    "web server: cannot listen on {wanted}: {e}"
                )));
                // Go back to the address that worked, if there was one.
                match &current {
                    Some(old) => tokio::net::TcpListener::bind(old)
                        .await
                        .ok()
                        .map(|l| (old.clone(), l)),
                    None => None,
                }
            }
        };
        let Some((addr, l)) = listener else { return };
        let _ = events.send(Event::Log(format!("web UI on http://{addr}/")));
        current = Some(addr);
        let server = tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
            l,
            app.clone(),
        )));
        if listen_rx.changed().await.is_err() {
            let _ = server.await;
            return;
        }
        // Let the answer to the change reach the page, then move. Aborting
        // also closes open WebSockets, which a graceful stop would wait for.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        server.abort();
        let _ = server.await;
    }
}

/// The web UI's address: in use now, in the profile, and from `--listen`.
async fn get_server(State(api): State<Api>) -> Json<serde_json::Value> {
    let profile = api
        .read_profile()
        .ok()
        .and_then(|t| Profile::from_yaml(&t).ok())
        .and_then(|p| p.server.map(|s| s.listen));
    let in_use = api.listen.borrow().clone();
    let port = in_use.rsplit(':').next().unwrap_or("8737").to_string();
    let lan = crate::xctl_surface::local_address_towards("192.0.2.1")
        .map(|ip| format!("http://{ip}:{port}/"));
    Json(serde_json::json!({
        "in_use": in_use,
        "profile": profile,
        "flag": api.flag,
        "lan_url": lan,
    }))
}

#[derive(serde::Deserialize)]
struct ServerBody {
    listen: String,
}

/// Save a new address to the profile and move the web UI there now.
async fn put_server(State(api): State<Api>, Json(body): Json<ServerBody>) -> impl IntoResponse {
    let listen = body.listen.trim().to_string();
    // On another port the new address can be tried first, so a busy port
    // is reported instead of saved. (The same port is still taken by us.)
    let port = |a: &str| a.rsplit(':').next().map(str::to_string);
    let current = api.listen.borrow().clone();
    if profile_edit::check_listen(&listen).is_ok() && port(&listen) != port(&current) {
        if let Err(e) = tokio::net::TcpListener::bind(&listen).await {
            return outcome(Err(format!("cannot listen on {listen}: {e}")));
        }
    }
    let r = (|| {
        let text = api.read_profile()?;
        let new = profile_edit::set_server_listen(&text, &listen)?;
        api.write_profile(&new)?;
        let mut msg = format!("Saved. The web UI now listens on {listen}.");
        if let Some(f) = &api.flag {
            msg.push_str(&format!(
                " Note: the bridge was started with --listen {f}, which wins at the next start; remove it (or reinstall the autostart service) to keep this setting."
            ));
        }
        Ok(msg)
    })();
    if r.is_ok() {
        api.listen.send_replace(listen);
    }
    outcome(r)
}

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const STYLE_CSS: &str = include_str!("../web/style.css");
/// Command reference, built by tools/build_catalog.py.
const COMMANDS_JSON: &str = include_str!("../web/commands.json");

fn static_file(mime: &'static str, body: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, mime)], body)
}

#[derive(serde::Serialize)]
struct Outcome {
    ok: bool,
    message: String,
}

fn outcome(r: Result<String, String>) -> (StatusCode, Json<Outcome>) {
    match r {
        Ok(message) => (StatusCode::OK, Json(Outcome { ok: true, message })),
        Err(message) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(Outcome { ok: false, message }),
        ),
    }
}

impl Api {
    async fn reload(&self) -> Result<String, String> {
        self.ask(ApiRequest::Reload)
            .await
            .map_err(|_| "the bridge is not running".to_string())?
    }

    fn read_profile(&self) -> Result<String, String> {
        std::fs::read_to_string(&self.path)
            .map_err(|e| format!("cannot read {}: {e}", self.path.display()))
    }

    /// Write the profile file; the previous version is kept as `.bak`.
    fn write_profile(&self, text: &str) -> Result<(), String> {
        let bak = self.path.with_extension("yaml.bak");
        let _ = std::fs::copy(&self.path, bak);
        std::fs::write(&self.path, text)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))
    }

    async fn save_and_reload(&self, text: &str) -> Result<String, String> {
        Profile::from_yaml(text).map_err(|e| e.to_string())?;
        self.write_profile(text)?;
        self.reload().await
    }
}

async fn profile_yaml(State(api): State<Api>) -> Result<String, (StatusCode, String)> {
    api.read_profile()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn save_profile_yaml(State(api): State<Api>, body: String) -> impl IntoResponse {
    outcome(api.save_and_reload(&body).await)
}

async fn check_profile(body: String) -> impl IntoResponse {
    outcome(
        Profile::from_yaml(&body)
            .map(|p| {
                format!(
                    "OK: {} surfaces, {} endpoints, {} mappings, {} feedback rules",
                    p.surfaces.len(),
                    p.endpoints.len(),
                    p.mappings.len(),
                    p.feedback.len()
                )
            })
            .map_err(|e| e.to_string()),
    )
}

async fn reload(State(api): State<Api>) -> impl IntoResponse {
    outcome(api.reload().await)
}

async fn add_mapping(
    State(api): State<Api>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        let m: Mapping = serde_json::from_value(body).map_err(|e| format!("mapping: {e}"))?;
        let text = api.read_profile()?;
        let new = profile_edit::insert_mapping(&text, &m)?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn add_feedback(
    State(api): State<Api>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        let f: Feedback = serde_json::from_value(body).map_err(|e| format!("feedback: {e}"))?;
        let text = api.read_profile()?;
        let new = profile_edit::insert_feedback(&text, &f)?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn update_mapping(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let r = async {
        let m: Mapping = serde_json::from_value(body).map_err(|e| format!("mapping: {e}"))?;
        let text = api.read_profile()?;
        let (new, moved) = profile_edit::replace_mapping_and_feedback(&text, &name, &m)?;
        let msg = api.save_and_reload(&new).await?;
        Ok(match moved {
            0 => msg,
            1 => format!("{msg}; its feedback now follows the new key too"),
            n => format!("{msg}; {n} feedback rules now follow the new key too"),
        })
    }
    .await;
    outcome(r)
}

async fn delete_mapping(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    let r = async {
        let text = api.read_profile()?;
        let new = profile_edit::remove_mapping(&text, &name)?;
        api.save_and_reload(&new).await
    }
    .await;
    outcome(r)
}

async fn status(State(api): State<Api>) -> Json<serde_json::Value> {
    Json(serde_json::to_value(api.hub.status_snapshot()).unwrap_or_default())
}

async fn midi_ports() -> Json<serde_json::Value> {
    let (inputs, outputs) = tokio::task::spawn_blocking(crate::runtime::midi_ports)
        .await
        .unwrap_or_default();
    Json(serde_json::json!({ "inputs": inputs, "outputs": outputs }))
}

fn valid_name(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(())
    } else {
        Err("use letters, digits, '_' and '-' for the name".into())
    }
}

async fn put_entry(
    api: &Api,
    section: &str,
    name: &str,
    body: serde_json::Value,
) -> Result<String, String> {
    valid_name(name)?;
    // Check the shape first, for a clear message.
    match section {
        "surfaces" => serde_json::from_value::<Surface>(body.clone()).map(|_| ()),
        "selectors" => serde_json::from_value::<Vec<String>>(body.clone()).map(|_| ()),
        _ => serde_json::from_value::<Endpoint>(body.clone()).map(|_| ()),
    }
    .map_err(|e| format!("{name}: {e}"))?;
    let text = api.read_profile()?;
    let new = profile_edit::upsert_map_entry(&text, section, name, &body)?;
    api.save_and_reload(&new).await
}

async fn delete_entry(api: &Api, section: &str, name: &str) -> Result<String, String> {
    let text = api.read_profile()?;
    let new = profile_edit::remove_map_entry(&text, section, name).map_err(|e| {
        if e.contains("unknown") || e.contains("not defined") {
            format!("'{name}' is still used by mappings or feedback; remove those first ({e})")
        } else {
            e
        }
    })?;
    api.save_and_reload(&new).await
}

async fn put_surface(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    outcome(put_entry(&api, "surfaces", &name, body).await)
}

async fn delete_surface(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    outcome(delete_entry(&api, "surfaces", &name).await)
}

async fn put_endpoint(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    outcome(put_entry(&api, "endpoints", &name, body).await)
}

async fn delete_endpoint(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    outcome(delete_entry(&api, "endpoints", &name).await)
}

/// A selector: the list of choices, e.g. `["thetis", "ftx1"]`.
async fn put_selector(
    State(api): State<Api>,
    Path(name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    outcome(put_entry(&api, "selectors", &name, body).await)
}

async fn delete_selector(State(api): State<Api>, Path(name): Path<String>) -> impl IntoResponse {
    outcome(delete_entry(&api, "selectors", &name).await)
}

async fn test_endpoint(Json(body): Json<serde_json::Value>) -> Json<crate::probe::ProbeResult> {
    let r = match serde_json::from_value::<Endpoint>(body) {
        Ok(ep) => crate::probe::probe(&ep).await,
        Err(e) => crate::probe::ProbeResult {
            ok: false,
            detail: format!("endpoint: {e}"),
            freq: None,
        },
    };
    Json(r)
}

async fn serial_ports() -> Json<serde_json::Value> {
    let ports = tokio::task::spawn_blocking(|| {
        tokio_serial::available_ports()
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let desc = match p.port_type {
                    tokio_serial::SerialPortType::UsbPort(u) => [u.manufacturer, u.product]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" "),
                    tokio_serial::SerialPortType::BluetoothPort => "Bluetooth".into(),
                    _ => String::new(),
                };
                serde_json::json!({ "port": p.port_name, "description": desc })
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    Json(serde_json::json!({ "ports": ports }))
}

#[derive(serde::Deserialize)]
struct HostQuery {
    to: String,
}

async fn host_address(Query(q): Query<HostQuery>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "address": crate::xctl_surface::local_address_towards(&q.to) }))
}

/// The example profiles, offered as ready-made mappings.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "rigctld-mackie-platform-m",
        include_str!("../../../examples/rigctld-mackie-platform-m.yaml"),
    ),
    (
        "logger-n1mm-rotator",
        include_str!("../../../examples/logger-n1mm-rotator.yaml"),
    ),
    (
        "rotctld-xtouch-one",
        include_str!("../../../examples/rotctld-xtouch-one.yaml"),
    ),
    (
        "rigctld-station",
        include_str!("../../../examples/rigctld-station.yaml"),
    ),
    (
        "tci-akai-apc-mini",
        include_str!("../../../examples/tci-akai-apc-mini.yaml"),
    ),
    (
        "tci-akai-midimix",
        include_str!("../../../examples/tci-akai-midimix.yaml"),
    ),
    (
        "tci-arturia-beatstep",
        include_str!("../../../examples/tci-arturia-beatstep.yaml"),
    ),
    (
        "tci-hercules-djcontrol",
        include_str!("../../../examples/tci-hercules-djcontrol.yaml"),
    ),
    (
        "tci-launch-control-xl",
        include_str!("../../../examples/tci-launch-control-xl.yaml"),
    ),
    (
        "tci-launchpad-mini-mk3",
        include_str!("../../../examples/tci-launchpad-mini-mk3.yaml"),
    ),
    (
        "tci-presonus-faderport",
        include_str!("../../../examples/tci-presonus-faderport.yaml"),
    ),
    (
        "tci-streamdeck",
        include_str!("../../../examples/tci-streamdeck.yaml"),
    ),
    (
        "tci-xtouch-mini",
        include_str!("../../../examples/tci-xtouch-mini.yaml"),
    ),
    (
        "thetis-xtouch-one",
        include_str!("../../../examples/thetis-xtouch-one.yaml"),
    ),
    (
        "thetis-xtouch-universal",
        include_str!("../../../examples/thetis-xtouch-universal.yaml"),
    ),
    (
        "icom-ic7300-xtouch-one",
        include_str!("../../../examples/icom-ic7300-xtouch-one.yaml"),
    ),
    (
        "yaesu-ftx1-xtouch-one",
        include_str!("../../../examples/yaesu-ftx1-xtouch-one.yaml"),
    ),
];

fn templates() -> Vec<midi2cat_core::starter::Template> {
    EXAMPLES
        .iter()
        .filter_map(|(id, text)| midi2cat_core::starter::parse(id, text))
        .collect()
}

async fn starters() -> Json<serde_json::Value> {
    let list: Vec<_> = templates()
        .iter()
        .map(|t| {
            let (kind, dialect) = match &t.endpoint {
                Endpoint::Kenwood { dialect, .. } => {
                    ("kenwood", serde_json::to_value(dialect).unwrap_or_default())
                }
                e => (
                    match e {
                        Endpoint::Tci { .. } => "tci",
                        Endpoint::Rigctld { .. } => "rigctld",
                        Endpoint::Mqtt { .. } => "mqtt",
                        Endpoint::Icom { .. } => "icom",
                        Endpoint::Rotctld { .. } => "rotctld",
                        Endpoint::AntennaGenius { .. } => "antenna_genius",
                        Endpoint::Logger { .. } => "logger",
                        _ => "http",
                    },
                    serde_json::Value::Null,
                ),
            };
            serde_json::json!({
                "id": t.id,
                "title": t.title,
                "notes": t.notes,
                "device": t.device(),
                "port": t.port(),
                "surface": serde_json::to_value(&t.surface).unwrap_or_default(),
                "endpoint_kind": kind,
                "dialect": dialect,
                "mappings": t.profile.mappings.len(),
            })
        })
        .collect();
    Json(serde_json::json!({ "starters": list }))
}

#[derive(serde::Deserialize)]
struct StarterTarget {
    surface: String,
    endpoint: String,
}

async fn apply_starter(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(to): Json<StarterTarget>,
) -> impl IntoResponse {
    let r = async {
        let t = templates()
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| format!("no ready-made mappings named '{id}'"))?;
        let text = api.read_profile()?;
        let (new, n, k) = t.apply(&text, &to.surface, &to.endpoint)?;
        if n == 0 {
            return Ok("nothing added: these mappings are already in the profile".to_string());
        }
        api.save_and_reload(&new).await?;
        Ok(format!(
            "added {n} mappings and {k} feedback rules from “{}”",
            t.title
        ))
    }
    .await;
    outcome(r)
}

async fn ws(State(api): State<Api>, upgrade: WebSocketUpgrade) -> impl IntoResponse {
    upgrade.on_upgrade(move |socket| ws_session(api, socket))
}

async fn ws_session(api: Api, mut socket: WebSocket) {
    let mut rx = api.hub.subscribe();
    let state = api.ask(ApiRequest::GetState).await.unwrap_or_default();
    let profile = api.ask(ApiRequest::GetProfile).await.unwrap_or_default();
    let hello = serde_json::json!({
        "t": "hello",
        "version": env!("CARGO_PKG_VERSION"),
        "path": api.path.display().to_string(),
        "state": state,
        "status": api.hub.status_snapshot(),
        "profile": profile,
        "logs": api.hub.recent_logs(),
    });
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::select! {
            ev = rx.recv() => {
                let text: String = match ev {
                    Ok(t) => t.to_string(),
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        format!("{{\"t\":\"lagged\",\"skipped\":{n}}}")
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    return;
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

async fn all_state(State(api): State<Api>) -> Result<Json<BTreeMap<String, Value>>, StatusCode> {
    api.ask(ApiRequest::GetState).await.map(Json)
}

async fn one_state(
    State(api): State<Api>,
    Path(key): Path<String>,
) -> Result<Json<Value>, StatusCode> {
    let all = api.ask(ApiRequest::GetState).await?;
    all.get(&key)
        .cloned()
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn set_state(
    State(api): State<Api>,
    Path(key): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Result<StatusCode, StatusCode> {
    let value = json_to_value(&body).ok_or(StatusCode::BAD_REQUEST)?;
    api.ask(|reply| ApiRequest::SetState { key, value, reply })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(serde::Deserialize)]
struct TriggerQuery {
    pressed: Option<bool>,
}

async fn trigger(
    State(api): State<Api>,
    Path(name): Path<String>,
    Query(q): Query<TriggerQuery>,
) -> Result<StatusCode, StatusCode> {
    let pressed = q.pressed.unwrap_or(true);
    let found = api
        .ask(|reply| ApiRequest::Trigger {
            name,
            pressed,
            reply,
        })
        .await?;
    Ok(if found {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    })
}

async fn profile(State(api): State<Api>) -> Result<Json<serde_json::Value>, StatusCode> {
    api.ask(ApiRequest::GetProfile).await.map(Json)
}

#[cfg(test)]
mod starter_tests {
    use super::*;

    /// Every single-radio example can be applied to a fresh profile.
    #[test]
    fn all_examples_apply() {
        let ts = templates();
        assert!(ts.len() >= 10, "{}", ts.len());
        for t in ts {
            let s = serde_json::to_value(&t.surface).unwrap();
            let e = serde_json::to_value(&t.endpoint).unwrap();
            let text = "name: t\nsurfaces: {}\nendpoints: {}\nmappings: []\nfeedback: []\n";
            let text = profile_edit::upsert_map_entry(text, "surfaces", "ctl", &s).unwrap();
            let text = profile_edit::upsert_map_entry(&text, "endpoints", "rig", &e).unwrap();
            let (_, n, _) = t
                .apply(&text, "ctl", "rig")
                .unwrap_or_else(|e| panic!("{}: {e}", t.id));
            assert!(n > 0, "{}", t.id);
        }
    }
}
