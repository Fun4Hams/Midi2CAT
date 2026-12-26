// SPDX-License-Identifier: GPL-3.0-or-later
//! DX clusters (DXSpider, AR-Cluster, CC Cluster) and the Reverse Beacon
//! Network: reads their telnet stream and the spots in it, and writes new
//! spots.
//!
//! State keys (under `radio.<name>.`), all read only: `last.call`,
//! `last.freq` (Hz), `last.band`, `last.spotter`, `last.comment`.

use crate::engine::band_of;
use crate::qso::{ascii, clean_call};
use serde::Deserialize;

/// A station someone has heard.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub call: String,
    pub hz: f64,
    pub spotter: String,
    pub comment: String,
    /// When it was spotted (Unix time, s).
    pub at: u64,
    /// Announced just now, not an answer to `sh/dx`.
    pub live: bool,
}

impl Spot {
    pub fn band(&self) -> &'static str {
        band_of(self.hz)
    }
}

/// A line from the cluster, if it is a spot. `now` is Unix time in seconds.
///
/// - `DX de W3LPL:     14025.0  K1ABC        CW 20 dB       1811Z FN20`
/// - `14025.0  K1ABC   26-Dec-2026 1811Z  CW 20 dB       <W3LPL>` (`sh/dx`)
pub fn parse_spot(line: &str, now: u64) -> Option<Spot> {
    let clean: String = line.chars().filter(|c| !c.is_control()).collect();
    let line = clean.trim();
    let live = line
        .get(..6)
        .is_some_and(|s| s.eq_ignore_ascii_case("dx de "));
    if !live {
        return parse_history(line, now);
    }
    let (spotter, rest) = line[6..].split_once(':')?;
    let (hz, rest) = frequency(rest)?;
    let (call, rest) = word(rest)?;
    // The time is the last thing that looks like one; a locator may follow.
    let time = rest
        .split_whitespace()
        .rev()
        .find_map(|w| Some((w, minutes(w)?)));
    let (comment, at) = match time {
        Some((w, m)) => {
            // Spots are fresh, so the time is of the last 24 hours. Clocks
            // differ a little: "in ten minutes" is now.
            let age = (now / 60 + 1440 - m) % 1440;
            let age = if age >= 1430 { 0 } else { age };
            (&rest[..rest.rfind(w)?], now.saturating_sub(age * 60))
        }
        None => (rest, now),
    };
    spot(call, hz, spotter, comment, at, true)
}

fn parse_history(line: &str, now: u64) -> Option<Spot> {
    let (hz, rest) = frequency(line)?;
    let (call, rest) = word(rest)?;
    let (date, rest) = word(rest)?;
    let (time, rest) = word(rest)?;
    let at = day(date)? * 86_400 + minutes(time)? * 60;
    let (comment, spotter) = match rest.rsplit_once('<') {
        Some((c, s)) => (c, s.split('>').next().unwrap_or_default()),
        None => (rest, ""),
    };
    spot(call, hz, spotter, comment, at.min(now), false)
}

fn spot(call: &str, hz: f64, spotter: &str, comment: &str, at: u64, live: bool) -> Option<Spot> {
    let call = call.to_ascii_uppercase();
    is_call(&call).then(|| Spot {
        call,
        hz,
        spotter: spotter.trim().to_ascii_uppercase(),
        comment: comment.split_whitespace().collect::<Vec<_>>().join(" "),
        at,
        live,
    })
}

/// A spot a page wants to send.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSpot {
    pub call: String,
    pub hz: f64,
    #[serde(default)]
    pub comment: String,
}

/// Clusters cut longer comments off.
const COMMENT: usize = 30;

impl NewSpot {
    /// Checked and written the way it is sent, or why it can't be.
    pub fn clean(&self) -> Result<Self, String> {
        let call = clean_call(&self.call)?;
        // Clusters take tenths of a kHz.
        let hz = (self.hz / 100.0).round() * 100.0;
        if band_of(hz).is_empty() {
            return Err("The frequency is outside the amateur bands".into());
        }
        let one_line: String = self
            .comment
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let comment = ascii(&one_line);
        let comment = comment.split_whitespace().collect::<Vec<_>>().join(" ");
        if comment.len() > COMMENT {
            return Err(format!("The comment is longer than {COMMENT} characters"));
        }
        Ok(Self { call, hz, comment })
    }

    /// The command, the same for all cluster programs.
    pub fn command(&self) -> String {
        let line = format!("dx {:.1} {} {}", self.hz / 1000.0, self.call, self.comment);
        line.trim_end().to_string()
    }

    /// Whether a spot is about the same station and frequency.
    pub fn is_like(&self, call: &str, hz: f64) -> bool {
        self.call == call && (self.hz - hz).abs() < 1000.0
    }
}

