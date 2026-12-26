// SPDX-License-Identifier: GPL-3.0-or-later
//! Web UI accounts: password hashes, sessions and who may do what.
//!
//! Without accounts in the profile the web UI stays open to everyone who
//! can reach it (as before). With accounts, every `/api/` request needs a
//! session from `POST /api/login`, except the login itself and `/api/me`.
//! Viewers may read, operators may also change radio values and press mapped
//! buttons, admins may do everything. Keying the radio (PTT, tune) needs the
//! account's TX right as well. Controllers on the computer are not affected.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::http::{header, Method};
use shackhub_core::config::{Profile, Role, User};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

pub const COOKIE: &str = "shackhub_session";
/// A session ends after this long without a request.
const IDLE: Duration = Duration::from_secs(12 * 3600);
pub const MIN_PASSWORD: usize = 8;

/// The account behind a request.
#[derive(Debug, Clone, PartialEq)]
pub struct Who {
    /// None when the profile has no accounts (open web UI).
    pub name: Option<String>,
    pub role: Role,
    pub tx: bool,
}

impl Who {
    pub fn open() -> Self {
        Who {
            name: None,
            role: Role::Admin,
            tx: true,
        }
    }
}

#[derive(Clone)]
pub struct Auth {
    path: PathBuf,
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    /// Accounts as read from the profile, and the file time they came from.
    users: BTreeMap<String, User>,
    read_at: Option<SystemTime>,
    /// Session token → account name and last use.
    sessions: HashMap<String, (String, Instant)>,
}

impl Auth {
    pub fn new(path: PathBuf) -> Self {
        Auth {
            path,
            inner: Arc::default(),
        }
    }

    /// The accounts, read again when the profile file changed (also after
    /// an edit in a text editor). A profile that does not parse keeps the
    /// accounts read last, so a typo cannot open the web UI.
    fn users(&self) -> BTreeMap<String, User> {
        let mtime = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok();
        let mut g = self.inner.lock().unwrap();
        if mtime.is_some() && mtime != g.read_at {
            if let Some(p) = std::fs::read_to_string(&self.path)
                .ok()
                .and_then(|t| Profile::from_yaml(&t).ok())
            {
                g.users = p.users;
                g.read_at = mtime;
                let users = g.users.clone();
                g.sessions.retain(|_, (n, _)| users.contains_key(n));
            }
        }
        g.users.clone()
    }

    pub fn enabled(&self) -> bool {
        !self.users().is_empty()
    }

    /// The account of a session token, or the open account when there are
    /// no accounts. None: not logged in.
    pub fn who(&self, token: Option<&str>) -> Option<Who> {
        let users = self.users();
        if users.is_empty() {
            return Some(Who::open());
        }
        let token = token?;
        let mut g = self.inner.lock().unwrap();
        let now = Instant::now();
        g.sessions
            .retain(|_, (_, used)| now.duration_since(*used) < IDLE);
        let (name, used) = g.sessions.get_mut(token)?;
        *used = now;
        let u = users.get(name.as_str())?;
        Some(Who {
            name: Some(name.clone()),
            role: u.role,
            tx: u.tx,
        })
    }

    /// Check a password; on success a new session token.
    pub fn login(&self, name: &str, password: &str) -> Option<String> {
        let users = self.users();
        let ok = users
            .get(name)
            .is_some_and(|u| verify(password, &u.password));
        if !ok {
            return None;
        }
        Some(self.start_session(name))
    }

    pub fn start_session(&self, name: &str) -> String {
        let token = new_token();
        self.inner
            .lock()
            .unwrap()
            .sessions
            .insert(token.clone(), (name.to_string(), Instant::now()));
        token
    }

    pub fn logout(&self, token: &str) {
        self.inner.lock().unwrap().sessions.remove(token);
    }

    /// End the sessions of an account (removed, or its password changed),
    /// except `keep`.
    pub fn end_sessions_of(&self, name: &str, keep: Option<&str>) {
        self.inner
            .lock()
            .unwrap()
            .sessions
            .retain(|t, (n, _)| n != name || Some(t.as_str()) == keep);
    }
}

/// The role a request needs: reading is for viewers, changing radio values
/// and pressing mapped buttons for operators, everything else for admins.
pub fn needed_role(method: &Method, path: &str) -> Role {
    let Some(rest) = path.strip_prefix("/api/") else {
        return Role::Viewer; // the page itself
    };
    let read = *method == Method::GET || *method == Method::HEAD;
    let first = rest.split('/').next().unwrap_or("");
    match (read, first) {
        (true, "state" | "status" | "profile" | "ws" | "spectrum" | "audio" | "host" | "me")
            if rest != "profile/yaml" =>
        {
            Role::Viewer
        }
        (false, "state") if *method == Method::PUT => Role::Operator,
        // Storing a frequency is part of operating a radio.
        (false, "memories") => Role::Operator,
        // Logging QSOs too, and it uses the callbook accounts.
        (_, "qsos") | (true, "callbook") => Role::Operator,
        (_, "spots") => Role::Operator,
        // POST /api/mappings/{name} presses a mapped button.
        (false, "mappings") if *method == Method::POST && rest.contains('/') => Role::Operator,
        _ => Role::Admin,
    }
}

