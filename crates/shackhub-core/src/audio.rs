// SPDX-License-Identifier: GPL-3.0-or-later
//! From a radio's sound (TCI audio, or a sound device) to small packets a
//! web page can play.

use std::collections::VecDeque;

/// Pages get at least this rate, or the source's own if that is lower.
/// Enough for everything a receiver sends, FM included.
const RATE: u32 = 24_000;
/// Packets a second. Small ones keep the delay short.
const PACKETS: u32 = 40;
/// Filter length for each step of the rate reduction.
const TAPS: usize = 48;

const HEADER: usize = 64;

/// A binary TCI frame with a receiver's audio.
pub struct AudioFrame<'a> {
    pub receiver: u32,
    pub rate: u32,
    pub channels: usize,
    format: u32,
    data: &'a [u8],
}

impl<'a> AudioFrame<'a> {
    /// None: not a frame with receive audio, or in an unknown format.
    pub fn parse(frame: &'a [u8]) -> Option<Self> {
        let (head, data) = frame.split_at_checked(HEADER)?;
        let word = |i: usize| u32::from_le_bytes(head[i * 4..i * 4 + 4].try_into().unwrap());
        let (receiver, rate, format, length, kind) = (word(0), word(1), word(2), word(5), word(6));
        if kind != 1 || format > 4 || !(4_000..=384_000).contains(&rate) {
            return None;
        }
        // The first versions of TCI had no word for it and sent stereo.
        let channels = match word(7) {
            1 => 1,
            _ => 2,
        };
        // `length` counts single numbers. Old servers send a block of fixed
        // size that is not always full.
        let size = bytes(format);
        let used = data.len().min((length as usize).saturating_mul(size));
        Some(AudioFrame {
            receiver,
            rate,
            channels,
            format,
            data: &data[..used - used % (size * channels)],
        })
    }

    /// The samples of all channels, one after the other, from -1 to 1.
    pub fn samples(&self) -> impl Iterator<Item = f32> + 'a {
        let format = self.format;
        self.data
            .chunks_exact(bytes(format))
            .map(move |b| match format {
                0 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
                1 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
                2 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
                _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            })
    }
}

fn bytes(format: u32) -> usize {
    match format {
        0 => 2,
        1 => 3,
        _ => 4, // float is 3 today and was 4 in the first versions of TCI
    }
}

/// Mixes the channels, lowers the rate and cuts the result into packets:
/// the rate as a little-endian u32, then 16 bit samples, little-endian too.
pub struct Packer {
    rate: u32,
    channels: usize,
    /// Every how many samples one is kept, and the filter for that.
    keep: usize,
    filter: Vec<f32>,
    last: VecDeque<f32>,
    skip: usize,
    /// What came of a sample whose other channels are still missing.
    part: (f32, usize),
    packet: Vec<u8>,
}

impl Packer {
    pub fn new(rate: u32, channels: usize) -> Self {
        let keep = (rate / RATE).max(1) as usize;
        let taps = if keep == 1 { 1 } else { TAPS * keep };
        Packer {
            rate,
            channels: channels.max(1),
            keep,
            filter: low_pass(taps, 0.44 / keep as f64),
            last: std::iter::repeat_n(0.0, taps).collect(),
            skip: 0,
            part: (0.0, 0),
            packet: Vec::new(),
        }
    }

    pub fn fits(&self, rate: u32, channels: usize) -> bool {
        (self.rate, self.channels) == (rate, channels)
    }

