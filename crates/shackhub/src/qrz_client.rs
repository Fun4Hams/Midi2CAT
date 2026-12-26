// SPDX-License-Identifier: GPL-3.0-or-later
//! Looks callsigns up at QRZ.com, over its XML interface
//! (<https://www.qrz.com/XML/current_spec.html>). One login gives a session
//! key, which is used until QRZ.com asks for a new one.

use shackhub_core::config::Qrz;
use shackhub_core::logger::parse_xml;
use shackhub_core::qso::base_call;
use shackhub_core::switch_box::encode as urlencode;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const URL: &str = "https://xmldata.qrz.com/xml/current/";
/// After a refused login: QRZ.com blocks who keeps trying.
const REFUSED: Duration = Duration::from_secs(600);
/// Answers kept in memory, so a call does not count twice.
const KEEP: usize = 500;

/// What QRZ.com knows about a station; all empty if it does not know it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Entry {
    pub name: String,
    pub grid: String,
    pub country: String,
}

#[derive(Default)]
struct Session {
    login: Option<Qrz>,
    key: String,
    refused: Option<(Instant, String)>,
    known: HashMap<String, Entry>,
}

#[derive(Clone)]
pub struct Client {
    url: String,
    session: Arc<Mutex<Session>>,
}

impl Default for Client {
    fn default() -> Self {
        Client {
            url: URL.into(),
            session: Default::default(),
        }
    }
}

impl Client {
    /// Forget the login, so that the next lookup tries it again.
    pub async fn forget(&self) {
        *self.session.lock().await = Session::default();
    }

    pub async fn lookup(&self, login: &Qrz, call: &str) -> Result<Entry, String> {
        let base = base_call(call)?;
        // One at a time: the first one logs in for all.
        let mut s = self.session.lock().await;
        if s.login.as_ref() != Some(login) {
            *s = Session {
                login: Some(login.clone()),
                ..Default::default()
            };
        }
        let mut entry = match s.known.get(&base) {
            Some(e) => e.clone(),
            None => {
                let e = self.ask(&mut s, login, &base).await?;
                if s.known.len() >= KEEP {
                    s.known.clear();
                }
                s.known.insert(base.clone(), e.clone());
                e
            }
        };
        if !base.eq_ignore_ascii_case(call.trim()) {
            // Away from home: only the name is still right.
            entry.grid.clear();
            entry.country.clear();
        }
        Ok(entry)
    }

    async fn ask(&self, s: &mut Session, login: &Qrz, call: &str) -> Result<Entry, String> {
        for fresh in [false, true] {
            if s.key.is_empty() || fresh {
                self.log_in(s, login).await?;
            }
            let (key, call) = (urlencode(&s.key), urlencode(call));
            let xml = self.fetch(format!("s={key}&callsign={call}")).await?;
            let get = |tag: &str| {
                let hit = xml.iter().find(|(t, _)| t == tag);
                hit.map(|(_, v)| v.trim().to_string()).unwrap_or_default()
            };
            let error = get("Error");
            if error.to_lowercase().starts_with("not found") {
                return Ok(Entry::default());
            }
            if get("Key").is_empty() {
                continue; // The session ended.
            }
            if !error.is_empty() {
                return Err(format!("QRZ.com: {error}"));
            }
            let nick = get("nickname");
            return Ok(Entry {
                name: if nick.is_empty() { get("fname") } else { nick },
                grid: get("grid"),
                country: get("country"),
            });
        }
        Err("QRZ.com ended the session at once".into())
    }

    async fn log_in(&self, s: &mut Session, login: &Qrz) -> Result<(), String> {
        if let Some((at, why)) = &s.refused {
            if at.elapsed() < REFUSED {
                return Err(why.clone());
            }
        }
        s.key.clear();
        let body = format!(
            "username={}&password={}&agent=ShackHub",
            urlencode(&login.username),
            urlencode(&login.password)
        );
        let xml = self.fetch(body).await?;
        let get = |tag: &str| xml.iter().find(|(t, _)| t == tag).map(|(_, v)| v.clone());
        match get("Key").filter(|k| !k.is_empty()) {
            Some(key) => {
                s.key = key;
                s.refused = None;
                Ok(())
            }
            None => {
                let says = get("Error").unwrap_or_else(|| "no reason given".into());
                let why = format!("QRZ.com refuses the login: {says}");
                s.refused = Some((Instant::now(), why.clone()));
                Err(why)
            }
        }
    }

