// SPDX-License-Identifier: GPL-3.0-or-later
//! ShackHub command line.
//!
//! `run` starts the bridge with its web UI; `ports`, `monitor` and `check`
//! help to explore controllers and profiles; `service` installs autostart.

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use midir::{MidiInput, MidiOutput};
use shackhub_core::config::Profile;
use shackhub_core::midi::MidiMessage;
use std::path::PathBuf;
use std::time::Instant;

mod antenna_genius_client;
mod antenna_switch_client;
mod api;
mod audio_stream;
mod auth;
mod console;
mod default_profile;
mod demo;
mod dxcluster_client;
mod endpoint_util;
mod http_client;
mod hub;
mod icom_client;
mod kenwood_client;
mod live_stream;
mod logger_client;
mod mic;
mod mqtt_client;
mod opus;
mod probe;
mod qrz_client;
mod qso_store;
mod rigctld_client;
mod rigctld_server;
mod rotctld_client;
mod runtime;
mod service;
mod spectrum_stream;
#[cfg(feature = "streamdeck")]
mod streamdeck_surface;
mod tci_client;
#[cfg(feature = "tray")]
mod tray;
mod wavelog_client;
mod xctl_surface;

#[derive(Parser)]
#[command(version, about, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    /// Without a command ShackHub runs the bridge (as `shackhub run`), so a
    /// double-click on the program starts it.
    #[command(flatten)]
    run: RunArgs,
}

#[derive(Args)]
struct RunArgs {
    /// Profile file (default: your default profile).
    profile: Option<PathBuf>,
    /// Print MIDI, state changes and protocol traffic.
    #[arg(short, long)]
    verbose: bool,
    /// With --verbose: also print meter readings (many per second).
    #[arg(long)]
    meters: bool,
    /// Address of the web UI and REST API (default 127.0.0.1:8737;
    /// 0.0.0.0:8737 for the whole network; "off" to disable).
    #[arg(short, long)]
    listen: Option<String>,
    /// Run without a console window (used by `service install`).
    #[arg(long, hide = true)]
    background: bool,
    /// No tray icon (menu bar icon on macOS).
    #[arg(long)]
    no_tray: bool,
    /// Open the web UI in the browser once it is up (what a double-click
    /// or a plain `shackhub` does).
    #[arg(long)]
    open: bool,
}

#[derive(Subcommand)]
enum Command {
    /// List MIDI input and output ports.
    Ports,
    /// Print every MIDI message from all inputs (or those matching a name).
    Monitor {
        /// Only ports whose name contains this text.
        #[arg(short, long)]
        port: Option<String>,
    },
    /// Load and validate a profile (default: your default profile).
    Check { profile: Option<PathBuf> },
    /// Run the bridge (also what plain `shackhub` does). Without a profile
    /// file it uses your default profile, created on first start and set up
    /// in the web UI.
    Run(RunArgs),
    /// Web UI accounts. With at least one account the web UI asks for a
    /// login; without any it is open to everyone who can reach it.
    User {
        #[command(subcommand)]
        action: UserAction,
    },
    /// Start ShackHub automatically when you log in.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Try the X-Touch One (in "CChg"/"CChgRel" mode) without a radio.
    DemoXtouchOne {
        #[arg(short, long, default_value = "X-Touch One")]
        port: String,
        /// SysEx device id for the LCD and 7-segment display.
        #[arg(long, default_value_t = 0x41, value_parser = parse_u8)]
        device_id: u8,
    },
}

