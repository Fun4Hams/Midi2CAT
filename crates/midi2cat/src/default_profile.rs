// SPDX-License-Identifier: GPL-3.0-or-later
//! The profile used when none is given on the command line: one file in the
//! user's settings folder, created on first start, so that the bridge can
//! be set up from the web UI alone.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// A valid profile with nothing in it yet.
const STARTER: &str = "\
# Midi2CAT profile, created on first start.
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
/// - macOS: `~/Library/Application Support/Midi2CAT/profile.yaml`
/// - Windows: `%APPDATA%\\Midi2CAT\\profile.yaml`
/// - Linux and others: `$XDG_CONFIG_HOME/midi2cat/profile.yaml`
///   (default `~/.config/midi2cat/profile.yaml`)
pub fn path() -> Result<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/Midi2CAT"))
    } else if cfg!(windows) {
        env("APPDATA").map(|a| a.join("Midi2CAT"))
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".config")))
            .map(|c| c.join("midi2cat"))
    };
    Ok(dir
        .context("cannot find your home folder; give a profile file on the command line")?
        .join("profile.yaml"))
}

/// The default profile's path, created with [`STARTER`] when missing.
/// Returns whether it was created now.
pub fn ensure() -> Result<(PathBuf, bool)> {
    let p = path()?;
    if p.exists() {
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
        let r = if cfg!(target_os = "macos") {
            std::process::Command::new("open").arg(&url).spawn()
        } else if cfg!(windows) {
            std::process::Command::new("cmd")
                .args(["/C", "start", "", &url])
                .spawn()
        } else {
            std::process::Command::new("xdg-open").arg(&url).spawn()
        };
        let _ = r;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_is_valid_and_editable() {
        let p = midi2cat_core::config::Profile::from_yaml(STARTER).unwrap();
        assert!(p.surfaces.is_empty() && p.endpoints.is_empty());
        let v = serde_json::json!({"kind": "midi", "port": "X-Touch One", "profile": "xtouch-one"});
        let s =
            midi2cat_core::profile_edit::upsert_map_entry(STARTER, "surfaces", "xtouch_one", &v)
                .unwrap();
        assert!(s.contains("# Midi2CAT profile"));
        assert!(s.contains("surfaces:\n  xtouch_one: { kind: midi"), "{s}");
    }

    #[test]
    fn creates_the_file_once() {
        let dir = std::env::temp_dir().join(format!("midi2cat-test-{}", std::process::id()));
        let p = dir.join("sub/profile.yaml");
        create(&p).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), STARTER);
        let _ = std::fs::remove_dir_all(dir);
    }
}
