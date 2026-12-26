// SPDX-License-Identifier: GPL-3.0-or-later
//! From a radio's signal stream (TCI IQ) to rows for a spectrum and a
//! waterfall.

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// Rows a second.
pub const ROWS: u32 = 12;
/// What a byte of a row means: `DB_MIN + b * DB_STEP` dB below full scale.
/// 0 is "no signal here", outside of what the radio sends.
pub const DB_MIN: f32 = -160.0;
pub const DB_STEP: f32 = 0.7;

const HEADER: usize = 64;

/// A binary TCI frame with IQ data.
pub struct IqFrame<'a> {
    pub receiver: u32,
    pub rate: u32,
    data: &'a [u8],
}

impl<'a> IqFrame<'a> {
    /// None: not an IQ frame, or one in a format other than 32 bit float.
    pub fn parse(frame: &'a [u8]) -> Option<Self> {
        let (head, data) = frame.split_at_checked(HEADER)?;
        let word = |i: usize| u32::from_le_bytes(head[i * 4..i * 4 + 4].try_into().unwrap());
        let (receiver, rate, format, length, kind) = (word(0), word(1), word(2), word(5), word(6));
        // Float is 3 today and was 4 in the first versions of TCI.
        if kind != 0 || !matches!(format, 3 | 4) || !(8_000..=20_000_000).contains(&rate) {
            return None;
        }
        // `length` counts single numbers, so two for each sample. Old
        // servers send a block of fixed size that is not always full.
        let used = data.len().min((length as usize).saturating_mul(4));
        Some(IqFrame {
            receiver,
            rate,
            data: &data[..used - used % 8],
        })
    }

    pub fn samples(&self) -> impl Iterator<Item = Complex32> + 'a {
        let number = |b: &[u8]| {
            let x = f32::from_le_bytes(b.try_into().unwrap());
            if x.is_finite() {
                x
            } else {
                0.0
            }
        };
        self.data
            .as_chunks::<8>()
            .0
            .iter()
            .map(move |c| Complex32::new(number(&c[..4]), number(&c[4..])))
    }
}

/// The signal strengths over everything the radio sends at one moment.
#[derive(Debug, Clone)]
pub struct Row {
    /// Center frequency and width, in Hz.
    pub center: f64,
    pub rate: f64,
    /// dB below full scale, from the lowest frequency to the highest.
    db: Vec<f32>,
}

/// A part of a row as a page asks for it.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub from: f64,
    pub to: f64,
    pub bins: Vec<u8>,
}

impl Row {
    pub fn from(&self) -> f64 {
        self.center - self.rate / 2.0
    }

    pub fn to(&self) -> f64 {
        self.center + self.rate / 2.0
    }

    /// `span` Hz around `center`, moved to where the radio sends something;
    /// a span of 0 is everything. `mirror`: the radio sends the frequencies
    /// the wrong way round.
    pub fn view(&self, center: f64, span: f64, bins: usize, mirror: bool) -> View {
        let width = if span > 0.0 {
            span.min(self.rate)
        } else {
            self.rate
        };
        let from = (center - width / 2.0).clamp(self.from(), self.to() - width);
        let n = self.db.len();
        let per = width / bins as f64;
        // Which line of the FFT a frequency falls on.
        let line = |hz: f64| ((hz - self.from()) / self.rate * n as f64).round() as usize;
        let bins = (0..bins)
            .map(|i| {
                let a = line(from + per * i as f64).min(n - 1);
                let b = line(from + per * (i + 1) as f64).clamp(a + 1, n);
                // The strongest, so that a narrow signal is never lost.
                let db = (a..b)
                    .map(|k| self.db[if mirror { (n - k) % n } else { k }])
                    .fold(f32::MIN, f32::max);
                ((db - DB_MIN) / DB_STEP).round().clamp(1.0, 255.0) as u8
            })
            .collect();
        View {
            from,
            to: from + width,
            bins,
        }
    }
}

/// Turns samples into rows.
pub struct Analyzer {
    rate: u32,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// The newest samples; `window.len()` of them make a row.
    last: Vec<Complex32>,
    /// Samples since the last row, and how many there are between two.
    since: usize,
    hop: usize,
}