    /// The elements of the answer. Everything goes in the body: addresses
    /// end up in log files.
    async fn fetch(&self, body: String) -> Result<Vec<(String, String)>, String> {
        crate::endpoint_util::ensure_tls();
        let failed = |e: reqwest::Error| {
            if e.is_timeout() {
                "QRZ.com does not answer".to_string()
            } else {
                "QRZ.com can't be reached".to_string()
            }
        };
        let answer = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("ShackHub/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(failed)?
            .post(&self.url)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(failed)?;
        let code = answer.status();
        let text = answer.text().await.map_err(failed)?;
        match parse_xml(&text) {
            Some((root, xml)) if code.is_success() && root == "QRZDatabase" => Ok(xml),
            _ => Err(format!(
                "QRZ.com gave an answer ShackHub does not understand ({code})"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::State, routing::post, Router};

    type Seen = Arc<std::sync::Mutex<Vec<String>>>;

    /// A QRZ.com whose first session has ended after the login.
    async fn answer(State(seen): State<Seen>, body: String) -> String {
        let mut seen = seen.lock().unwrap();
        seen.push(body.clone());
        let logins = seen.iter().filter(|b| b.starts_with("username=")).count();
        let page = |callsign: &str, session: &str| {
            format!(
                "<?xml version=\"1.0\" ?>\n<QRZDatabase version=\"1.34\" xmlns=\"http://xmldata.qrz.com\">\
                 {callsign}<Session>{session}<GMTime>now</GMTime></Session></QRZDatabase>"
            )
        };
        if body.starts_with("username=me&password=a%26b") {
            page("", &format!("<Key>k{logins}</Key>"))
        } else if body.starts_with("username=") {
            page("", "<Error>Username/password incorrect </Error>")
        } else if !body.starts_with("s=k2&") {
            page("", "<Error>Session Timeout</Error>")
        } else if body.ends_with("callsign=DL1ABC") {
            page(
                "<Callsign><call>DL1ABC</call><fname>Jörg</fname><name>M &amp; M</name>\
                 <grid>JO62qm</grid><country>Germany</country></Callsign>",
                "<Key>k2</Key>",
            )
        } else {
            page("", "<Error>Not found: DL9XX</Error><Key>k2</Key>")
        }
    }

    async fn start() -> (Client, Seen) {
        let seen = Seen::default();
        let app = Router::new()
            .route("/", post(answer))
            .with_state(seen.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let session = Default::default();
        (Client { url, session }, seen)
    }

    fn login(password: &str) -> Qrz {
        Qrz {
            username: "me".into(),
            password: password.into(),
        }
    }

    #[tokio::test]
    async fn finds_a_station_and_renews_the_session() {
        let (c, seen) = start().await;
        let me = login("a&b");
        let e = c.lookup(&me, "dl1abc").await.unwrap();
        let (name, grid) = (e.name.as_str(), e.grid.as_str());
        assert_eq!(
            (name, grid, e.country.as_str()),
            ("Jörg", "JO62qm", "Germany")
        );
        assert_eq!(seen.lock().unwrap().len(), 4); // login, timeout, login, answer
                                                   // Known by now, and away from home.
        let e = c.lookup(&me, "EA8/DL1ABC/P").await.unwrap();
        assert_eq!((e.name.as_str(), e.grid.as_str()), ("Jörg", ""));
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert_eq!(c.lookup(&me, "DL9XX").await.unwrap(), Entry::default());
    }

    #[tokio::test]
    async fn a_refused_login_is_not_tried_again_at_once() {
        let (c, seen) = start().await;
        for _ in 0..3 {
            let e = c.lookup(&login("no"), "DL1ABC").await.unwrap_err();
            assert!(e.contains("Username/password incorrect"), "{e}");
        }
        assert_eq!(seen.lock().unwrap().len(), 1);
        // Another password is.
        assert!(c.lookup(&login("a&b"), "DL1ABC").await.is_ok());
    }
}