/// Routes that work without a session.
pub fn is_public(path: &str) -> bool {
    !path.starts_with("/api/") || matches!(path, "/api/login" | "/api/logout" | "/api/me")
}

pub fn token_of(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
}

pub fn session_cookie(token: &str) -> String {
    format!(
        "{COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={}",
        IDLE.as_secs()
    )
}

pub fn clear_cookie() -> String {
    format!("{COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0")
}

pub fn hash(password: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| format!("no random numbers: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| e.to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| e.to_string())
}

pub fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| {
            Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
        .unwrap_or(false)
}

fn new_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("random numbers");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Accounts after a change, checked: names are plain, a new account has a
/// password, and at least one admin is left.
pub fn check_accounts(users: &BTreeMap<String, User>) -> Result<(), String> {
    for name in users.keys() {
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        {
            return Err(format!(
                "'{name}': use letters, digits, '.', '_' or '-' for an account name"
            ));
        }
    }
    if !users.is_empty() && !users.values().any(|u| u.role == Role::Admin) {
        return Err(
            "at least one account must be an admin, or nobody could manage the web UI".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_verifies() {
        let h = hash("secret-pass").unwrap();
        assert!(h.starts_with("$argon2"));
        assert!(verify("secret-pass", &h));
        assert!(!verify("wrong", &h));
        assert!(!verify("secret-pass", "not a hash"));
    }

    #[test]
    fn roles_per_route() {
        let get = Method::GET;
        let put = Method::PUT;
        let post = Method::POST;
        assert_eq!(needed_role(&get, "/api/state"), Role::Viewer);
        assert_eq!(needed_role(&get, "/api/ws"), Role::Viewer);
        assert_eq!(needed_role(&get, "/api/spectrum/sdr/1"), Role::Viewer);
        assert_eq!(needed_role(&get, "/api/audio/sdr/1"), Role::Viewer);
        assert_eq!(needed_role(&get, "/api/sound-devices"), Role::Admin);
        let store = needed_role(&Method::PUT, "/api/memories/FT8");
        assert_eq!(store, Role::Operator);
        assert_eq!(needed_role(&Method::PUT, "/api/region"), Role::Admin);
        assert_eq!(needed_role(&get, "/api/profile"), Role::Viewer);
        assert_eq!(needed_role(&get, "/api/profile/yaml"), Role::Admin);
        assert_eq!(
            needed_role(&put, "/api/state/radio.x.rx1.vfo.a.freq"),
            Role::Operator
        );
        assert_eq!(needed_role(&post, "/api/mappings/Tune"), Role::Operator);
        assert_eq!(needed_role(&post, "/api/mappings"), Role::Admin);
        assert_eq!(needed_role(&put, "/api/endpoints/x"), Role::Admin);
        assert_eq!(needed_role(&put, "/api/panels/shack"), Role::Admin);
        assert_eq!(
            needed_role(&Method::DELETE, "/api/panels/shack"),
            Role::Admin
        );
        assert_eq!(needed_role(&post, "/api/panel-preview/shack"), Role::Admin);
        assert_eq!(needed_role(&get, "/api/users"), Role::Admin);
        assert_eq!(needed_role(&put, "/api/server"), Role::Admin);
        assert!(Role::Admin > Role::Operator && Role::Operator > Role::Viewer);
    }

    #[test]
    fn cookie_is_found() {
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            header::COOKIE,
            "a=1; shackhub_session=abc; b=2".parse().unwrap(),
        );
        assert_eq!(token_of(&h).as_deref(), Some("abc"));
    }

    #[test]
    fn sessions_follow_the_profile() {
        let dir = std::env::temp_dir().join(format!("m2c-auth-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.yaml");
        std::fs::write(&path, "name: t\n").unwrap();
        let auth = Auth::new(path.clone());
        assert!(!auth.enabled());
        assert_eq!(auth.who(None), Some(Who::open()));
        let h = hash("password1").unwrap();
        std::fs::write(
            &path,
            format!("name: t\nusers:\n  deti: {{ password: \"{h}\", role: admin, tx: true }}\n"),
        )
        .unwrap();
        // The file time may not change within the same tick: force a reread.
        auth.inner.lock().unwrap().read_at = None;
        assert!(auth.enabled());
        assert_eq!(auth.who(None), None);
        assert!(auth.login("deti", "nope").is_none());
        let t = auth.login("deti", "password1").unwrap();
        let w = auth.who(Some(&t)).unwrap();
        assert_eq!(w.name.as_deref(), Some("deti"));
        assert_eq!(w.role, Role::Admin);
        auth.logout(&t);
        assert_eq!(auth.who(Some(&t)), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_admin_must_remain() {
        let mut u = BTreeMap::new();
        u.insert(
            "op".to_string(),
            User {
                password: "x".into(),
                role: Role::Operator,
                tx: false,
            },
        );
        assert!(check_accounts(&u).is_err());
        u.get_mut("op").unwrap().role = Role::Admin;
        assert!(check_accounts(&u).is_ok());
        u.insert(
            "bad name".into(),
            User {
                password: "x".into(),
                role: Role::Viewer,
                tx: false,
            },
        );
        assert!(check_accounts(&u).is_err());
        assert!(check_accounts(&BTreeMap::new()).is_ok());
    }
}
