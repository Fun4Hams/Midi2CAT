// SPDX-License-Identifier: GPL-3.0-or-later
//! Start ShackHub automatically when the user logs in:
//! a launchd agent on macOS, a systemd user service on Linux, and a
//! scheduled task on Windows. MIDI devices belong to the logged-in user,
//! so this is a per-user service, not a system daemon.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "macos")]
const LABEL: &str = "de.fun4hams.shackhub";

fn exe() -> Result<PathBuf> {
    std::env::current_exe()
        .context("cannot find the shackhub program")?
        .canonicalize()
        .context("cannot resolve the shackhub program path")
}

#[cfg(unix)]
fn home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .context("HOME is not set")
}

fn run_cmd(cmd: &mut Command) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("cannot run {cmd:?}"))?;
    if !status.success() {
        bail!("{cmd:?} failed ({status})");
    }
    Ok(())
}

fn args(profile: &Path, listen: &Option<String>) -> Result<Vec<String>> {
    let profile = profile
        .canonicalize()
        .with_context(|| format!("cannot find {}", profile.display()))?;
    let mut a = vec![
        exe()?.display().to_string(),
        "run".into(),
        profile.display().to_string(),
        "--background".into(),
    ];
    if let Some(l) = listen {
        a.push("--listen".into());
        a.push(l.clone());
    }
    Ok(a)
}

pub fn install(profile: &Path, listen: Option<String>) -> Result<()> {
    // Check the profile first: a broken one would restart forever.
    let text = std::fs::read_to_string(profile)
        .with_context(|| format!("reading {}", profile.display()))?;
    shackhub_core::config::Profile::from_yaml(&text)
        .with_context(|| format!("in {}", profile.display()))?;
    let a = args(profile, &listen)?;
    // Under its old name (Midi2CAT) the program used another service name.
    platform::remove_legacy();
    platform::install(&a)?;
    let url = listen.unwrap_or_else(|| crate::runtime::DEFAULT_LISTEN.to_string());
    println!("ShackHub now starts when you log in. Web UI: http://{url}/");
    Ok(())
}

pub fn uninstall() -> Result<()> {
    platform::uninstall()?;
    println!("ShackHub no longer starts automatically.");
    Ok(())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;

    fn plist_path() -> Result<PathBuf> {
        Ok(home()?
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist")))
    }

    fn uid() -> String {
        Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_else(|| "501".into())
    }

    fn xml(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    pub fn install(args: &[String]) -> Result<()> {
        let path = plist_path()?;
        std::fs::create_dir_all(path.parent().unwrap())?;
        let log = home()?.join("Library/Logs/shackhub.log");
        let items: String = args
            .iter()
            .map(|a| format!("    <string>{}</string>\n", xml(a)))
            .collect();
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{items}  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
            log = xml(&log.display().to_string())
        );
        // Replace a running agent.
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{}/{LABEL}", uid())])
            .status();
        std::fs::write(&path, plist)?;
        run_cmd(Command::new("launchctl").args([
            "bootstrap",
            &format!("gui/{}", uid()),
            &path.display().to_string(),
        ]))?;
        println!("Installed {}", path.display());
        println!("Log file: {}", log.display());
        Ok(())
    }

    pub fn remove_legacy() {
        const OLD: &str = "de.fun4hams.midi2cat";
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{}/{OLD}", uid())])
            .status();
        if let Ok(h) = home() {
            let _ =
                std::fs::remove_file(h.join("Library/LaunchAgents").join(format!("{OLD}.plist")));
        }
    }

    pub fn uninstall() -> Result<()> {
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("gui/{}/{LABEL}", uid())])
            .status();
        let path = plist_path()?;
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        Ok(())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use super::*;

    fn unit_path() -> Result<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .map(Ok)
            .unwrap_or_else(|| home().map(|h| h.join(".config")))?;
        Ok(base.join("systemd/user/shackhub.service"))
    }

    fn quote(a: &str) -> String {
        if a.chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\\')
        {
            format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\""))
        } else {
            a.to_string()
        }
    }

    pub fn install(args: &[String]) -> Result<()> {
        let path = unit_path()?;
        std::fs::create_dir_all(path.parent().unwrap())?;
        let exec: Vec<String> = args.iter().map(|a| quote(a)).collect();
        let unit = format!(
            "[Unit]\n\
             Description=ShackHub: controllers, radios and station in one hub\n\
             After=network-online.target sound.target\n\n\
             [Service]\n\
             ExecStart={}\n\
             Restart=always\n\
             RestartSec=3\n\n\
             [Install]\n\
             WantedBy=default.target\n",
            exec.join(" ")
        );
        std::fs::write(&path, unit)?;
        run_cmd(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
        run_cmd(Command::new("systemctl").args(["--user", "enable", "--now", "shackhub.service"]))?;
        let _ = Command::new("systemctl")
            .args(["--user", "restart", "shackhub.service"])
            .status();
        println!("Installed {}", path.display());
        println!("Logs: journalctl --user -u shackhub -f");
        println!(
            "On a computer without a desktop login (e.g. a Raspberry Pi), also run:\n  sudo loginctl enable-linger $USER"
        );
        Ok(())
    }

    pub fn remove_legacy() {
        let Ok(unit) = unit_path() else { return };
        let old = unit.with_file_name("midi2cat.service");
        if old.exists() {
            let _ = Command::new("systemctl")
                .args(["--user", "disable", "--now", "midi2cat.service"])
                .status();
            let _ = std::fs::remove_file(old);
        }
    }

    pub fn uninstall() -> Result<()> {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", "shackhub.service"])
            .status();
        let path = unit_path()?;
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    const TASK: &str = "ShackHub";

    pub fn install(args: &[String]) -> Result<()> {
        let tr: Vec<String> = args.iter().map(|a| format!("\"{a}\"")).collect();
        run_cmd(Command::new("schtasks").args([
            "/Create",
            "/F",
            "/SC",
            "ONLOGON",
            "/RL",
            "LIMITED",
            "/TN",
            TASK,
            "/TR",
            &tr.join(" "),
        ]))?;
        let _ = Command::new("schtasks")
            .args(["/Run", "/TN", TASK])
            .status();
        println!("Installed the scheduled task '{TASK}' (runs at logon).");
        Ok(())
    }

    pub fn remove_legacy() {
        let quiet = || std::process::Stdio::null();
        let _ = Command::new("schtasks")
            .args(["/End", "/TN", "Midi2CAT"])
            .stdout(quiet())
            .stderr(quiet())
            .status();
        let _ = Command::new("schtasks")
            .args(["/Delete", "/F", "/TN", "Midi2CAT"])
            .stdout(quiet())
            .stderr(quiet())
            .status();
    }

    pub fn uninstall() -> Result<()> {
        let _ = Command::new("schtasks")
            .args(["/End", "/TN", TASK])
            .status();
        run_cmd(Command::new("schtasks").args(["/Delete", "/F", "/TN", TASK]))
    }
}

/// Detach from the console window when started in the background on
/// Windows (the scheduled task would otherwise show one).
pub fn detach_console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn FreeConsole() -> i32;
        }
        // SAFETY: FreeConsole has no preconditions.
        unsafe {
            FreeConsole();
        }
    }
}
