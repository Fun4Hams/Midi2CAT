// SPDX-License-Identifier: GPL-3.0-or-later
//! Opus for the sound to and from web pages, for remote operation. A message
//! is a zero as u32 (where uncompressed sound has its sample rate), then one
//! Opus packet of 20 ms, mono.

use ropus::{Application, Bitrate, Channels, DecodeMode, Decoder, Encoder};
use shackhub_core::audio::TxBuffer;

/// Bits a second. Plenty for a receiver's audio.
const BITRATE: u32 = 24_000;
const RATE: u32 = 24_000;
const FRAME: usize = RATE as usize / 50;
/// Browsers send at this rate.
const MIC_RATE: u32 = 48_000;

/// Turns the packets of `shackhub_core::audio::Packer` into Opus messages.
pub struct Compressor {
    encoder: Encoder,
    /// The rate of the packets, and the place between two samples.
    rate: u32,
    phase: f64,
    last: f32,
    frame: Vec<f32>,
}

impl Compressor {
    pub fn new() -> Option<Self> {
        let encoder = Encoder::builder(RATE, Channels::Mono, Application::Audio)
            .bitrate(Bitrate::Bits(BITRATE))
            .complexity(5)
            .build()
            .ok()?;
        Some(Compressor {
            encoder,
            rate: 0,
            phase: 0.0,
            last: 0.0,
            frame: Vec::with_capacity(FRAME),
        })
    }

    pub fn push(&mut self, packet: &[u8], mut send: impl FnMut(Vec<u8>)) {
        let Some((head, data)) = packet.split_at_checked(4) else {
            return;
        };
        let rate = u32::from_le_bytes(head.try_into().unwrap());
        if rate == 0 {
            return;
        }
        if rate != self.rate {
            (self.rate, self.phase) = (rate, 0.0);
        }
        let step = rate as f64 / RATE as f64;
        for b in data.as_chunks::<2>().0 {
            let s = i16::from_le_bytes(*b) as f32 / 32_768.0;
            // Usually the rate fits already.
            while self.phase < 1.0 {
                let at = if step == 1.0 { 1.0 } else { self.phase as f32 };
                self.frame.push(self.last + (s - self.last) * at);
                self.phase += step;
                if self.frame.len() == FRAME {
                    let mut out = vec![0; 1500];
                    if let Ok(n) = self.encoder.encode_float(&self.frame, &mut out[4..]) {
                        out.truncate(4 + n);
                        send(out);
                    }
                    self.frame.clear();
                }
            }
            self.phase -= 1.0;
            self.last = s;
        }
    }
}

/// Reads a page's microphone, compressed or not.
#[derive(Default)]
pub struct Reader(Option<Decoder>);

impl Reader {
    /// Returns whether the message was sound.
    pub fn read(&mut self, message: &[u8], to: &mut TxBuffer) -> bool {
        let Some(packet) = message.strip_prefix(&[0; 4]) else {
            return to.push(message);
        };
        if packet.is_empty() {
            return false;
        }
        if self.0.is_none() {
            self.0 = Decoder::new(MIC_RATE, Channels::Mono).ok();
        }
        let Some(d) = &mut self.0 else { return false };
        // Opus packets hold up to 120 ms.
        let mut pcm = vec![0.0; MIC_RATE as usize * 120 / 1000];
        match d.decode_float(packet, &mut pcm, DecodeMode::Normal) {
            Ok(n) => {
                to.add(MIC_RATE, pcm[..n].iter().copied());
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(rate: u32, n: std::ops::Range<usize>) -> Vec<u8> {
        let mut p = rate.to_le_bytes().to_vec();
        for i in n {
            let s = (i as f32 * 1000.0 / rate as f32 * std::f32::consts::TAU).sin();
            p.extend(((s * 8000.0) as i16).to_le_bytes());
        }
        p
    }

    #[test]
    fn a_tone_survives_and_is_small() {
        for rate in [24_000, 44_100, 16_000] {
            let mut c = Compressor::new().unwrap();
            let (mut r, mut b) = (Reader::default(), TxBuffer::default());
            let part = rate as usize / 40;
            let (mut size, mut out) = (0, Vec::new());
            for k in 0..80 {
                let mut all = Vec::new();
                c.push(&pcm(rate, k * part..(k + 1) * part), |m| all.push(m));
                for m in all {
                    size += m.len();
                    assert!(r.read(&m, &mut b));
                }
                out.extend((0..1200).map(|_| b.next(48_000)));
            }
            // Two seconds.
            assert!((2_000..9_000).contains(&size), "{rate}: {size} bytes");
            let out = &out[48_000..];
            let up = out.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            assert!((998..=1002).contains(&up), "{rate}: {up} Hz");
            let top = out.iter().fold(0.0f32, |t, s| t.max(s.abs()));
            assert!((0.2..0.3).contains(&top), "{rate}: {top}");
        }
    }

    #[test]
    fn nonsense_is_no_sound() {
        let (mut r, mut b) = (Reader::default(), TxBuffer::default());
        assert!(!r.read(&[], &mut b));
        assert!(!r.read(&[0; 4], &mut b));
        for n in 1..200u8 {
            let mut m = vec![0; 4];
            m.extend((0..n).map(|i| i.wrapping_mul(n).wrapping_add(n)));
            r.read(&m, &mut b);
        }
        assert!(r.read(&pcm(48_000, 0..960), &mut b));
    }
}
