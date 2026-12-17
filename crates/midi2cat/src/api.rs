// SPDX-License-Identifier: GPL-3.0-or-later
//! The bridge's own REST API.
//!
//! - `GET  /api/state`              all state values
//! - `GET  /api/state/{key}`        one value
//! - `PUT  /api/state/{key}`        set a value (JSON: number, bool or string)
//! - `POST /api/mappings/{name}`    run a mapping's action (`?pressed=false` to release)
//! - `GET  /api/profile`            the active profile

use crate::endpoint_util::json_to_value;
use crate::runtime::Event;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use midi2cat_core::state::Value;
use std::collections::BTreeMap;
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
}

#[derive(Clone)]
struct Api {
    events: UnboundedSender<Event>,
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

pub async fn serve(listen: String, events: UnboundedSender<Event>) {
    let app = Router::new()
        .route("/api/state", get(all_state))
        .route("/api/state/{key}", get(one_state).put(set_state))
        .route("/api/mappings/{name}", post(trigger))
        .route("/api/profile", get(profile))
        .with_state(Api {
            events: events.clone(),
        });
    match tokio::net::TcpListener::bind(&listen).await {
        Ok(l) => {
            let _ = events.send(Event::Log(format!("REST API on http://{listen}/api/state")));
            if let Err(e) = axum::serve(l, app).await {
                let _ = events.send(Event::Log(format!("REST API stopped: {e}")));
            }
        }
        Err(e) => {
            let _ = events.send(Event::Log(format!(
                "REST API: cannot listen on {listen}: {e}"
            )));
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
