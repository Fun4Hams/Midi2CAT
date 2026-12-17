// SPDX-License-Identifier: GPL-3.0-or-later
//! Relative encoders and jog wheels: decoding of the different MIDI
//! encodings and speed-dependent acceleration.

use serde::{Deserialize, Serialize};

/// How a controller encodes relative movement in a 7-bit MIDI value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelativeEncoding {
    /// 1..=63 → +1..+63, 127..=65 → −1..−63 (64 → −64).
    TwosComplement,
    /// 1..=63 → +n, 65..=127 → −(n−64). Mackie Control / X-Touch jog wheel.
    SignMagnitude,
    /// 64 = no movement, 65 → +1, 63 → −1.
    BinaryOffset,
    /// A fixed value means one step up, another one step down.
    IncDec { up: u8, down: u8 },
    /// The controller sends absolute positions; the movement is the
    /// difference to the previous value, with wrap-around for endless knobs.
    AbsoluteDelta {
        #[serde(default)]
        wrap: bool,
    },
}

/// Decodes raw 7-bit values into signed tick counts.
#[derive(Debug, Clone)]
pub struct RelativeDecoder {
    encoding: RelativeEncoding,
    last_absolute: Option<u8>,
}

impl RelativeDecoder {
    pub fn new(encoding: RelativeEncoding) -> Self {
        Self {
            encoding,
            last_absolute: None,
        }
    }

    /// Returns the movement in ticks (positive = clockwise / up).
    pub fn decode(&mut self, raw: u8) -> i32 {
        let v = (raw & 0x7f) as i32;
        match self.encoding {
            RelativeEncoding::TwosComplement => {
                if v < 64 {
                    v
                } else {
                    v - 128
                }
            }
            RelativeEncoding::SignMagnitude => {
                if v < 64 {
                    v
                } else {
                    -(v - 64)
                }
            }
            RelativeEncoding::BinaryOffset => v - 64,
            RelativeEncoding::IncDec { up, down } => {
                if raw == up {
                    1
                } else if raw == down {
                    -1
                } else {
                    0
                }
            }
            RelativeEncoding::AbsoluteDelta { wrap } => {
                let prev = self.last_absolute.replace(raw & 0x7f);
                match prev {
                    None => 0,
                    Some(p) => {
                        let mut d = v - p as i32;
                        if wrap {
                            if d > 64 {
                                d -= 128;
                            } else if d < -64 {
                                d += 128;
                            }
                        }
                        d
                    }
                }
            }
        }
    }
}

/// Acceleration settings: a table of (ticks per second, multiplier) pairs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccelerationConfig {
    /// Sorted by rate. The multiplier of the highest entry whose rate is
    /// reached applies.
    pub table: Vec<(f64, f64)>,
    /// Smoothing time constant for the rate estimate, in milliseconds.
    #[serde(default = "default_smoothing_ms")]
    pub smoothing_ms: f64,
    /// Keep the current multiplier for this long between ticks.
    #[serde(default = "default_hold_ms")]
    pub hold_ms: f64,
}

fn default_smoothing_ms() -> f64 {
    120.0
}
fn default_hold_ms() -> f64 {
    150.0
}

impl Default for AccelerationConfig {
    fn default() -> Self {
        Self {
            table: vec![(0.0, 1.0), (5.0, 2.0), (15.0, 10.0), (40.0, 50.0)],
            smoothing_ms: default_smoothing_ms(),
            hold_ms: default_hold_ms(),
        }
    }
}

/// Estimates how fast a jog wheel turns and turns that into a multiplier.
#[derive(Debug, Clone)]
pub struct Accelerator {
    cfg: AccelerationConfig,
    rate: f64,
    last_ms: Option<f64>,
    last_direction: i32,
}

impl Accelerator {
    pub fn new(cfg: AccelerationConfig) -> Self {
        Self {
            cfg,
            rate: 0.0,
            last_ms: None,
            last_direction: 0,
        }
    }