impl Analyzer {
    pub fn new(rate: u32) -> Self {
        let hop = (rate / ROWS).max(1) as usize;
        let n = hop.next_power_of_two().clamp(1024, 65536);
        // Blackman-Harris: a strong signal does not cover the weak ones
        // beside it.
        let window: Vec<f32> = (0..n)
            .map(|i| {
                let x = std::f32::consts::TAU * i as f32 / n as f32;
                0.35875 - 0.48829 * x.cos() + 0.14128 * (2.0 * x).cos() - 0.01168 * (3.0 * x).cos()
            })
            .collect();
        let sum: f32 = window.iter().sum();
        Analyzer {
            rate,
            fft: FftPlanner::new().plan_fft_forward(n),
            window: window.iter().map(|w| w / sum).collect(),
            last: Vec::with_capacity(n * 2),
            since: 0,
            hop,
        }
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Add samples. Returns the newest row, if one became due.
    pub fn push(&mut self, samples: impl Iterator<Item = Complex32>, center: f64) -> Option<Row> {
        let before = self.last.len();
        self.last.extend(samples);
        self.since += self.last.len() - before;
        let n = self.window.len();
        if self.last.len() > n {
            self.last.drain(..self.last.len() - n);
        }
        if self.since < self.hop || self.last.len() < n {
            return None;
        }
        self.since %= self.hop;
        let mut buf: Vec<Complex32> = self
            .last
            .iter()
            .zip(&self.window)
            .map(|(s, w)| s * w)
            .collect();
        self.fft.process(&mut buf);
        // The FFT starts at the center; the lower half comes last.
        buf.rotate_left(n / 2);
        Some(Row {
            center,
            rate: self.rate as f64,
            db: buf
                .iter()
                .map(|c| 10.0 * c.norm_sqr().max(1e-20).log10())
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, offset: f64, level: f32, n: usize) -> Vec<Complex32> {
        (0..n)
            .map(|i| {
                let a = std::f64::consts::TAU * offset * i as f64 / rate as f64;
                Complex32::new(a.cos() as f32, a.sin() as f32) * level
            })
            .collect()
    }

    fn strongest(v: &View) -> (f64, f32) {
        let (i, b) = v.bins.iter().enumerate().max_by_key(|(_, b)| **b).unwrap();
        let per = (v.to - v.from) / v.bins.len() as f64;
        (
            v.from + per * (i as f64 + 0.5),
            DB_MIN + *b as f32 * DB_STEP,
        )
    }

    #[test]
    fn a_tone_lands_on_its_frequency() {
        for rate in [48_000, 192_000, 384_000] {
            let mut a = Analyzer::new(rate);
            let row = a
                .push(
                    tone(rate, 5_000.0, 0.01, rate as usize / 4).into_iter(),
                    14.1e6,
                )
                .unwrap();
            let all = row.view(0.0, 0.0, 1000, false);
            assert_eq!((all.from, all.to), (row.from(), row.to()));
            let (hz, db) = strongest(&all);
            assert!((hz - 14_105_000.0).abs() <= rate as f64 / 1000.0, "{hz}");
            assert!((db + 40.0).abs() < 1.5, "{db}");
            // Zoomed in.
            let near = row.view(14_105_000.0, 2_000.0, 200, false);
            assert_eq!((near.from, near.to), (14_104_000.0, 14_106_000.0));
            assert!((strongest(&near).0 - 14_105_000.0).abs() < 25.0);
            // Sent the wrong way round.
            let (hz, _) = strongest(&row.view(0.0, 0.0, 1000, true));
            assert!((hz - 14_095_000.0).abs() <= rate as f64 / 1000.0, "{hz}");
        }
    }

    #[test]
    fn a_view_stays_within_the_signal() {
        let mut a = Analyzer::new(48_000);
        let row = a
            .push(tone(48_000, 0.0, 1.0, 9000).into_iter(), 7e6)
            .unwrap();
        let v = row.view(1e6, 10_000.0, 7, false);
        assert_eq!((v.from, v.to, v.bins.len()), (6_976_000.0, 6_986_000.0, 7));
        let v = row.view(9e6, 10_000.0, 7, false);
        assert_eq!((v.from, v.to), (7_014_000.0, 7_024_000.0));
        // Wider than there is, and finer than the FFT.
        assert_eq!(row.view(7e6, 1e9, 10, false).to, 7_024_000.0);
        assert_eq!(row.view(7e6, 100.0, 2000, false).bins.len(), 2000);
    }

    #[test]
    fn rows_come_at_a_steady_rate() {
        let mut a = Analyzer::new(48_000);
        let rows = tone(48_000, 1000.0, 0.1, 48_000 * 3)
            .chunks(2048)
            .filter_map(|c| a.push(c.iter().copied(), 7e6))
            .count();
        assert!((34..=36).contains(&rows), "{rows}");
    }

    #[test]
    fn frames_are_checked() {
        let frame = |format: u32, kind: u32, length: u32, floats: usize| {
            let mut f = Vec::new();
            for w in [
                1, 48_000, format, 0, 0, length, kind, 2, 0, 0, 0, 0, 0, 0, 0, 0,
            ] {
                f.extend(w.to_le_bytes());
            }
            for i in 0..floats {
                f.extend((i as f32).to_le_bytes());
            }
            f
        };
        let count = |f: &[u8]| IqFrame::parse(f).map(|f| f.samples().count());
        assert_eq!(count(&frame(3, 0, 8, 8)), Some(4));
        assert_eq!(count(&frame(4, 0, 6, 4096)), Some(3)); // not full
        assert_eq!(count(&frame(3, 0, u32::MAX, 5)), Some(2));
        assert_eq!(count(&frame(3, 1, 8, 8)), None); // audio
        assert_eq!(count(&frame(0, 0, 8, 8)), None); // 16 bit
        assert_eq!(count(&[0; 63]), None);
        let f = frame(3, 0, 4, 4);
        let f = IqFrame::parse(&f).unwrap();
        assert_eq!((f.receiver, f.rate), (1, 48_000));
        assert_eq!(f.samples().nth(1), Some(Complex32::new(2.0, 3.0)));
    }
}
