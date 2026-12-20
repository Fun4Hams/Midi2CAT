// SPDX-License-Identifier: GPL-3.0-or-later
//! Hamlib rotctld protocol (extended answers, `+` prefix).
//!
//! State keys of a rotator endpoint (all under `radio.<name>.`):
//! - `rot.az`, `rot.el`: the position the rotator reports (degrees).
//! - `rot.target.az`, `rot.target.el`: where to turn; setting one sends
//!   `P az el`. Setting `rot.az` / `rot.el` does the same.
//! - `rot.stop`, `rot.park`: true stops / parks.
//! - `rot.move`: `CW`, `CCW`, `UP`, `DOWN` turns until `rot.stop`.
//! - `rot.speed`: speed for `rot.move`, 1..100 (default 50).

use crate::state::Value;

/// Where the rotator is asked to go; the other axis keeps its target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub az: f64,
    pub el: f64,
}

/// Limits of the azimuth and elevation, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    pub min_az: f64,
    pub max_az: f64,
    pub min_el: f64,
    pub max_el: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            min_az: 0.0,
            max_az: 360.0,
            min_el: 0.0,
            max_el: 90.0,
        }
    }
}

/// The poll: the current position.
pub const POSITION_QUERY: &str = "+p";

/// Read `Azimuth:` and `Elevation:` from a `+p` answer.
pub fn parse_position(lines: &[String]) -> Option<(f64, f64)> {
    let field = |name: &str| {
        lines.iter().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == name).then(|| v.trim().parse::<f64>().ok())?
        })
    };
    Some((field("Azimuth")?, field("Elevation")?))
}

/// Read the limits from a `+\dump_caps` answer (`Min Azimuth: -180.00` …).
/// Missing fields keep the given defaults.
pub fn parse_limits(lines: &[String], mut lim: Limits) -> Limits {
    for l in lines {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let Ok(v) = v.trim().parse::<f64>() else {
            continue;
        };
        match k.trim() {
            "Min Azimuth" => lim.min_az = v,
            "Max Azimuth" => lim.max_az = v,
            "Min Elevation" => lim.min_el = v,
            "Max Elevation" => lim.max_el = v,
            _ => {}
        }
    }
    lim
}

/// Hamlib's direction codes for `M`.
fn direction(v: &str) -> Option<u8> {
    match v.trim().to_ascii_uppercase().as_str() {
        "UP" => Some(2),
        "DOWN" => Some(4),
        "CCW" | "LEFT" => Some(8),
        "CW" | "RIGHT" => Some(16),
        _ => None,
    }
}

/// Turn a state change into a rotctld command. `target` is updated for a
/// position change, `speed` is the current `rot.speed`.
pub fn encode(
    suffix: &str,
    value: &Value,
    target: &mut Target,
    lim: &Limits,
    speed: f64,
) -> Option<String> {
    let num = || value.as_f64();
    match suffix {
        "rot.target.az" | "rot.az" => {
            target.az = num()?.clamp(lim.min_az, lim.max_az);
            Some(format!("+P {:.1} {:.1}", target.az, target.el))
        }
        "rot.target.el" | "rot.el" => {
            target.el = num()?.clamp(lim.min_el, lim.max_el);
            Some(format!("+P {:.1} {:.1}", target.az, target.el))
        }
        "rot.stop" => value.as_bool().then(|| "+S".to_string()),
        "rot.park" => value.as_bool().then(|| "+K".to_string()),
        "rot.move" => {
            let dir = direction(&value.to_string())?;
            Some(format!(
                "+M {dir} {}",
                speed.clamp(1.0, 100.0).round() as i64
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(s: &str) -> Vec<String> {
        s.lines().map(str::to_string).collect()
    }

    #[test]
    fn reads_the_position() {
        let a = lines("get_pos:\nAzimuth: 123.50\nElevation: 12.00\nRPRT 0");
        assert_eq!(parse_position(&a), Some((123.5, 12.0)));
        assert_eq!(parse_position(&lines("get_pos:\nRPRT -1")), None);
    }

    #[test]
    fn reads_limits() {
        let a = lines("Min Azimuth: -180.00\nMax Azimuth: 450.00\nMax Elevation: 180.0");
        let l = parse_limits(&a, Limits::default());
        assert_eq!(
            (l.min_az, l.max_az, l.min_el, l.max_el),
            (-180.0, 450.0, 0.0, 180.0)
        );
    }

    #[test]
    fn position_keeps_the_other_axis_and_limits() {
        let lim = Limits::default();
        let mut t = Target { az: 90.0, el: 10.0 };
        let c = encode("rot.target.az", &Value::Number(400.0), &mut t, &lim, 50.0);
        assert_eq!(c.as_deref(), Some("+P 360.0 10.0"));
        let c = encode("rot.el", &Value::Number(30.0), &mut t, &lim, 50.0);
        assert_eq!(c.as_deref(), Some("+P 360.0 30.0"));
    }

    #[test]
    fn stop_park_and_move() {
        let lim = Limits::default();
        let mut t = Target { az: 0.0, el: 0.0 };
        assert_eq!(
            encode("rot.stop", &Value::Bool(true), &mut t, &lim, 50.0).as_deref(),
            Some("+S")
        );
        assert_eq!(
            encode("rot.stop", &Value::Bool(false), &mut t, &lim, 50.0),
            None
        );
        assert_eq!(
            encode("rot.park", &Value::Bool(true), &mut t, &lim, 50.0).as_deref(),
            Some("+K")
        );
        assert_eq!(
            encode("rot.move", &Value::Text("cw".into()), &mut t, &lim, 30.0).as_deref(),
            Some("+M 16 30")
        );
        assert_eq!(
            encode("rot.move", &Value::Text("x".into()), &mut t, &lim, 30.0),
            None
        );
    }
}
