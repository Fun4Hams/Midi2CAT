// SPDX-License-Identifier: GPL-3.0-or-later
//! Wavelog endpoint: reports radios to Wavelog accounts (like WaveLogGate)
//! and answers Wavelog's QSY requests. Formats live in
//! `shackhub_core::wavelog`.

use crate::endpoint_util::Reporter;
use crate::runtime::{EndpointCmd, Event};
use axum::extract::Request;
use axum::http::{header, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use shackhub_core::config::{WavelogAccount, WavelogRadio};
use shackhub_core::formula;
use shackhub_core::state::{StateStore, Value};
use shackhub_core::wavelog::{self as wl, RadioStatus};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

/// At most one update per radio and account in this time.
const MIN_GAP: Duration = Duration::from_millis(1000);
/// Send again after this even without a change, so Wavelog keeps the radio.
const HEARTBEAT: Duration = Duration::from_secs(300);

pub struct Config {
    pub url: String,
    pub accounts: BTreeMap<String, WavelogAccount>,
    pub radios: BTreeMap<String, WavelogRadio>,
    pub qsy_listen: String,
    pub cat_url: Option<String>,
    pub qsy_secret: Option<String>,
    pub insecure: bool,
}

/// The base address Wavelog's page calls for QSY.
fn cat_base(cfg: &Config) -> Option<String> {
    if let Some(u) = &cfg.cat_url {
        return Some(u.trim_end_matches('/').to_string());
    }
    if cfg.qsy_listen == "off" {
        return None;
    }
    let addr = cfg.qsy_listen.replace("0.0.0.0", "127.0.0.1");
    Some(format!("http://{addr}"))
}

/// The QSY address of one radio, as Wavelog stores it.
pub fn radio_cat_url(base: &str, secret: Option<&str>, radio: &str) -> String {
    match secret.filter(|s| !s.is_empty()) {
        Some(s) => format!("{base}/{s}/{radio}"),
        None => format!("{base}/{radio}"),
    }
}

struct Sent {
    status: RadioStatus,
    at: Instant,
}

pub async fn run(
    name: String,
    cfg: Config,
    mut cmds: UnboundedReceiver<EndpointCmd>,
    events: UnboundedSender<Event>,
) {
    let rep = Reporter::new(&name, "radio", events.clone());
    crate::endpoint_util::ensure_tls();
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .user_agent(concat!("ShackHub/", env!("CARGO_PKG_VERSION")))
        .danger_accept_invalid_certs(cfg.insecure)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            rep.log(format!("HTTP client: {e}"));
            return;
        }
    };

    // Keys that matter: status keys and the keys used in power formulas.
    let mut watched: HashMap<String, Vec<String>> = HashMap::new();
    for (r, rc) in &cfg.radios {
        let mut keys: Vec<String> = wl::status_keys(r).into();
        if let Some(p) = &rc.power {
            if formula::is_formula(p) {
                keys.extend(formula::keys(p));
            } else {
                keys.push(p.trim().to_string());
            }
        }
        for k in keys {
            watched.entry(k).or_default().push(r.clone());
        }
    }

    let mut assign: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (r, rc) in &cfg.radios {
        assign.insert(r.clone(), rc.accounts.clone());
        rep.state(&format!("assign.{r}"), Value::Text(rc.accounts.join(",")));
    }

    let base = cat_base(&cfg);
    let mut _qsy = None;
    if cfg.qsy_listen != "off" {
        let default_radio = cfg.radios.keys().next().cloned();
        let radios: HashSet<String> = cfg.radios.keys().cloned().collect();
        _qsy = Some(crate::endpoint_util::AbortOnDrop(tokio::spawn(qsy_server(
            cfg.qsy_listen.clone(),
            cfg.qsy_secret.clone(),
            radios,
            default_radio,
            rep.clone(),
            events.clone(),
        ))));
    }
    if let Some(b) = &base {
        for r in cfg.radios.keys() {
            let u = radio_cat_url(b, cfg.qsy_secret.as_deref(), r);
            rep.state(&format!("cat_url.{r}"), Value::Text(u));
        }
    }
    rep.log(format!(
        "reporting {} radio(s) to {} account(s) at {}",
        cfg.radios.len(),
        cfg.accounts.len(),
        wl::api_base(&cfg.url)
    ));

    // Results of the requests come back here: (account, ok, message).
    let (res_tx, mut res_rx) = unbounded_channel::<(String, bool, String)>();
    let mut account_ok: HashMap<String, bool> = HashMap::new();

    let mut state = StateStore::default();
    let mut dirty: HashSet<String> = cfg.radios.keys().cloned().collect();
    let mut sent: HashMap<(String, String), Sent> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut heartbeat = tokio::time::interval(Duration::from_secs(30));

    loop {
        tokio::select! {
            c = cmds.recv() => {
                let Some(c) = c else { return };
                match c {
                    EndpointCmd::Observe { key, value } => {
                        if let Some(rs) = watched.get(&key) {
                            if state.set(key, value) {
                                dirty.extend(rs.iter().cloned());
                            }
                        }
                    }
                    EndpointCmd::Set { key, value } => {
                        let Some(sfx) = rep.suffix(&key) else { continue };
                        let Some(r) = sfx.strip_prefix("assign.") else {
                            rep.log(format!("{sfx} cannot be set"));
                            continue;
                        };
                        if !cfg.radios.contains_key(r) {
                            rep.log(format!("assign: unknown radio '{r}'"));
                            continue;
                        }
                        let text = match &value { Value::Bool(false) => String::new(), v => v.to_string() };
                        let mut list = wl::parse_assign(&text);
                        list.retain(|a| {
                            let known = cfg.accounts.contains_key(a);
                            if !known { rep.log(format!("assign {r}: unknown account '{a}'")); }
                            known
                        });
                        rep.log(format!("{r} now reports to: {}", if list.is_empty() { "nobody".into() } else { list.join(", ") }));
                        rep.state(&format!("assign.{r}"), Value::Text(list.join(",")));
                        assign.insert(r.to_string(), list);
                        dirty.insert(r.to_string());
                    }
                    _ => {}
                }
            }
            Some((acct, ok, msg)) = res_rx.recv() => {
                if account_ok.get(&acct) != Some(&ok) {
                    rep.state(&format!("account.{acct}.ok"), Value::Bool(ok));
                    if ok {
                        rep.log(format!("connected: account {acct} accepts updates"));
                    } else {
                        rep.log(format!("account {acct}: {msg}"));
                    }
                    account_ok.insert(acct, ok);
                }
            }
            _ = heartbeat.tick() => {
                let now = Instant::now();
                for ((r, _), s) in &sent {
                    if now.duration_since(s.at) >= HEARTBEAT {
                        dirty.insert(r.clone());
                    }
                }
            }
            _ = tick.tick() => {
                if dirty.is_empty() { continue; }
                let now = Instant::now();
                let mut later = HashSet::new();
                for r in dirty.drain() {
                    let Some(rc) = cfg.radios.get(&r) else { continue };
                    let power = rc.power.as_deref().and_then(|p| power_of(p, &state));
                    let Some(st) = wl::status_from(&r, |k| state.get(k).cloned(), power) else { continue };
                    let wl_name = rc.name.clone().unwrap_or_else(|| r.clone());
                    let cat = base.as_deref().map(|b| radio_cat_url(b, cfg.qsy_secret.as_deref(), &r));
                    for acct in assign.get(&r).into_iter().flatten() {
                        let Some(a) = cfg.accounts.get(acct) else { continue };
                        let k = (r.clone(), acct.clone());
                        if let Some(prev) = sent.get(&k) {
                            let age = now.duration_since(prev.at);
                            if prev.status == st && age < HEARTBEAT { continue; }
                            if age < MIN_GAP { later.insert(r.clone()); continue; }
                        }
                        sent.insert(k, Sent { status: st.clone(), at: now });
                        let body = wl::payload(&st, &wl_name, &a.token, cat.as_deref());
                        rep.traffic(format!("-> {acct}: {body}"));
                        tokio::spawn(post(
                            client.clone(),
                            wl::radio_url(&cfg.url, &a.token),
                            a.token.clone(),
                            body,
                            acct.clone(),
                            res_tx.clone(),
                        ));
                    }
                }
                dirty = later;
            }
        }
    }
}

