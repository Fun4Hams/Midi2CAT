// SPDX-License-Identifier: GPL-3.0-or-later
//! Midi2CAT command line.
//!
//! `run` starts the bridge with its web UI; `ports`, `monitor` and `check`
//! help to explore controllers and profiles; `service` installs autostart.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use midi2cat_core::config::Profile;
use midi2cat_core::midi::MidiMessage;
use midir::{MidiInput, MidiOutput};
use std::path::PathBuf;
use std::time::Instant;

mod antenna_genius_client;
mod api;
mod console;
mod default_profile;
mod demo;
mod endpoint_util;
mod http_client;
mod hub;
mod icom_client;
mod kenwood_client;
mod logger_client;
mod mqtt_client;
mod probe;
mod rigctld_client;
mod rotctld_client;
mod runtime;
mod service;
#[cfg(feature = "streamdeck")]
mod streamdeck_surface;
mod tci_client;
mod xctl_surface;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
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
    /// Run the bridge. Without a profile file it uses your default profile,
    /// created on first start and set up in the web UI.
    Run {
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
    },
    /// Start Midi2CAT automatically when you log in.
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
    match Cli::parse().command {
        Command::Ports => ports(),
        Command::Monitor { port } => monitor(port),
        Command::Check { profile } => check(match profile {
            Some(p) => p,
            None => default_profile::path()?,
        }),
        Command::Run {
            profile,
            verbose,
            meters,
            listen,
            background,
        } => {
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
                        if created && !background {
                            default_profile::open_browser(url);
                        }
                    }
                    p
                }
            };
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
    let input = MidiInput::new("midi2cat")?;
    let output = MidiOutput::new("midi2cat")?;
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
    let probe = MidiInput::new("midi2cat")?;
    let start = Instant::now();
    let mut connections = Vec::new();
    for p in probe.ports() {
        let name = probe.port_name(&p).unwrap_or_default();
        if let Some(f) = &filter {
            if !name.to_lowercase().contains(&f.to_lowercase()) {
                continue;
            }
        }
        let input = MidiInput::new("midi2cat-monitor")?;
        let label = name.clone();
        let conn = input
            .connect(
                &p,
                "midi2cat-monitor",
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