#[derive(Subcommand)]
enum UserAction {
    /// Add an account or change one; asks for the password.
    Set {
        name: String,
        /// viewer (watch), operator (operate the radios) or admin (everything).
        #[arg(short, long, default_value = "operator")]
        role: String,
        /// May key the radio (PTT, tune) from the web UI.
        #[arg(long)]
        tx: bool,
        /// Keep the current password (to change only the role or TX right).
        #[arg(long)]
        keep_password: bool,
        /// Profile file (default: your default profile).
        #[arg(short, long)]
        profile: Option<PathBuf>,
    },
    /// Remove an account.
    Remove {
        name: String,
        #[arg(short, long)]
        profile: Option<PathBuf>,
    },
    /// List the accounts.
    List {
        #[arg(short, long)]
        profile: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ServiceAction {
    /// Install and start the service (default: your default profile).
    Install {
        profile: Option<PathBuf>,
        /// Address of the web UI (default 127.0.0.1:8737).
        #[arg(short, long)]
        listen: Option<String>,
    },
    /// Stop and remove the service.
    Uninstall,
}

fn main() -> Result<()> {
    let r = run_cli();
    // Started by a double-click on Windows: keep the window open on an
    // error, or the message vanishes with it.
    if cfg!(windows) && std::env::args().len() == 1 {
        if let Err(e) = &r {
            eprintln!("Error: {e:#}\n\nPress Enter to close.");
            let _ = std::io::stdin().read_line(&mut String::new());
        }
    }
    r
}

fn run_cli() -> Result<()> {
    endpoint_util::ensure_tls();
    // Started without any argument (a double-click, the macOS app, a menu
    // entry): show the web UI.
    let bare = std::env::args().len() == 1;
    let cli = Cli::parse();
    let mut run = cli.run;
    run.open |= bare;
    match cli.command.unwrap_or(Command::Run(run)) {
        Command::Ports => ports(),
        Command::Monitor { port } => monitor(port),
        Command::User { action } => user(action),
        Command::Check { profile } => check(match profile {
            Some(p) => p,
            None => default_profile::path()?,
        }),
        Command::Run(RunArgs {
            profile,
            verbose,
            meters,
            listen,
            background,
            no_tray,
            open,
        }) => {
            // A second start (the icon clicked again) shows the running one.
            if let Some(url) = ui_url(&listen).filter(|_| already_running(&listen)) {
                println!("ShackHub is already running: {url}");
                default_profile::open_browser_now(&url);
                return Ok(());
            }
            if background {
                service::detach_console();
            }
            if verbose {
                console::start(meters);
            }
            let profile = match profile {
                Some(p) => p,
                None => {
                    let (p, created) = default_profile::ensure()?;
                    let url = ui_url(&listen);
                    if created {
                        println!("Created a new profile: {}", p.display());
                    } else {
                        println!("Profile: {}", p.display());
                    }
                    if let Some(url) = url {
                        println!("Set up your devices at {url}");
                        if (created && !background) || open {
                            default_profile::open_browser(url);
                        }
                    }
                    p
                }
            };
            #[cfg(feature = "tray")]
            if !no_tray {
                let url = ui_url(&listen);
                return tray::run(url, move || runtime::run(&profile, verbose, listen));
            }
            let _ = no_tray;
            runtime::run(&profile, verbose, listen)
        }
        Command::Service { action } => match action {
            ServiceAction::Install { profile, listen } => {
                let profile = match profile {
                    Some(p) => p,
                    None => default_profile::ensure()?.0,
                };
                service::install(&profile, listen)
            }
            ServiceAction::Uninstall => service::uninstall(),
        },
        Command::DemoXtouchOne { port, device_id } => demo::run(&port, device_id),
    }
}

/// Whether something already answers on the web UI's port of this computer
/// (another ShackHub, started earlier).
fn already_running(listen: &Option<String>) -> bool {
    let l = listen.as_deref().unwrap_or("127.0.0.1:8737");
    let Some(port) = l.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()) else {
        return false;
    };
    use std::io::{Read, Write};
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let t = std::time::Duration::from_millis(500);
    let Ok(mut c) = std::net::TcpStream::connect_timeout(&addr, t) else {
        return false;
    };
    // Some other program on that port is not ShackHub: start normally and
    // let the web UI report the busy port.
    let _ = c.set_read_timeout(Some(t));
    let _ = c.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n");
    let mut buf = vec![0u8; 4096];
    let mut got = 0;
    while got < buf.len() {
        match c.read(&mut buf[got..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => got += n,
        }
    }
    String::from_utf8_lossy(&buf[..got]).contains("ShackHub")
}

/// The web UI's address for a browser on this computer, or None when off.
fn ui_url(listen: &Option<String>) -> Option<String> {
    let l = listen.as_deref().unwrap_or("127.0.0.1:8737");
    if l.eq_ignore_ascii_case("off") {
        return None;
    }
    let l = l
        .strip_prefix("0.0.0.0:")
        .map(|port| format!("127.0.0.1:{port}"))
        .unwrap_or_else(|| l.to_string());
    Some(format!("http://{l}/"))
}

fn parse_u8(s: &str) -> Result<u8, String> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(hex) => u8::from_str_radix(hex, 16),
        None => s.parse(),
    };
    r.map_err(|e| e.to_string())
}

fn ports() -> Result<()> {
    let input = MidiInput::new("shackhub")?;
    let output = MidiOutput::new("shackhub")?;
    println!("MIDI inputs:");
    for p in input.ports() {
        println!("  {}", input.port_name(&p).unwrap_or_else(|_| "?".into()));
    }
    println!("MIDI outputs:");
    for p in output.ports() {
        println!("  {}", output.port_name(&p).unwrap_or_else(|_| "?".into()));
    }
    #[cfg(feature = "streamdeck")]
    {
        println!("Stream Decks (model, serial):");
        for (model, serial) in streamdeck_surface::list() {
            println!("  {model}  {serial}");
        }
    }
    Ok(())
}

