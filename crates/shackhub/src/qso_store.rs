// SPDX-License-Identifier: GPL-3.0-or-later
//! QSOs that are not in Wavelog yet, in a file next to the profile
//! (`profile.qsos.json`), so that none is lost when Wavelog or ShackHub is
//! down. The file is the only copy: every change reads it, and replaces it
//! as a whole.

use shackhub_core::qso::Waiting;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// For all stores: the web server and the Wavelog endpoints use the same
/// file, and an endpoint may start before its predecessor is quite gone.
static BUSY: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn beside(profile: &Path) -> Self {
        Store {
            path: profile.with_extension("qsos.json"),
        }
    }

    fn read(&self) -> Result<Vec<Waiting>, String> {
        let shown = self.path.display();
        match std::fs::read_to_string(&self.path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{shown} is damaged: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("cannot read {shown}: {e}")),
        }
    }

    pub fn all(&self) -> Result<Vec<Waiting>, String> {
        let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        self.read()
    }

    /// A damaged file is an error and stays as it is.
    pub fn change<T>(&self, f: impl FnOnce(&mut Vec<Waiting>) -> T) -> Result<T, String> {
        let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.read()?;
        let mut new = old.clone();
        let r = f(&mut new);
        if new != old {
            self.write(&new)
                .map_err(|e| format!("cannot write {}: {e}", self.path.display()))?;
        }
        Ok(r)
    }

    fn write(&self, list: &[Waiting]) -> std::io::Result<()> {
        if list.is_empty() {
            return std::fs::remove_file(&self.path);
        }
        let tmp = self.path.with_extension("json.new");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(list)?)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &self.path)
    }

    /// A name no other QSO has.
    pub fn new_id() -> String {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        format!("{ms}-{}", N.fetch_add(1, Ordering::Relaxed))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A store in a directory of its own.
    pub fn store(name: &str) -> Store {
        let dir = std::env::temp_dir().join(format!("shackhub-qsos-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Store::beside(&dir.join("profile.yaml"))
    }

    pub fn waiting(id: &str, endpoint: &str) -> Waiting {
        Waiting {
            id: id.into(),
            endpoint: endpoint.into(),
            account: "a".into(),
            station: 1,
            call: "DL1ABC".into(),
            band: "20m".into(),
            mode: "SSB".into(),
            time: "2026-12-26 17:50".into(),
            adif: "<CALL:6>DL1ABC <EOR>".into(),
            tries: 0,
            why: String::new(),
            refused: false,
        }
    }

    #[test]
    fn keeps_qsos_and_never_overwrites_a_damaged_file() {
        let s = store("keeps");
        assert!(s.all().unwrap().is_empty());
        s.change(|l| l.push(waiting("1", "wl"))).unwrap();
        s.change(|l| l.push(waiting("2", "wl"))).unwrap();
        assert_eq!(s.all().unwrap().len(), 2);
        s.change(|l| l.retain(|w| w.id != "1")).unwrap();
        assert_eq!(s.all().unwrap()[0].id, "2");
        s.change(|l| l.clear()).unwrap();
        assert!(!s.path.exists());
        std::fs::write(&s.path, "[{\"id\": 1").unwrap();
        assert!(s.change(|l| l.push(waiting("3", "wl"))).is_err());
        assert_eq!(std::fs::read_to_string(&s.path).unwrap(), "[{\"id\": 1");
    }
}
