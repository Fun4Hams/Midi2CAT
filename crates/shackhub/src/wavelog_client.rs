// SPDX-License-Identifier: GPL-3.0-or-later
//! Wavelog endpoint: reports radios to Wavelog accounts (like WaveLogGate)
//! and answers Wavelog's QSY requests. Also logs QSOs: they are stored first
//! (`qso_store`) and sent from there until Wavelog has them. Formats live in
//! `shackhub_core::wavelog` and `shackhub_core::qso`.

use crate::endpoint_util::Reporter;
use crate::qso_store::Store;
use crate::runtime::{EndpointCmd, Event};
use axum::extract::Request;
use axum::http::{header, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use shackhub_core::config::{WavelogAccount, WavelogRadio};
use shackhub_core::formula;
use shackhub_core::qso::{self, Known, NewQso, Station, Verdict, Waiting};
use shackhub_core::state::{StateStore, Value};
use shackhub_core::wavelog::{self as wl, RadioStatus};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

/// At most one update per radio and account in this time.
const MIN_GAP: Duration = Duration::from_millis(1000);
/// Send again after this even without a change, so Wavelog keeps the radio.
const HEARTBEAT: Duration = Duration::from_secs(300);
/// Pause after a QSO could not be sent; it doubles up to the longest one.
const PAUSE: Duration = Duration::from_secs(10);
const LONGEST_PAUSE: Duration = Duration::from_secs(300);
/// Wavelog may take a while to import a QSO or to ask a callbook.
const PATIENCE: Duration = Duration::from_secs(20);

/// What pages ask of a Wavelog endpoint.
#[derive(Debug)]
pub enum Ask {
    /// Log a QSO. Answered once it is stored; it is sent after that.
    Log(Box<NewQso>, Answer<Waiting>),
    /// What Wavelog knows about a station.
    Lookup {
        account: String,
        radio: String,
        /// The mode chosen on the page; empty: the radio's.
        mode: String,
        call: String,
        callbook: bool,
        reply: Answer<Known>,
    },
    /// The station locations of every account.
    Stations(Answer<Vec<Places>>),
    /// Send the waiting QSOs now, also this one that was refused.
    Retry(String, Answer<()>),
    /// The waiting list was changed.
    Changed,
}

pub type Answer<T> = oneshot::Sender<Result<T, String>>;

/// The station locations of an account, or why they are not known.
#[derive(Debug, serde::Serialize)]
pub struct Places {
    pub account: String,
    pub stations: Vec<Station>,
    pub problem: String,
}

pub struct Config {
    pub url: String,
    pub accounts: BTreeMap<String, WavelogAccount>,
    pub radios: BTreeMap<String, WavelogRadio>,
    pub qsy_listen: String,
    pub cat_url: Option<String>,
    pub qsy_secret: Option<String>,
    pub insecure: bool,
    pub qsos: Store,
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

    let mut log = Log {
        name: name.clone(),
        store: cfg.qsos.clone(),
        rep: rep.clone(),
        list: Vec::new(),
        sending: JoinSet::new(),
        busy: HashSet::new(),
        pause: HashMap::new(),
    };
    log.refresh();
    // Lookups and the like; they end with this task.
    let mut asked: JoinSet<()> = JoinSet::new();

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
                    EndpointCmd::Wavelog(ask) => answer(ask, &cfg, &client, &state, &mut log, &mut asked),
                    _ => {}
                }
                log.send(&cfg, &client);
            }
            Some(done) = log.sending.join_next(), if !log.sending.is_empty() => {
                if let Ok((w, verdict)) = done { log.done(w, verdict); }
                log.send(&cfg, &client);
            }
            Some(_) = asked.join_next(), if !asked.is_empty() => {}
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
                log.send(&cfg, &client);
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

/// The QSOs of this endpoint that are not in Wavelog yet.
struct Log {
    name: String,
    store: Store,
    rep: Reporter,
    list: Vec<Waiting>,
    sending: JoinSet<(Waiting, Verdict)>,
    /// Accounts with a QSO on its way: one at a time.
    busy: HashSet<String>,
    /// Accounts to leave alone for a while, and the pause after that.
    pause: HashMap<String, (Instant, Duration)>,
}

