// SPDX-License-Identifier: GPL-3.0-or-later
//! The profile used when none is given on the command line: one file in the
//! user's settings folder, created on first start, so that the bridge can
//! be set up from the web UI alone.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// A valid profile with nothing in it yet.
const STARTER: &str = "\
# ShackHub profile, created on first start.
# Add your controllers and radios in the web UI (Devices tab), then assign
# controls with MIDI-learn (Mappings tab). Changes made there keep the
# comments in this file. See examples/ in the source for complete setups.
version: 1
name: My station

surfaces: {}

endpoints: {}

mappings: []

feedback: []
";

/// Where the default profile lives:
/// - macOS: `~/Library/Application Support/ShackHub/profile.yaml`
/// - Windows: `%APPDATA%\\ShackHub\\profile.yaml`
/// - Linux and others: `$XDG_CONFIG_HOME/shackhub/profile.yaml`
///   (default `~/.config/shackhub/profile.yaml`)
pub fn path() -> Result<PathBuf> {
    Ok(dir_named("ShackHub", "shackhub")
        .context("cannot find your home folder; give a profile file on the command line")?
        .join("profile.yaml"))
}

/// The settings folder for an app name (`mac_win` on macOS and Windows,
/// `linux` in `~/.config`).
fn dir_named(mac_win: &str, linux: &str) -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support").join(mac_win))
    } else if cfg!(windows) {
        env("APPDATA").map(|a| a.join(mac_win))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".config")))
            .map(|c| c.join(linux))
    }
}

/// Copy a profile from the folder of the old name (Midi2CAT) to `p`, with
/// its backup. Returns whether one was found.
fn adopt_legacy(p: &Path) -> Result<bool> {
    let Some(old_dir) = dir_named("Midi2CAT", "midi2cat") else {
        return Ok(false);
    };
    adopt_from(&old_dir, p)
}

fn adopt_from(old_dir: &Path, p: &Path) -> Result<bool> {
    let old = old_dir.join("profile.yaml");
    if !old.exists() {
        return Ok(false);
    }
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::copy(&old, p).with_context(|| format!("copying {}", old.display()))?;
    let bak = old_dir.join("profile.yaml.bak");
    if bak.exists() {
        let _ = std::fs::copy(&bak, p.with_extension("yaml.bak"));
    }
    eprintln!(
        "Midi2CAT is now ShackHub: copied your profile from {} to {}",
        old.display(),
        p.display()
    );
    Ok(true)
}

/// The default profile's path, created with [`STARTER`] when missing.
/// Returns whether it was created now.
pub fn ensure() -> Result<(PathBuf, bool)> {
    let p = path()?;
    if p.exists() || adopt_legacy(&p)? {
        return Ok((p, false));
    }
    create(&p)?;
    Ok((p, true))
}

fn create(p: &Path) -> Result<()> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(p, STARTER).with_context(|| format!("writing {}", p.display()))
}

/// Open the web UI in the default browser (first start only); errors are
/// ignored, the address is printed anyway.
pub fn open_browser(url: String) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        open_browser_now(&url);
    });
}

/// Open `url` in the default browser now.
pub fn open_browser_now(url: &str) {
    let r = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    let _ = r;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_is_valid_and_editable() {
        let p = shackhub_core::config::Profile::from_yaml(STARTER).unwrap();
        assert!(p.surfaces.is_empty() && p.endpoints.is_empty());
        let v = serde_json::json!({"kind": "midi", "port": "X-Touch One", "profile": "xtouch-one"});
        let s =
            shackhub_core::profile_edit::upsert_map_entry(STARTER, "surfaces", "xtouch_one", &v)
                .unwrap();
        assert!(s.contains("# ShackHub profile"));
        assert!(s.contains("surfaces:\n  xtouch_one: { kind: midi"), "{s}");
    }

    #[test]
    fn copies_the_old_profile() {
        let base = std::env::temp_dir().join(format!("shackhub-legacy-{}", std::process::id()));
        let old = base.join("Midi2CAT");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("profile.yaml"), "name: old\n").unwrap();
        std::fs::write(old.join("profile.yaml.bak"), "name: older\n").unwrap();
        let p = base.join("ShackHub").join("profile.yaml");
        assert!(adopt_from(&old, &p).unwrap());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "name: old\n");
        assert!(p.with_extension("yaml.bak").exists());
        assert!(!adopt_from(&base.join("none"), &p).unwrap());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn creates_the_file_once() {
        let dir = std::env::temp_dir().join(format!("shackhub-test-{}", std::process::id()));
        let p = dir.join("sub/profile.yaml");
        create(&p).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), STARTER);
        let _ = std::fs::remove_dir_all(dir);
    }
}