fn monitor(filter: Option<String>) -> Result<()> {
    let probe = MidiInput::new("shackhub")?;
    let start = Instant::now();
    let mut connections = Vec::new();
    for p in probe.ports() {
        let name = probe.port_name(&p).unwrap_or_default();
        if let Some(f) = &filter {
            if !name.to_lowercase().contains(&f.to_lowercase()) {
                continue;
            }
        }
        let input = MidiInput::new("shackhub-monitor")?;
        let label = name.clone();
        let conn = input
            .connect(
                &p,
                "shackhub-monitor",
                move |_ts, bytes, _| {
                    let t = start.elapsed().as_secs_f64();
                    match MidiMessage::parse(bytes) {
                        Some(m) => println!("{t:10.3}  {label:<24}  {m}"),
                        None => println!("{t:10.3}  {label:<24}  (empty)"),
                    }
                },
                (),
            )
            .map_err(|e| anyhow::anyhow!("cannot open {name}: {e}"))?;
        println!("listening on {name}");
        connections.push(conn);
    }
    if connections.is_empty() {
        anyhow::bail!("no matching MIDI input ports");
    }
    println!("press Enter to stop");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(())
}

fn check(path: PathBuf) -> Result<()> {
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let p = Profile::from_yaml(&text).with_context(|| format!("in {}", path.display()))?;
    println!(
        "OK: {} surfaces, {} endpoints, {} mappings, {} feedback rules",
        p.surfaces.len(),
        p.endpoints.len(),
        p.mappings.len(),
        p.feedback.len()
    );
    Ok(())
}

fn user(action: UserAction) -> Result<()> {
    use shackhub_core::config::{Role, User};
    use shackhub_core::profile_edit;
    let path_of = |p: Option<PathBuf>| match p {
        Some(p) => Ok(p),
        None => default_profile::path(),
    };
    let load = |path: &PathBuf| -> Result<(String, Profile)> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        let p = Profile::from_yaml(&text).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok((text, p))
    };
    let save = |path: &PathBuf, text: &str| -> Result<()> {
        Profile::from_yaml(text).map_err(|e| anyhow::anyhow!("{e}"))?;
        let _ = std::fs::copy(path, path.with_extension("yaml.bak"));
        std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
    };
    match action {
        UserAction::List { profile } => {
            let path = path_of(profile)?;
            let (_, p) = load(&path)?;
            if p.users.is_empty() {
                println!("no accounts: the web UI is open to everyone who can reach it");
            }
            for (n, u) in p.users {
                let role = serde_json::to_value(u.role)?;
                println!(
                    "{n}: {}{}",
                    role.as_str().unwrap_or(""),
                    if u.tx { ", TX" } else { "" }
                );
            }
            Ok(())
        }
        UserAction::Remove { name, profile } => {
            let path = path_of(profile)?;
            let (text, mut p) = load(&path)?;
            if p.users.remove(&name).is_none() {
                anyhow::bail!("no account named '{name}'");
            }
            auth::check_accounts(&p.users).map_err(|e| anyhow::anyhow!(e))?;
            let new = profile_edit::remove_map_entry(&text, "users", &name)
                .map_err(|e| anyhow::anyhow!(e))?;
            save(&path, &new)?;
            println!("removed '{name}' from {}", path.display());
            Ok(())
        }
        UserAction::Set {
            name,
            role,
            tx,
            keep_password,
            profile,
        } => {
            let role: Role = serde_json::from_value(serde_json::Value::String(role.to_lowercase()))
                .map_err(|_| anyhow::anyhow!("role must be viewer, operator or admin"))?;
            let path = path_of(profile)?;
            let (text, mut p) = load(&path)?;
            let password = if keep_password {
                p.users
                    .get(&name)
                    .map(|u| u.password.clone())
                    .ok_or_else(|| anyhow::anyhow!("'{name}' has no password yet"))?
            } else {
                let pw = rpassword::prompt_password(format!("Password for {name}: "))?;
                if pw.chars().count() < auth::MIN_PASSWORD {
                    anyhow::bail!(
                        "the password needs at least {} characters",
                        auth::MIN_PASSWORD
                    );
                }
                if rpassword::prompt_password("Again: ")? != pw {
                    anyhow::bail!("the passwords differ");
                }
                auth::hash(&pw).map_err(|e| anyhow::anyhow!(e))?
            };
            let user = User { password, role, tx };
            p.users.insert(name.clone(), user.clone());
            auth::check_accounts(&p.users).map_err(|e| anyhow::anyhow!(e))?;
            let new = profile_edit::upsert_map_entry(
                &text,
                "users",
                &name,
                &serde_json::to_value(&user)?,
            )
            .map_err(|e| anyhow::anyhow!(e))?;
            save(&path, &new)?;
            println!(
                "saved '{name}' in {}; a running ShackHub uses it at once",
                path.display()
            );
            Ok(())
        }
    }
}