impl Log {
    /// Read the list again and tell what is in it.
    fn refresh(&mut self) {
        match self.store.all() {
            Ok(all) => {
                self.list = all;
                self.list.retain(|w| w.endpoint == self.name);
                let why = self.list.iter().rev().map(|w| w.why.as_str());
                let why = why.into_iter().find(|w| !w.is_empty()).unwrap_or("");
                self.rep.state("qso.problem", Value::Text(why.into()));
            }
            Err(e) => {
                self.rep.log(format!("QSOs: {e}"));
                self.rep.state("qso.problem", Value::Text(e));
            }
        }
        let n = self.list.len() as f64;
        self.rep.state("qso.waiting", Value::Number(n));
    }

    fn change(&mut self, id: &str, f: impl FnOnce(&mut Waiting)) {
        let r = self.store.change(|l| {
            if let Some(w) = l.iter_mut().find(|w| w.id == id) {
                f(w);
            }
        });
        if let Err(e) = r {
            self.rep.log(format!("QSOs: {e}"));
        }
        self.refresh();
    }

    /// Send what can be sent: for each account the QSO tried least.
    fn send(&mut self, cfg: &Config, client: &reqwest::Client) {
        let now = Instant::now();
        for (name, a) in &cfg.accounts {
            if self.busy.contains(name) || self.pause.get(name).is_some_and(|(t, _)| now < *t) {
                continue;
            }
            let mine = self
                .list
                .iter()
                .filter(|w| w.account == *name && !w.refused);
            let Some(w) = mine.min_by_key(|w| w.tries) else {
                continue;
            };
            let (url, body) = qso::log_request(&cfg.url, &a.token, w);
            self.rep
                .traffic(format!("-> {name}: QSO {} {}", w.call, w.adif));
            self.busy.insert(name.clone());
            let (w, token, client) = (w.clone(), a.token.clone(), client.clone());
            self.sending.spawn(async move {
                let v = match fetch(&client, &url, &token, Some(body)).await {
                    Ok((code, text)) => qso::verdict(&token, code, &text),
                    Err(e) => Verdict::Later(e),
                };
                (w, v)
            });
        }
    }

    fn done(&mut self, w: Waiting, verdict: Verdict) {
        let what = format!("{} {} {}", w.call, w.band, w.mode);
        self.busy.remove(&w.account);
        if !matches!(verdict, Verdict::Later(_)) {
            self.pause.remove(&w.account);
        }
        match verdict {
            Verdict::Logged => {
                self.rep.log(format!("QSO logged: {what} ({})", w.account));
                self.rep.state("qso.last", Value::Text(what));
                if let Err(e) = self.store.change(|l| l.retain(|x| x.id != w.id)) {
                    // It would be sent again and again: wait instead.
                    self.rep.log(format!("QSOs: {e}"));
                    self.wait(&w.account);
                }
                self.refresh();
            }
            Verdict::Refused(why) => {
                self.rep.log(format!("QSO {what} refused: {why}"));
                self.change(&w.id, |x| {
                    x.refused = true;
                    x.why = why;
                });
            }
            Verdict::Later(why) => {
                if w.why != why {
                    self.rep.log(format!("QSO {what} waits: {why}"));
                }
                self.wait(&w.account);
                self.change(&w.id, |x| {
                    x.tries += 1;
                    x.why = why;
                });
            }
        }
    }

    fn wait(&mut self, account: &str) {
        let long = self.pause.get(account).map_or(PAUSE, |(_, d)| *d);
        let next = (long * 2).min(LONGEST_PAUSE);
        self.pause
            .insert(account.into(), (Instant::now() + long, next));
    }
}

/// A radio's status and its mode as it calls it.
fn status_of(cfg: &Config, radio: &str, state: &StateStore) -> Option<(RadioStatus, String)> {
    let rc = cfg.radios.get(radio)?;
    let power = rc.power.as_deref().and_then(|p| power_of(p, state));
    let st = wl::status_from(radio, |k| state.get(k).cloned(), power)?;
    let mode = state.get(&wl::status_keys(radio)[2]);
    Some((st, mode.map(|m| m.to_string()).unwrap_or_default()))
}