    /// Feed `ticks` that arrived at `now_ms` (monotonic milliseconds).
    /// Returns the scaled movement (`ticks × multiplier`).
    pub fn apply(&mut self, ticks: i32, now_ms: f64) -> f64 {
        if ticks == 0 {
            return 0.0;
        }
        let direction = ticks.signum();
        let count = ticks.unsigned_abs() as f64;
        match self.last_ms {
            Some(last) if direction == self.last_direction => {
                let dt = (now_ms - last).max(1.0);
                let instant_rate = count * 1000.0 / dt;
                if dt > self.cfg.hold_ms + self.cfg.smoothing_ms * 4.0 {
                    // Long pause: start over with fine steps.
                    self.rate = 0.0;
                } else {
                    let alpha = 1.0 - (-dt / self.cfg.smoothing_ms.max(1.0)).exp();
                    self.rate += alpha * (instant_rate - self.rate);
                }
            }
            // First tick or a change of direction: fine steps.
            _ => self.rate = 0.0,
        }
        self.last_ms = Some(now_ms);
        self.last_direction = direction;
        ticks as f64 * self.multiplier()
    }

    /// Current smoothed rate in ticks per second.
    pub fn rate(&self) -> f64 {
        self.rate
    }

    fn multiplier(&self) -> f64 {
        self.cfg
            .table
            .iter()
            .filter(|(r, _)| self.rate >= *r)
            .map(|(_, m)| *m)
            .next_back()
            .unwrap_or(1.0)
    }
}

/// Snap `value` to a multiple of `step` (no-op for `step <= 0`).
pub fn snap(value: f64, step: f64) -> f64 {
    if step <= 0.0 {
        value
    } else {
        (value / step).round() * step
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_magnitude_like_xtouch_jog() {
        let mut d = RelativeDecoder::new(RelativeEncoding::SignMagnitude);
        assert_eq!(d.decode(0x01), 1);
        assert_eq!(d.decode(0x03), 3);
        assert_eq!(d.decode(0x41), -1);
        assert_eq!(d.decode(0x45), -5);
    }

    #[test]
    fn twos_complement() {
        let mut d = RelativeDecoder::new(RelativeEncoding::TwosComplement);
        assert_eq!(d.decode(1), 1);
        assert_eq!(d.decode(127), -1);
        assert_eq!(d.decode(120), -8);
    }

    #[test]
    fn binary_offset() {
        let mut d = RelativeDecoder::new(RelativeEncoding::BinaryOffset);
        assert_eq!(d.decode(65), 1);
        assert_eq!(d.decode(63), -1);
        assert_eq!(d.decode(64), 0);
    }

    #[test]
    fn inc_dec_values() {
        let mut d = RelativeDecoder::new(RelativeEncoding::IncDec { up: 1, down: 127 });
        assert_eq!(d.decode(1), 1);
        assert_eq!(d.decode(127), -1);
        assert_eq!(d.decode(50), 0);
    }

    #[test]
    fn absolute_delta_with_wrap() {
        let mut d = RelativeDecoder::new(RelativeEncoding::AbsoluteDelta { wrap: true });
        assert_eq!(d.decode(10), 0);
        assert_eq!(d.decode(13), 3);
        assert_eq!(d.decode(125), -16);
        assert_eq!(d.decode(2), 5); // wrapped past 127
    }

    #[test]
    fn slow_turning_gives_fine_steps() {
        let mut a = Accelerator::new(AccelerationConfig::default());
        let mut t = 0.0;
        for _ in 0..20 {
            t += 500.0; // 2 ticks per second
            assert_eq!(a.apply(1, t), 1.0);
        }
    }

    #[test]
    fn fast_spin_accelerates_and_pause_resets() {
        let mut a = Accelerator::new(AccelerationConfig::default());
        let mut t = 0.0;
        let mut last = 0.0;
        for _ in 0..50 {
            t += 10.0; // 100 ticks per second
            last = a.apply(1, t);
        }
        assert_eq!(last, 50.0);
        // Long pause, then a single tick is fine again.
        assert_eq!(a.apply(1, t + 2000.0), 1.0);
    }

    #[test]
    fn direction_change_resets_speed() {
        let mut a = Accelerator::new(AccelerationConfig::default());
        let mut t = 0.0;
        for _ in 0..50 {
            t += 10.0;
            a.apply(1, t);
        }
        assert_eq!(a.apply(-1, t + 10.0), -1.0);
    }

    #[test]
    fn snapping() {
        assert_eq!(snap(14_074_037.0, 10.0), 14_074_040.0);
        assert_eq!(snap(7_100_049.0, 100.0), 7_100_000.0);
    }
}
