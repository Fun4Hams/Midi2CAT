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

/// Acceleration settings: how turning speed maps to a "speed level"
/// between 0 (slowest, minimum step) and 1 (fastest, maximum step).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccelerationConfig {
    /// At or below this rate (ticks per second) the minimum step is used.
    #[serde(default = "default_slow")]
    pub slow: f64,
    /// At or above this rate the maximum step is used.
    #[serde(default = "default_fast")]
    pub fast: f64,
    /// Shape between slow and fast: 1 = even, >1 = stays fine longer.
    #[serde(default = "default_curve")]
    pub curve: f64,
    /// Smoothing time constant for the rate estimate, in milliseconds.
    #[serde(default = "default_smoothing_ms")]
    pub smoothing_ms: f64,
    /// A pause longer than this (plus smoothing) starts over with fine steps.
    #[serde(default = "default_hold_ms")]
    pub hold_ms: f64,
}

fn default_slow() -> f64 {
    4.0
}
fn default_fast() -> f64 {
    16.0
}
fn default_curve() -> f64 {
    1.5
}
fn default_smoothing_ms() -> f64 {
    120.0
}
fn default_hold_ms() -> f64 {
    200.0
}

impl Default for AccelerationConfig {
    fn default() -> Self {
        Self {
            slow: default_slow(),
            fast: default_fast(),
            curve: default_curve(),
            smoothing_ms: default_smoothing_ms(),
            hold_ms: default_hold_ms(),
        }
    }
}

/// Estimates how fast a jog wheel turns.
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
    /// Returns the speed level, 0.0 (slow) … 1.0 (fast).
    pub fn update(&mut self, ticks: i32, now_ms: f64) -> f64 {
        if ticks == 0 {
            return self.level();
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
        self.level()
    }

    /// Current smoothed rate in ticks per second.
    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Speed level for the current rate.
    pub fn level(&self) -> f64 {
        let span = (self.cfg.fast - self.cfg.slow).max(0.001);
        let x = ((self.rate - self.cfg.slow) / span).clamp(0.0, 1.0);
        x.powf(self.cfg.curve.max(0.1))
    }
}

/// Step sizes for one mode.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepRange {
    /// Step when turning slowly; also the default snap grid.
    pub min: f64,
    /// Largest step when turning fast (defaults to `min`).
    #[serde(default)]
    pub max: Option<f64>,
    /// Grid the value is snapped to (e.g. 12500 for FM channels);
    /// defaults to `min`.
    #[serde(default)]
    pub snap: Option<f64>,
}

impl StepRange {
    pub fn fixed(step: f64) -> Self {
        Self {
            min: step,
            max: None,
            snap: None,
        }
    }

    /// Step for a speed level: geometric blend from `min` to `max`, rounded
    /// to a multiple of `min` so that steps stay on the grid.
    pub fn step_at(&self, level: f64) -> f64 {
        let min = self.min.max(f64::MIN_POSITIVE);
        let max = self.max.unwrap_or(min).max(min);
        let raw = min * (max / min).powf(level.clamp(0.0, 1.0));
        ((raw / min).round() * min).clamp(min, max)
    }

    pub fn grid(&self) -> f64 {
        self.snap.unwrap_or(self.min)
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

    fn level_after(a: &mut Accelerator, n: usize, interval_ms: f64) -> f64 {
        let mut t = 0.0;
        let mut level = 0.0;
        for _ in 0..n {
            t += interval_ms;
            level = a.update(1, t);
        }
        level
    }

    #[test]
    fn slow_turning_gives_level_zero() {
        let mut a = Accelerator::new(AccelerationConfig::default());
        assert_eq!(level_after(&mut a, 20, 500.0), 0.0); // 2 ticks/s
    }

    #[test]
    fn fast_spin_reaches_full_level_and_pause_resets() {
        let mut a = Accelerator::new(AccelerationConfig::default());
        assert_eq!(level_after(&mut a, 40, 50.0), 1.0); // 20 ticks/s
        assert_eq!(a.update(1, 1_000_000.0), 0.0);
    }

    #[test]
    fn direction_change_resets_speed() {
        let mut a = Accelerator::new(AccelerationConfig::default());
        level_after(&mut a, 40, 50.0);
        assert_eq!(a.update(-1, 2010.0), 0.0);
    }

    #[test]
    fn step_range_blends_on_grid() {
        let cw = StepRange {
            min: 1.0,
            max: Some(500.0),
            snap: None,
        };
        assert_eq!(cw.step_at(0.0), 1.0);
        assert_eq!(cw.step_at(1.0), 500.0);
        let mid = cw.step_at(0.5);
        assert!(mid > 15.0 && mid < 30.0, "{mid}");
        let fm = StepRange {
            min: 12_500.0,
            max: Some(100_000.0),
            snap: None,
        };
        assert_eq!(fm.step_at(0.0), 12_500.0);
        assert_eq!(fm.step_at(0.5) % 12_500.0, 0.0);
        assert_eq!(fm.step_at(1.0), 100_000.0);
        assert_eq!(StepRange::fixed(10.0).step_at(1.0), 10.0);
    }

    #[test]
    fn snapping() {
        assert_eq!(snap(14_074_037.0, 10.0), 14_074_040.0);
        assert_eq!(snap(7_100_049.0, 100.0), 7_100_000.0);
    }
}
