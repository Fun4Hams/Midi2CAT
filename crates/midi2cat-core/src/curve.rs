// SPDX-License-Identifier: GPL-3.0-or-later
//! Transfer curves for faders and knobs (absolute controls) and soft
//! takeover for controls without motors.

use serde::{Deserialize, Serialize};

/// Maps a normalized control position (0.0..=1.0) to a normalized
/// output value (0.0..=1.0). Every curve has an inverse so motor faders and
/// LED rings can show the current value at the right position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Curve {
    #[default]
    Linear,
    /// Audio taper: the position is linear in dB over `range_db`, the output
    /// is linear amplitude. Position 0 is always silence.
    Log { range_db: f64 },
    /// Power curve: output = position^exponent.
    Exp { exponent: f64 },
    /// Piecewise linear through (position, output) points, sorted by position.
    Table(Vec<(f64, f64)>),
}

impl Curve {
    pub fn apply(&self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Curve::Linear => x,
            Curve::Log { range_db } => {
                if x <= 0.0 {
                    0.0
                } else {
                    10f64.powf((x - 1.0) * range_db / 20.0)
                }
            }
            Curve::Exp { exponent } => x.powf(*exponent),
            Curve::Table(points) => interpolate(points, x, false),
        }
    }

    pub fn inverse(&self, y: f64) -> f64 {
        let y = y.clamp(0.0, 1.0);
        match self {
            Curve::Linear => y,
            Curve::Log { range_db } => {
                let floor = 10f64.powf(-range_db / 20.0);
                if y < floor {
                    0.0
                } else {
                    1.0 + 20.0 * y.log10() / range_db
                }
            }
            Curve::Exp { exponent } => y.powf(1.0 / exponent),
            Curve::Table(points) => interpolate(points, y, true),
        }
    }
}

fn interpolate(points: &[(f64, f64)], v: f64, inverse: bool) -> f64 {
    let pts: Vec<(f64, f64)> = if inverse {
        let mut p: Vec<_> = points.iter().map(|&(a, b)| (b, a)).collect();
        p.sort_by(|a, b| a.0.total_cmp(&b.0));
        p
    } else {
        points.to_vec()
    };
    match pts.as_slice() {
        [] => v,
        [only] => only.1,
        _ => {
            if v <= pts[0].0 {
                return pts[0].1;
            }
            for w in pts.windows(2) {
                let ((x0, y0), (x1, y1)) = (w[0], w[1]);
                if v <= x1 {
                    if x1 == x0 {
                        return y1;
                    }
                    return y0 + (v - x0) / (x1 - x0) * (y1 - y0);
                }
            }
            pts[pts.len() - 1].1
        }
    }
}

/// What a knob without motor does when its position differs from the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Takeover {
    /// Apply the control position immediately (value may jump).
    #[default]
    Jump,
    /// Ignore the control until it passes the current value.
    Pickup,
}

/// Tracks whether a control has "picked up" the current value.
#[derive(Debug, Clone, Default)]
pub struct TakeoverState {
    picked_up: bool,
    last_position: Option<f64>,
}

impl TakeoverState {
    /// Call when the value was changed by someone else (e.g. the SDR app).
    pub fn value_changed_externally(&mut self) {
        self.picked_up = false;
    }

    /// Returns `Some(position)` if the control should take effect.
    pub fn filter(
        &mut self,
        mode: Takeover,
        position: f64,
        current: f64,
        tolerance: f64,
    ) -> Option<f64> {
        let prev = self.last_position.replace(position);
        if mode == Takeover::Jump || self.picked_up {
            self.picked_up = true;
            return Some(position);
        }
        let crossed = match prev {
            Some(p) => (p - current) * (position - current) <= 0.0,
            None => false,
        };
        if crossed || (position - current).abs() <= tolerance {
            self.picked_up = true;
            Some(position)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn log_curve_endpoints_and_midpoint() {
        let c = Curve::Log { range_db: 60.0 };
        assert_eq!(c.apply(0.0), 0.0);
        assert!(close(c.apply(1.0), 1.0));
        assert!(close(c.apply(0.5), 10f64.powf(-1.5))); // −30 dB
    }

    #[test]
    fn curves_invert() {
        for c in [
            Curve::Linear,
            Curve::Log { range_db: 48.0 },
            Curve::Exp { exponent: 2.0 },
            Curve::Table(vec![(0.0, 0.0), (0.5, 0.2), (1.0, 1.0)]),
        ] {
            for x in [0.1, 0.3, 0.5, 0.8, 1.0] {
                assert!(close(c.inverse(c.apply(x)), x), "{c:?} at {x}");
            }
        }
    }

    #[test]
    fn pickup_waits_until_crossing() {
        let mut t = TakeoverState::default();
        assert_eq!(t.filter(Takeover::Pickup, 0.1, 0.5, 0.01), None);
        assert_eq!(t.filter(Takeover::Pickup, 0.3, 0.5, 0.01), None);
        assert_eq!(t.filter(Takeover::Pickup, 0.6, 0.5, 0.01), Some(0.6));
        assert_eq!(t.filter(Takeover::Pickup, 0.2, 0.6, 0.01), Some(0.2));
        t.value_changed_externally();
        assert_eq!(t.filter(Takeover::Pickup, 0.25, 0.9, 0.01), None);
    }
}
