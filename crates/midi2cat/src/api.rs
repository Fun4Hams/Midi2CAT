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
use midi2cat_core::config::{Feedback, Mapping, Profile};
use midi2cat_core::profile_edit;
use midi2cat_core::state::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use tokio::sync::broadcast;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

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

pub async fn serve(listen: String, events: UnboundedSender<Event>, hub: Hub, path: PathBuf) {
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
        .route("/api/ws", get(ws))
        .with_state(Api {
            events: events.clone(),
            hub,
            path,
        });
    match tokio::net::TcpListener::bind(&listen).await {
        Ok(l) => {
            let _ = events.send(Event::Log(format!("web UI on http://{listen}/")));
            if let Err(e) = axum::serve(l, app).await {
                let _ = events.send(Event::Log(format!("web server stopped: {e}")));
            }
        }
        Err(e) => {
            let _ = events.send(Event::Log(format!(
                "web server: cannot listen on {listen}: {e}"
            )));
        }
    }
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
        let new = profile_edit::replace_mapping(&text, &name, &m)?;
        api.save_and_reload(&new).await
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
    let r = tokio::task::spawn_blocking(|| {
        let names = |io: &dyn Fn() -> Vec<String>| io();
        let inputs = names(&|| {
            midir::MidiInput::new("midi2cat-ports")
                .map(|i| {
                    i.ports()
                        .iter()
                        .filter_map(|p| i.port_name(p).ok())
                        .collect()
                })
                .unwrap_or_default()
        });
        let outputs = names(&|| {
            midir::MidiOutput::new("midi2cat-ports")
                .map(|o| {
                    o.ports()
                        .iter()
                        .filter_map(|p| o.port_name(p).ok())
                        .collect()
                })
                .unwrap_or_default()
        });
        serde_json::json!({ "inputs": inputs, "outputs": outputs })
    })
    .await
    .unwrap_or_default();
    Json(r)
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