fn power_of(p: &str, state: &StateStore) -> Option<f64> {
    if formula::is_formula(p) {
        formula::eval(p, state, None).ok().and_then(|v| v.as_f64())
    } else {
        state.get(p.trim()).and_then(|v| v.as_f64())
    }
}

async fn post(
    client: reqwest::Client,
    url: String,
    token: String,
    body: serde_json::Value,
    acct: String,
    res: UnboundedSender<(String, bool, String)>,
) {
    let mut req = client
        .post(&url)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .body(body.to_string());
    if wl::is_v2(&token) {
        req = req.bearer_auth(&token);
    }
    let r = match req.send().await {
        Ok(resp) if resp.status().is_success() => (true, String::new()),
        Ok(resp) => {
            let code = resp.status();
            let text = resp.text().await.unwrap_or_default();
            (false, format!("{url} answered {code}: {}", short(&text)))
        }
        Err(e) => (false, format!("{url}: {e}")),
    };
    let _ = res.send((acct, r.0, r.1));
}

fn short(s: &str) -> String {
    let s = s.trim();
    if s.chars().count() > 160 {
        format!("{}…", s.chars().take(160).collect::<String>())
    } else {
        s.to_string()
    }
}

/// Answers `[/<secret>][/<radio>]/<Hz>[/<mode>]` from Wavelog's page.
async fn qsy_server(
    listen: String,
    secret: Option<String>,
    radios: HashSet<String>,
    default_radio: Option<String>,
    rep: Reporter,
    events: UnboundedSender<Event>,
) {
    let mut backoff = Duration::from_secs(1);
    let listener = loop {
        match tokio::net::TcpListener::bind(&listen).await {
            Ok(l) => break l,
            Err(e) => {
                rep.log(format!("QSY: cannot listen on {listen}: {e}"));
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(60));
            }
        }
    };
    rep.log(format!("QSY requests from Wavelog on http://{listen}"));
    let log = rep.clone();
    let handler = move |req: Request| {
        let (secret, radios, default_radio, rep, events) = (
            secret.clone(),
            radios.clone(),
            default_radio.clone(),
            rep.clone(),
            events.clone(),
        );
        async move {
            if req.method() == Method::OPTIONS {
                return cors(StatusCode::NO_CONTENT, "");
            }
            let q = match wl::parse_qsy_path(req.uri().path(), secret.as_deref()) {
                Ok(q) => q,
                Err(e) => return cors(StatusCode::BAD_REQUEST, &e),
            };
            let Some(radio) = q.radio.clone().or(default_radio) else {
                return cors(StatusCode::NOT_FOUND, "no radio");
            };
            if !radios.contains(&radio) {
                return cors(StatusCode::NOT_FOUND, "unknown radio");
            }
            let _ = events.send(Event::Command {
                key: format!("radio.{radio}.rx1.vfo.a.freq"),
                value: Value::Number(q.hz as f64),
            });
            if let Some(m) = &q.mode {
                let _ = events.send(Event::Command {
                    key: format!("radio.{radio}.rx1.mode"),
                    value: Value::Text(m.clone()),
                });
            }
            let text = format!("{radio} {} {}", q.hz, q.mode.as_deref().unwrap_or(""));
            rep.state("qsy", Value::Text(text.trim().to_string()));
            rep.traffic(format!("<- QSY {text}"));
            cors(StatusCode::OK, "OK")
        }
    };
    let app = axum::Router::new().fallback(handler);
    if let Err(e) = axum::serve(listener, app).await {
        log.log(format!("QSY server: {e}"));
    }
}

