// SPDX-License-Identifier: GPL-3.0-or-later
//! HTTP endpoint: requests as actions, polled values as feedback.
//! HTTP and HTTPS.

use crate::endpoint_util::{json_to_value, parse_payload, Reporter};
use crate::runtime::{EndpointCmd, Event};
use midi2cat_core::config::HttpPoll;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub async fn run(
    name: String,
    base_url: String,
    headers: BTreeMap<String, String>,
    auth: Option<(String, Option<String>)>,
    polls: Vec<HttpPoll>,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "http", events);
    crate::endpoint_util::ensure_tls();
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            rep.log(format!("HTTP client: {e}"));
            return;
        }
    };
    let base = base_url.trim_end_matches('/').to_string();
    let url = move |path: &str| format!("{base}/{}", path.trim_start_matches('/'));

    for p in polls {
        let (client, rep, url, headers, auth) = (
            client.clone(),
            rep.clone(),
            url(&p.path),
            headers.clone(),
            auth.clone(),
        );
        tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(p.interval_ms.max(100)));
            iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                iv.tick().await;
                let mut req = client.get(&url);
                for (k, v) in &headers {
                    req = req.header(k, v);
                }
                if let Some((u, pw)) = &auth {
                    req = req.basic_auth(u, pw.as_deref());
                }
                match req.send().await {
                    Ok(resp) => {
                        let Ok(body) = resp.text().await else {
                            continue;
                        };
                        rep.traffic(format!("<- {url}: {body}"));
                        match &p.json {
                            Some(ptr) => {
                                let v = serde_json::from_str::<serde_json::Value>(&body)
                                    .ok()
                                    .and_then(|j| j.pointer(ptr).and_then(json_to_value));
                                if let Some(v) = v {
                                    rep.state(&p.name, v);
                                }
                            }
                            None => {
                                for (sub, v) in parse_payload(&body) {
                                    rep.state(&format!("{}{sub}", p.name), v);
                                }
                            }
                        }
                    }
                    Err(e) => rep.traffic(format!("poll {url}: {e}")),
                }
            }
        });
    }

    while let Some(c) = cmds.recv().await {
        let EndpointCmd::Http { method, path, body } = c else {
            continue;
        };
        let u = url(&path);
        let m = reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes())
            .unwrap_or(reqwest::Method::POST);
        rep.traffic(format!("-> {m} {u} {}", body.as_deref().unwrap_or("")));
        let mut req = client.request(m, &u);
        for (k, v) in &headers {
            req = req.header(k, v);
        }
        if let Some((u, pw)) = &auth {
            req = req.basic_auth(u, pw.as_deref());
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        let rep = rep.clone();
        tokio::spawn(async move {
            match req.send().await {
                Ok(r) if !r.status().is_success() => rep.log(format!("{u}: HTTP {}", r.status())),
                Ok(_) => {}
                Err(e) => rep.log(format!("{u}: {e}")),
            }
        });
    }
}