    /// Add samples, all channels one after the other. Every full packet goes
    /// to `send`.
    pub fn push(&mut self, samples: impl Iterator<Item = f32>, mut send: impl FnMut(Vec<u8>)) {
        let rate = self.rate / self.keep as u32;
        let full = 4 + 2 * (rate / PACKETS) as usize;
        for s in samples {
            self.part.0 += if s.is_finite() { s } else { 0.0 };
            self.part.1 += 1;
            if self.part.1 < self.channels {
                continue;
            }
            self.last.pop_front();
            self.last.push_back(self.part.0 / self.channels as f32);
            self.part = (0.0, 0);
            self.skip += 1;
            if self.skip < self.keep {
                continue;
            }
            self.skip = 0;
            let v: f32 = self.last.iter().zip(&self.filter).map(|(s, f)| s * f).sum();
            if self.packet.is_empty() {
                self.packet.reserve(full);
                self.packet.extend(rate.to_le_bytes());
            }
            let v = (v.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
            self.packet.extend(v.to_le_bytes());
            if self.packet.len() >= full {
                send(std::mem::take(&mut self.packet));
            }
        }
    }
}

/// A windowed sinc; `cut` is a part of the sample rate.
fn low_pass(taps: usize, cut: f64) -> Vec<f32> {
    use std::f64::consts::{PI, TAU};
    if taps == 1 {
        return vec![1.0];
    }
    let f: Vec<f64> = (0..taps)
        .map(|i| {
            let x = i as f64 - (taps - 1) as f64 / 2.0;
            let sinc = if x == 0.0 {
                2.0 * cut
            } else {
                (TAU * cut * x).sin() / (PI * x)
            };
            let w = TAU * i as f64 / (taps - 1) as f64;
            sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
        })
        .collect();
    let sum: f64 = f.iter().sum();
    f.iter().map(|x| (x / sum) as f32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(format: u32, kind: u32, length: u32, channels: u32, data: &[u8]) -> Vec<u8> {
        let mut f = Vec::new();
        for w in [1, 48_000, format, 0, 0, length, kind, channels] {
            f.extend(w.to_le_bytes());
        }
        f.resize(HEADER, 0);
        f.extend(data);
        f
    }

    #[test]
    fn every_sample_format_is_read() {
        let half = [
            (0, i16::to_le_bytes(-16_384).to_vec()),
            (1, vec![0, 0, 0xC0]),
            (2, i32::to_le_bytes(-1_073_741_824).to_vec()),
            (3, f32::to_le_bytes(-0.5).to_vec()),
            (4, f32::to_le_bytes(-0.5).to_vec()),
        ];
        for (format, sample) in half {
            let f = frame(format, 1, 4, 2, &sample.repeat(4));
            let f = AudioFrame::parse(&f).unwrap();
            assert_eq!((f.receiver, f.rate, f.channels), (1, 48_000, 2));
            assert_eq!(f.samples().collect::<Vec<_>>(), [-0.5; 4], "{format}");
        }
    }

    #[test]
    fn frames_are_checked() {
        let data = [0; 32];
        let count = |f: &[u8]| AudioFrame::parse(f).map(|f| f.samples().count());
        assert_eq!(count(&frame(3, 1, 6, 0, &data)), Some(6)); // not full
        assert_eq!(count(&frame(3, 1, u32::MAX, 1, &data[..7])), Some(1));
        assert_eq!(count(&frame(3, 1, 3, 2, &data)), Some(2)); // half a pair
        assert_eq!(count(&frame(3, 0, 8, 2, &data)), None); // IQ
        assert_eq!(count(&frame(3, 3, 8, 2, &[])), None); // asks for TX audio
        assert_eq!(count(&frame(9, 1, 8, 2, &data)), None);
        assert_eq!(count(&[0; 63]), None);
    }

    /// A second of a tone, on the left channel only if there are two.
    fn play(rate: u32, channels: usize, hz: f64) -> (u32, usize, Vec<f32>) {
        let mut p = Packer::new(rate, channels);
        let tone: Vec<f32> = (0..rate)
            .flat_map(|i| {
                let s = (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin() * 0.5;
                (0..channels).map(move |c| if c == 0 { s as f32 } else { 0.0 })
            })
            .collect();
        let (mut out, mut packets, mut got) = (Vec::new(), 0, 0);
        // In pieces that split packets and even pairs.
        for piece in tone.chunks(331) {
            p.push(piece.iter().copied(), |b| {
                got = u32::from_le_bytes(b[..4].try_into().unwrap());
                packets += 1;
                out.extend(
                    b[4..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32_767.0),
                );
            });
        }
        (got, packets, out)
    }
    fn level(s: &[f32]) -> f32 {
        let s = &s[s.len() / 4..];
        (s.iter().map(|x| x * x).sum::<f32>() / s.len() as f32).sqrt() * 2f32.sqrt()
    }

    #[test]
    fn rates_are_lowered() {
        for (rate, to) in [
            (8_000, 8_000),
            (44_100, 44_100),
            (48_000, 24_000),
            (96_000, 24_000),
            (192_000, 24_000),
        ] {
            let (got, packets, s) = play(rate, 1, 1000.0);
            assert_eq!(got, to);
            assert_eq!(packets, 40, "{rate}");
            assert_eq!(s.len(), (to / 40 * 40) as usize);
            assert!((level(&s) - 0.5).abs() < 0.01, "{rate}: {}", level(&s));
        }
    }

    #[test]
    fn what_no_longer_fits_is_filtered_out() {
        // 17 kHz would come back as a 7 kHz whistle.
        assert!(level(&play(48_000, 1, 17_000.0).2) < 0.001);
        assert!(level(&play(48_000, 1, 8_000.0).2) > 0.49);
    }

    #[test]
    fn channels_are_mixed() {
        let (_, packets, s) = play(48_000, 2, 1000.0);
        assert_eq!(packets, 40);
        assert!((level(&s) - 0.25).abs() < 0.01);
    }

    #[test]
    fn too_loud_is_cut_and_nonsense_is_silent() {
        let mut p = Packer::new(8_000, 1);
        let mut out = Vec::new();
        p.push(
            [9.0, -9.0, f32::NAN, 0.0].into_iter().cycle().take(200),
            |b| out = b,
        );
        let s: Vec<i16> = out[4..12]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(s, [32_767, -32_767, 0, 0]);
    }
}