fn cors(code: StatusCode, body: &str) -> Response {
    (
        code,
        [
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, OPTIONS"),
            (
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                "Content-Type, Authorization, X-Requested-With",
            ),
            (header::ACCESS_CONTROL_MAX_AGE, "86400"),
            // Chrome asks before a public page may call 127.0.0.1.
            (
                header::HeaderName::from_static("access-control-allow-private-network"),
                "true",
            ),
        ],
        body.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn cfg(url: String, qsy: String) -> Config {
        let mut accounts = BTreeMap::new();
        accounts.insert(
            "a".into(),
            WavelogAccount {
                token: "wl2_aaa".into(),
            },
        );
        accounts.insert(
            "b".into(),
            WavelogAccount {
                token: "v1key".into(),
            },
        );
        let mut radios = BTreeMap::new();
        radios.insert(
            "rig".into(),
            WavelogRadio {
                accounts: vec!["a".into()],
                name: Some("My Rig".into()),
                power: None,
            },
        );
        Config {
            url,
            accounts,
            radios,
            qsy_listen: qsy,
            cat_url: None,
            qsy_secret: None,
            insecure: false,
        }
    }

    /// A tiny Wavelog: records each request line, auth header and body.
    async fn fake_wavelog() -> (String, UnboundedReceiver<(String, String, String)>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        let n = s.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let len = head
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if body.len() >= len {
                                let line = head.lines().next().unwrap_or("").to_string();
                                let auth = head
                                    .lines()
                                    .find_map(|l| {
                                        l.to_ascii_lowercase()
                                            .starts_with("authorization:")
                                            .then(|| l[14..].trim().to_string())
                                    })
                                    .unwrap_or_default();
                                let _ = tx.send((line, auth, body.to_string()));
                                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await;
                                return;
                            }
                        }
                    }
                });
            }
        });
        (url, rx)
    }

    async fn next<T>(rx: &mut UnboundedReceiver<T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn reports_switches_accounts_and_tunes() {
        let (url, mut reqs) = fake_wavelog().await;
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let (ctx, crx) = unbounded_channel();
        let (etx, mut erx) = unbounded_channel();
        tokio::spawn(run(
            "wl".into(),
            cfg(url, format!("127.0.0.1:{port}")),
            crx,
            etx,
        ));
        ctx.send(EndpointCmd::Observe {
            key: "radio.rig.rx1.vfo.a.freq".into(),
            value: Value::Number(14_074_000.0),
        })
        .unwrap();
        ctx.send(EndpointCmd::Observe {
            key: "radio.rig.rx1.mode".into(),
            value: Value::Text("DIGU".into()),
        })
        .unwrap();
        // Meters of the radio are ignored.
        ctx.send(EndpointCmd::Observe {
            key: "radio.rig.rx1.meter".into(),
            value: Value::Number(-73.0),
        })
        .unwrap();

        let (line, auth, body) = next(&mut reqs).await;
        assert!(line.starts_with("POST /index.php/api/v2/radio "), "{line}");
        assert_eq!(auth, "Bearer wl2_aaa");
        let j: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(j["radio"], "My Rig");
        assert_eq!(j["frequency"], 14_074_000);
        assert_eq!(j["mode"], "PKTUSB");
        assert!(j.get("key").is_none());

        // Switch to the v1 account at runtime.
        ctx.send(EndpointCmd::Set {
            key: "radio.wl.assign.rig".into(),
            value: Value::Text("b, nobody".into()),
        })
        .unwrap();
        let (line, auth, body) = next(&mut reqs).await;
        assert!(line.starts_with("POST /index.php/api/radio "), "{line}");
        assert!(auth.is_empty());
        let j: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(j["key"], "v1key");
        assert_eq!(j["cat_url"], format!("http://127.0.0.1:{port}/rig"));

        // QSY from Wavelog's page.
        let resp = reqwest::get(format!("http://127.0.0.1:{port}/rig/7030000/cw")).await;
        let resp = match resp {
            Ok(r) => r,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(300)).await;
                reqwest::get(format!("http://127.0.0.1:{port}/rig/7030000/cw"))
                    .await
                    .unwrap()
            }
        };
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()["access-control-allow-origin"], "*");
        let mut cmds = Vec::new();
        while cmds.len() < 2 {
            if let Event::Command { key, value } = next(&mut erx).await {
                cmds.push((key, value));
            }
        }
        assert_eq!(
            cmds[0],
            (
                "radio.rig.rx1.vfo.a.freq".into(),
                Value::Number(7_030_000.0)
            )
        );
        assert_eq!(
            cmds[1],
            ("radio.rig.rx1.mode".into(), Value::Text("CW".into()))
        );
        let bad = reqwest::get(format!("http://127.0.0.1:{port}/other/7030000"))
            .await
            .unwrap();
        assert_eq!(bad.status(), 404);
    }
}