fn answer(
    ask: Ask,
    cfg: &Config,
    client: &reqwest::Client,
    state: &StateStore,
    log: &mut Log,
    asked: &mut JoinSet<()>,
) {
    let (url, client) = (cfg.url.clone(), client.clone());
    match ask {
        Ask::Log(q, reply) => {
            let _ = reply.send(store_qso(*q, cfg, state, log));
        }
        Ask::Lookup {
            account,
            radio,
            mode,
            call,
            callbook,
            reply,
        } => {
            let Some(a) = cfg.accounts.get(&account) else {
                let _ = reply.send(Err(format!("There is no Wavelog account “{account}”")));
                return;
            };
            let call = match qso::clean_call(&call) {
                Ok(c) => c,
                Err(e) => {
                    let _ = reply.send(Err(e));
                    return;
                }
            };
            let token = a.token.clone();
            let (st, now) = status_of(cfg, &radio, state).unwrap_or_default();
            let band = shackhub_core::engine::band_of(st.freq as f64);
            let mode = if mode.is_empty() { now } else { mode };
            let mode = qso::adif_mode(&mode).map_or("", |m| m.0);
            let (url, body) = qso::lookup_request(&url, &token, &call, band, mode, callbook);
            asked.spawn(async move {
                let r = fetch_json(&client, &url, &token, body, "lookup:read").await;
                let _ = reply.send(r.and_then(|j| {
                    qso::known(&token, &j).ok_or_else(|| "Wavelog knows nothing about it".into())
                }));
            });
        }
        Ask::Stations(reply) => {
            let accounts = cfg.accounts.clone();
            asked.spawn(async move {
                let mut all = Vec::new();
                for (account, a) in accounts {
                    let to = qso::stations_url(&url, &a.token);
                    let r = fetch_json(&client, &to, &a.token, None, "station:read").await;
                    let r = r.and_then(|j| {
                        qso::stations(&a.token, &j)
                            .ok_or_else(|| "Wavelog did not send its station locations".into())
                    });
                    let (stations, problem) = match r {
                        Ok(s) if s.is_empty() => {
                            (s, "There is no station location in Wavelog yet".into())
                        }
                        Ok(s) => (s, String::new()),
                        Err(e) => (Vec::new(), e),
                    };
                    all.push(Places {
                        account,
                        stations,
                        problem,
                    });
                }
                let _ = reply.send(Ok(all));
            });
        }
        Ask::Retry(id, reply) => {
            log.pause.clear();
            log.change(&id, |w| {
                w.refused = false;
                w.tries = 0;
            });
            let _ = reply.send(Ok(()));
        }
        Ask::Changed => log.refresh(),
    }
}

/// Seconds since 1970.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn store_qso(
    q: NewQso,
    cfg: &Config,
    state: &StateStore,
    log: &mut Log,
) -> Result<Waiting, String> {
    if !cfg.accounts.contains_key(&q.account) {
        return Err(format!("There is no Wavelog account “{}”", q.account));
    }
    if q.station == 0 {
        return Err("Choose the station location".into());
    }
    let (st, mode) = status_of(cfg, &q.radio, state)
        .ok_or_else(|| format!("“{}” has not reported its frequency yet", q.radio))?;
    let w = qso::build(&q, Store::new_id(), &log.name, &st, &mode, unix_now())?;
    log.store.change(|l| l.push(w.clone()))?;
    // Someone is waiting to see it go.
    log.pause.remove(&w.account);
    log.refresh();
    Ok(w)
}

/// GET, or POST with a body: the status code and the text of the answer.
async fn fetch(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    body: Option<serde_json::Value>,
) -> Result<(u16, String), String> {
    let mut req = match body {
        Some(b) => client
            .post(url)
            .header(header::CONTENT_TYPE, "application/json")
            .body(b.to_string()),
        None => client.get(url),
    };
    if wl::is_v2(token) {
        req = req.bearer_auth(token);
    }
    let failed = |e: reqwest::Error| {
        // With API v1 the address can contain the key.
        let e = e.without_url();
        if e.is_timeout() {
            "Wavelog does not answer".to_string()
        } else {
            // The innermost reason is the one that helps: "connection
            // refused", or what is wrong with the certificate.
            let mut why: &dyn std::error::Error = &e;
            while let Some(inner) = why.source() {
                why = inner;
            }
            format!("Wavelog can't be reached: {why}")
        }
    };
    let resp = req
        .header(header::ACCEPT, "application/json")
        .timeout(PATIENCE)
        .send()
        .await
        .map_err(failed)?;
    let code = resp.status().as_u16();
    Ok((code, resp.text().await.map_err(failed)?))
}