/// Whether a spot was sent by us. The cluster may leave the SSID out.
pub fn is_from(spotter: &str, login: &str) -> bool {
    let bare = |s: &str| s.split('-').next().unwrap_or_default().to_ascii_uppercase();
    bare(spotter) == bare(login)
}

/// Whether a line may be the answer to a command: not a spot, a bulletin, a
/// message to everyone or the prompt.
pub fn is_answer(line: &str) -> bool {
    let l = line.trim().to_ascii_lowercase();
    let other = [
        "dx de ", "to all", "to local", "wwv de", "wcy de", "wx de", "rbn",
    ];
    !l.is_empty() && !l.ends_with('>') && !other.iter().any(|o| l.starts_with(o))
}

/// Whether this can be a callsign, also with `/P` or an SSID (`-2`).
pub fn is_call(s: &str) -> bool {
    (3..=20).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'/' || b == b'-')
        && s.bytes().any(|b| b.is_ascii_digit())
        && s.bytes().any(|b| b.is_ascii_alphabetic())
}

fn word(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    (end > 0).then(|| s.split_at(end))
}

/// kHz at the start of the text, in Hz.
fn frequency(s: &str) -> Option<(f64, &str)> {
    let (w, rest) = word(s)?;
    let khz: f64 = w.parse().ok()?;
    (100.0..=250_000_000.0)
        .contains(&khz)
        .then(|| ((khz * 1000.0).round(), rest))
}

