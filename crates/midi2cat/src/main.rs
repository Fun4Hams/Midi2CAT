// SPDX-License-Identifier: GPL-3.0-or-later
//! Midi2CAT command line.
//!
//! For now this offers the tools needed to explore controllers:
//! list MIDI ports, monitor what a controller sends, and check a profile.
//! The bridge engine itself follows in step 2.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use midi2cat_core::config::Profile;
use midi2cat_core::midi::MidiMessage;
use midir::{MidiInput, MidiOutput};
use std::path::PathBuf;
use std::time::Instant;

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
    /// Load and validate a profile.
    Check { profile: PathBuf },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Ports => ports(),
        Command::Monitor { port } => monitor(port),
        Command::Check { profile } => check(profile),
    }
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