/// The JSON of a successful answer; `right` is what a v2 key needs for it.
async fn fetch_json(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    body: Option<serde_json::Value>,
    right: &str,
) -> Result<serde_json::Value, String> {
    let (code, text) = fetch(client, url, token, body).await?;
    let j = serde_json::from_str(&text).unwrap_or_default();
    if code == 200 && j != serde_json::Value::Null {
        Ok(j)
    } else {
        Err(qso::problem(token, code, &j, right))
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

    fn cfg(name: &str, url: String, qsy: String) -> Config {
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
            qsos: crate::qso_store::tests::store(name),
        }
    }

    /// A tiny Wavelog: records each request line, auth header and body.
    async fn fake_wavelog() -> (String, UnboundedReceiver<(String, String, String)>) {
        wavelog_that(|_, _| (200, "{}".into())).await
    }

    /// `says`: status and body for a request line and body.
    async fn wavelog_that(
        says: impl Fn(&str, &str) -> (u16, String) + Clone + Send + 'static,
    ) -> (String, UnboundedReceiver<(String, String, String)>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = unbounded_channel();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let (tx, says) = (tx.clone(), says.clone());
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
                                let (code, text) = says(&line, body);
                                let _ = tx.send((line, auth, body.to_string()));
                                let answer = format!(
                                    "HTTP/1.1 {code} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                                    text.len()
                                );
                                let _ = s.write_all(answer.as_bytes()).await;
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
            cfg("reports", url, format!("127.0.0.1:{port}")),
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

    /// Runs an endpoint whose radio is on 20 m.
    fn start(name: &str, url: String) -> (UnboundedSender<EndpointCmd>, Store) {
        let c = cfg(name, url, "off".into());
        let store = c.qsos.clone();
        (start_again(c), store)
    }
    fn start_again(c: Config) -> UnboundedSender<EndpointCmd> {
        let (ctx, crx) = unbounded_channel();
        let (etx, mut erx) = unbounded_channel();
        tokio::spawn(run("wl".into(), c, crx, etx));
        tokio::spawn(async move { while erx.recv().await.is_some() {} });
        for (k, v) in [
            ("vfo.a.freq", Value::Number(14_205_000.0)),
            ("mode", Value::Text("USB".into())),
        ] {
            let key = format!("radio.rig.rx1.{k}");
            ctx.send(EndpointCmd::Observe { key, value: v }).unwrap();
        }
        ctx
    }
    async fn ask<T>(
        ctx: &UnboundedSender<EndpointCmd>,
        make: impl FnOnce(Answer<T>) -> Ask,
    ) -> Result<T, String> {
        let (tx, rx) = oneshot::channel();
        ctx.send(EndpointCmd::Wavelog(make(tx))).unwrap();
        rx.await.unwrap()
    }
    fn typed(account: &str, call: &str) -> NewQso {
        NewQso {
            radio: "rig".into(),
            account: account.into(),
            station: 7,
            call: call.into(),
            ..Default::default()
        }
    }
    async fn until(what: impl Fn() -> bool) {
        for _ in 0..100 {
            if what() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it never happened");
    }

    #[tokio::test]
    async fn qsos_are_stored_sent_and_forgotten() {
        let (url, mut reqs) = wavelog_that(|line, body| match line {
            l if l.contains("/api/qso ") && body.contains("DL9BAD") => (
                400,
                r#"{"status":"abort","messages":["","QSO refused.<br>"]}"#.into(),
            ),
            l if l.contains("/api/qso ") => (201, r#"{"status":"created","adif_count":1}"#.into()),
            _ => (200, "{}".into()),
        })
        .await;
        let (ctx, store) = start("sent", url);
        let w = ask(&ctx, |r| Ask::Log(Box::new(typed("b", "dl1abc")), r))
            .await
            .unwrap();
        assert_eq!((w.call.as_str(), w.band.as_str()), ("DL1ABC", "20m"));
        let body = loop {
            let (line, _, body) = next(&mut reqs).await;
            if line.starts_with("POST /index.php/api/qso ") {
                break body;
            }
        };
        let j: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            (&j["key"], &j["station_profile_id"]),
            (&"v1key".into(), &7.into())
        );
        assert!(j["string"].as_str().unwrap().contains("<CALL:6>DL1ABC"));
        until(|| store.all().unwrap().is_empty()).await;

        // One that Wavelog refuses stays, with the reason.
        ask(&ctx, |r| Ask::Log(Box::new(typed("b", "DL9BAD")), r))
            .await
            .unwrap();
        until(|| store.all().unwrap().iter().any(|w| w.refused)).await;
        assert_eq!(store.all().unwrap()[0].why, "QSO refused.");
        // Nothing is stored that can't be logged.
        assert!(ask(&ctx, |r| Ask::Log(Box::new(typed("b", "?")), r))
            .await
            .is_err());
        assert!(ask(&ctx, |r| Ask::Log(Box::new(typed("x", "DL1ABC")), r))
            .await
            .is_err());
        assert_eq!(store.all().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn qsos_wait_for_wavelog_and_survive_a_restart() {
        // Nobody listens there.
        let (ctx, store) = start("waits", "http://127.0.0.1:9".into());
        ask(&ctx, |r| Ask::Log(Box::new(typed("a", "DL1ABC")), r))
            .await
            .unwrap();
        until(|| store.all().unwrap()[0].why.contains("can't be reached")).await;
        assert!(!store.all().unwrap()[0].refused);
        drop(ctx);

        let (url, mut reqs) = wavelog_that(|line, _| match line {
            l if l.contains("/api/v2/qso ") => {
                (201, r#"{"data":{"imported":1,"skipped":0}}"#.into())
            }
            _ => (200, "{}".into()),
        })
        .await;
        let mut c = cfg("unused", url, "off".into());
        c.qsos = store.clone();
        let _ctx = start_again(c);
        loop {
            let (line, auth, body) = next(&mut reqs).await;
            if line.starts_with("POST /index.php/api/v2/qso ") {
                assert_eq!(auth, "Bearer wl2_aaa");
                assert!(body.contains("DL1ABC"));
                break;
            }
        }
        until(|| store.all().unwrap().is_empty()).await;
    }

    #[tokio::test]
    async fn stations_and_lookups_come_from_wavelog() {
        let (url, _reqs) = wavelog_that(|line, body| match line {
            l if l.contains("/api/v2/station ") => (
                200,
                r#"{"data":[{"id":7,"name":"Home","callsign":"DK1XX","active":true},{"id":8,"name":"Hut"}]}"#.into(),
            ),
            l if l.contains("/api/station_info/v1key ") => (401, r#"{"reason":"no"}"#.into()),
            l if l.contains("/api/private_lookup ") => {
                assert!(body.contains(r#""band":"20m""#) && body.contains(r#""mode":"SSB""#));
                (200, r#"{"callsign":"DL1ABC","dxcc":"GERMANY","call_worked":true}"#.into())
            }
            _ => (404, "".into()),
        })
        .await;
        let (ctx, _store) = start("asks", url);
        let all = ask(&ctx, Ask::Stations).await.unwrap();
        assert_eq!(all[0].stations.len(), 2);
        assert!(all[1].stations.is_empty() && all[1].problem.contains("API key"));
        let look = |account: &str, reply| Ask::Lookup {
            account: account.into(),
            radio: "rig".into(),
            mode: String::new(),
            call: "dl1abc".into(),
            callbook: false,
            reply,
        };
        let k = ask(&ctx, |r| look("b", r)).await.unwrap();
        assert!(k.worked && k.country == "GERMANY");
        assert!(ask(&ctx, |r| look("a", r)).await.is_err());
    }
}