/// `1811Z` in minutes.
fn minutes(s: &str) -> Option<u64> {
    let d = s.strip_suffix(['Z', 'z'])?;
    if d.len() != 4 || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (h, m): (u64, u64) = (d[..2].parse().ok()?, d[2..].parse().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// `26-Dec-2026` in days since 1970.
fn day(s: &str) -> Option<u64> {
    const MONTHS: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
    let mut p = s.split('-');
    let d: u64 = p.next()?.parse().ok()?;
    let name = p.next()?.to_ascii_lowercase();
    let y: u64 = p.next()?.parse().ok()?;
    let i = MONTHS
        .find(&name)
        .filter(|i| name.len() == 3 && i % 3 == 0)?;
    if !(1..=31).contains(&d) || !(1970..=9999).contains(&y) {
        return None;
    }
    // After Howard Hinnant's `days_from_civil`; the year begins in March.
    let m = i as u64 / 3 + 1;
    let y = if m <= 2 { y - 1 } else { y };
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    (y * 365 + y / 4 - y / 100 + y / 400 + doy).checked_sub(719_468)
}

/// Cuts a telnet stream into lines and leaves telnet's own commands out.
#[derive(Default)]
pub struct Telnet {
    line: Vec<u8>,
    seen: Command,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Command {
    #[default]
    None,
    /// After IAC.
    Start,
    /// After WILL, WONT, DO or DONT: the option follows.
    Option,
    /// Within a subnegotiation, up to IAC SE.
    Sub,
    SubEnd,
}

impl Telnet {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for &b in bytes {
            self.seen = match (self.seen, b) {
                (Command::None, 255) => Command::Start,
                (Command::None, b'\n') => {
                    out.push(self.rest());
                    self.line.clear();
                    Command::None
                }
                (Command::None, _) => {
                    // No cluster sends lines this long.
                    if self.line.len() < 1024 {
                        self.line.push(b);
                    }
                    Command::None
                }
                (Command::Start, 250) => Command::Sub,
                (Command::Start, 251..=254) => Command::Option,
                (Command::Start | Command::Option, _) => Command::None,
                (Command::Sub, 255) => Command::SubEnd,
                (Command::SubEnd, 240) => Command::None,
                (Command::Sub | Command::SubEnd, _) => Command::Sub,
            };
        }
        out
    }

    /// What came after the last line, such as a prompt.
    pub fn rest(&self) -> String {
        String::from_utf8_lossy(&self.line).trim().to_string()
    }

    /// The prompt was answered.
    pub fn clear(&mut self) {
        self.line.clear();
    }
}

#[derive(Debug, PartialEq)]
pub enum Prompt {
    Call,
    Password,
}

/// What an unfinished line asks for.
pub fn prompt(rest: &str) -> Option<Prompt> {
    let t = rest.to_ascii_lowercase();
    if !t.ends_with([':', '>', '?']) {
        None
    } else if t.contains("password") {
        Some(Prompt::Password)
    } else if t.contains("login") || t.contains("call") {
        Some(Prompt::Call)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-26 18:15:00 UTC
    const NOW: u64 = 1_798_308_900;

    #[test]
    fn spots_as_they_are_announced() {
        let s = parse_spot(
            "DX de W3LPL:     14025.0  k1abc        up 2, tnx QSO          1811Z FN20\x07\x07",
            NOW,
        )
        .unwrap();
        assert_eq!(
            (s.call.as_str(), s.hz, s.band()),
            ("K1ABC", 14_025_000.0, "20m")
        );
        assert_eq!(
            (s.spotter.as_str(), s.comment.as_str()),
            ("W3LPL", "up 2, tnx QSO")
        );
        assert_eq!(s.at, NOW - 240);
        assert!(s.live);
        // Reverse Beacon Network; no space after a long call.
        let s = parse_spot(
            "DX de DK9IP-#:7012.34 EA8/DL1ABC/P CW 20 dB 22 WPM CQ 1815Z",
            NOW,
        )
        .unwrap();
        assert_eq!((s.call.as_str(), s.hz), ("EA8/DL1ABC/P", 7_012_340.0));
        assert_eq!(s.comment, "CW 20 dB 22 WPM CQ");
        // The cluster's clock is ahead, and one from before midnight.
        let at = |t: &str, now| {
            parse_spot(&format!("DX de A1A: 7000 K1ABC {t}"), now)
                .unwrap()
                .at
        };
        assert_eq!(at("1817Z", NOW), NOW);
        let midnight = NOW - NOW % 86_400;
        assert_eq!(at("2359Z", midnight + 60), midnight - 60);
        assert_eq!(at("no time", NOW), NOW);
    }

    #[test]
    fn spots_from_the_history() {
        let s = parse_spot(
            " 14025.0  K1ABC       26-Dec-2026 1811Z  CW 20 dB <3        <W3LPL>",
            NOW,
        )
        .unwrap();
        assert_eq!((s.call.as_str(), s.at, s.live), ("K1ABC", NOW - 240, false));
        assert_eq!(
            (s.spotter.as_str(), s.comment.as_str()),
            ("W3LPL", "CW 20 dB <3")
        );
        assert_eq!(day("1-Jan-1970"), Some(0));
        assert_eq!(day("29-Feb-2024"), Some(19_782));
        assert_eq!(day("1-Mar-2024"), Some(19_783));
        assert_eq!(day("1-anf-2024"), None);
    }

    #[test]
    fn other_lines_are_no_spots() {
        for l in [
            "",
            "Hello Deti, this is DB0SUE-7 running DXSpider",
            "DX de W3LPL: nonsense",
            "DX de W3LPL: 14025.0 <script> 1811Z",
            "DX de W3LPL: 14025.0 CQ 1811Z",
            "DX de W3LPL: inf K1ABC 1811Z",
            "DX dé W3LPL: 14025.0 K1ABC 1811Z",
            "WWV de W0MU <18Z> : SFI=150, A=5, K=2",
            "14025.0 K1ABC",
        ] {
            assert_eq!(parse_spot(l, NOW), None, "{l}");
        }
    }

    #[test]
    fn new_spots_are_checked() {
        let new = |call: &str, hz, comment: &str| {
            let (call, comment) = (call.into(), comment.into());
            NewSpot { call, hz, comment }.clean()
        };
        let s = new(" ea8/dl1abc/p ", 14_025_049.0, "für  Jörg\r\nbye").unwrap();
        assert_eq!(s.command(), "dx 14025.0 EA8/DL1ABC/P fuer Joerg bye");
        assert_eq!(new("K1ABC", 7e6, "").unwrap().command(), "dx 7000.0 K1ABC");
        assert!(s.is_like("EA8/DL1ABC/P", 14_025_600.0));
        assert!(!s.is_like("EA8/DL1ABC/P", 14_027_000.0));
        assert!(new("CQ", 14e6, "").is_err());
        assert!(new("K1ABC\nbye", 14e6, "").is_err());
        assert!(new("K1ABC", 13.9e6, "").is_err());
        assert!(new("K1ABC", f64::NAN, "").is_err());
        assert!(new("K1ABC", 14e6, &"x".repeat(31)).is_err());
        assert!(is_from("DL1ABC", "dl1abc-2") && !is_from("DL1AB", "DL1ABC"));
        assert!(is_answer("Sorry, you must be registered to spot"));
        assert!(!is_answer("To ALL de W3LPL: hello") && !is_answer("DL1ABC de DB0SUE >"));
    }

    #[test]
    fn telnet_lines_and_prompts() {
        let mut t = Telnet::default();
        assert!(t.feed(b"\xff\xfb\x01\xff\xfa\x18\x01\xff").is_empty());
        assert_eq!(t.feed(b"\xf0Welcome\r\nlog"), ["Welcome"]);
        assert_eq!(prompt(&t.rest()), None);
        t.feed(b"in: ");
        assert_eq!(prompt(&t.rest()), Some(Prompt::Call));
        t.clear();
        assert_eq!(t.rest(), "");
        assert_eq!(prompt("Please enter your call:"), Some(Prompt::Call));
        assert_eq!(prompt("password:"), Some(Prompt::Password));
        assert_eq!(
            prompt("DL1ABC de DB0SUE-7 26-Dec-2026 1811Z dxspider >"),
            None
        );
    }
}
