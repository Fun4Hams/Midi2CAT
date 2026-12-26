// SPDX-License-Identifier: GPL-3.0-or-later
//! A radio's receive audio for web pages: over TCI, or from a sound device
//! on this computer (the USB port of a transceiver). It is only fetched while
//! a page listens.

use crate::live_stream::{self, Feed, TciReader, TciSource, Watching};
use crate::mic::Line;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat};
use shackhub_core::audio::{AudioFrame, Packer};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// See `shackhub_core::audio::Packer`.
pub type Packet = Arc<Vec<u8>>;

/// Where a radio's sound comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Tci(TciSource),
    /// The name or ID of a sound device.
    Device(String),
}

#[derive(Clone, Default)]
pub struct Streams {
    tci: live_stream::Streams<TciSource, Packet>,
    devices: live_stream::Streams<String, Packet>,
}

/// Packets a page may be late, about half a second.
const BACKLOG: usize = 20;
const NO_AUDIO: &str =
    "The radio sends no audio over TCI. Is it switched on, and does its software support it?";

impl Streams {
    pub fn watch(&self, source: &Source) -> Watching<Packet> {
        match source {
            Source::Tci(s) => {
                let receiver = s.1;
                self.tci.watch(s.clone(), BACKLOG, |feed| {
                    let reader = move || Sound {
                        receiver,
                        packer: None,
                    };
                    tokio::spawn(live_stream::run_tci(feed, "audio", NO_AUDIO, reader));
                })
            }
            // Sound devices want a thread of their own.
            Source::Device(name) => self.devices.watch(name.clone(), BACKLOG, |feed| {
                let name = name.clone();
                std::thread::spawn(move || record(&name, &Arc::new(feed)));
            }),
        }
    }
}

struct Sound {
    receiver: u32,
    packer: Option<Packer>,
}

impl TciReader<Packet> for Sound {
    fn frame(&mut self, frame: &[u8], feed: &Feed<TciSource, Packet>) -> bool {
        let Some(f) = AudioFrame::parse(frame).filter(|f| f.receiver == self.receiver) else {
            return false;
        };
        let fits = |p: &Packer| p.fits(f.rate, f.channels);
        if !self.packer.as_ref().is_some_and(fits) {
            self.packer = Some(Packer::new(f.rate, f.channels));
        }
        let p = self.packer.as_mut().expect("just set");
        feed.say("");
        p.push(f.samples(), |b| feed.send(Arc::new(b)));
        true
    }
}

// ------------------------------------------------------------ sound devices

/// A sound device. `device` is what goes into the
/// profile.
#[derive(serde::Serialize, Debug, Clone, PartialEq)]
pub struct Offer {
    pub device: String,
    pub name: String,
}

/// From a sound device to ShackHub, or the other way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Way {
    In,
    Out,
}

/// The devices a user can choose from. Takes a moment: not for async code.
pub fn offers(way: Way) -> Vec<Offer> {
    let all: Vec<(String, String)> = devices(way)
        .into_iter()
        .filter(|(_, id, _)| offered(id))
        .map(|(_, id, name)| (id, name))
        .collect();
    all.iter()
        .map(|(id, name)| Offer {
            // Names survive another USB port, IDs often do not. But two
            // radios of the same make can have the same name.
            device: if all.iter().filter(|(_, n)| n == name).count() > 1 {
                id.clone()
            } else {
                name.clone()
            },
            name: name.clone(),
        })
        .collect()
}

/// ALSA lists each device many times over, for all kinds of access. This one
/// converts what the hardware can't do.
fn offered(id: &str) -> bool {
    let Some(pcm) = id.strip_prefix("alsa:") else {
        return true;
    };
    matches!(pcm, "default" | "pulse" | "pipewire")
        || pcm
            .strip_prefix("plughw:CARD=")
            .is_some_and(|card| !card.starts_with(|c: char| c.is_ascii_digit()))
}

/// All devices with ID and name.
fn devices(way: Way) -> Vec<(cpal::Device, String, String)> {
    let host = cpal::default_host();
    let all: Vec<cpal::Device> = match way {
        Way::In => host.input_devices().map(Iterator::collect),
        Way::Out => host.output_devices().map(Iterator::collect),
    }
    .unwrap_or_default();
    all.into_iter()
        .filter_map(|d| {
            let id = d.id().ok()?.to_string();
            let name = d.description().ok()?.name().trim().to_string();
            Some((d, id, name))
        })
        .collect()
}

/// The device meant in the profile: by ID, by name, or by a part of the name
/// that only one has.
fn find<'a>(wanted: &str, all: impl Iterator<Item = (&'a str, &'a str)>) -> Option<usize> {
    let all: Vec<_> = all.collect();
    let by = |f: &dyn Fn(&str, &str) -> bool| all.iter().position(|(id, name)| f(id, name));
    let part = wanted.to_lowercase();
    let mut like = all
        .iter()
        .enumerate()
        .filter(|(_, (id, name))| offered(id) && name.to_lowercase().contains(&part));
    by(&|id, _| id == wanted)
        .or_else(|| by(&|id, name| offered(id) && name == wanted))
        .or_else(|| match (like.next(), like.next()) {
            (Some((i, _)), None) => Some(i),
            _ => None,
        })
}

const SILENT: &str = "The sound device delivers only silence. On a Mac, allow ShackHub to use the microphone (System Settings → Privacy & Security): that covers USB sound as well";

fn record(name: &str, feed: &Arc<Feed<String, Packet>>) {
    while !feed.unwatched() {
        if let Err(why) = record_once(name, feed) {
            feed.say(why);
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

/// The device with this name, and its ID.
fn open(name: &str, way: Way) -> Result<(cpal::Device, String), String> {
    let mut all = devices(way);
    let at = find(
        name,
        all.iter().map(|(_, id, name)| (id.as_str(), name.as_str())),
    );
    let Some(at) = at else {
        return Err(format!(
            "There is no sound device “{name}”. Is the radio connected and switched on?"
        ));
    };
    let (device, id, _) = all.swap_remove(at);
    Ok((device, id))
}

/// What went wrong, for the user.
fn words(name: &str, e: cpal::Error) -> String {
    match e.kind() {
        ErrorKind::DeviceBusy => format!("Another program uses the sound device “{name}”"),
        ErrorKind::PermissionDenied => format!(
            "ShackHub may not use the sound device “{name}”. Allow it in the computer's privacy settings, under microphone"
        ),
        ErrorKind::DeviceNotAvailable => format!("The sound device “{name}” is gone"),
        _ => format!("The sound device “{name}” does not work: {e}"),
    }
}

/// Lost a moment, or a hint: it goes on.
fn harmless(e: &cpal::Error) -> bool {
    [
        ErrorKind::Xrun,
        ErrorKind::RealtimeDenied,
        ErrorKind::DeviceChanged,
    ]
    .contains(&e.kind())
}

/// The stream's settings and sample format, if ShackHub knows the format.
fn setup(
    name: &str,
    id: &str,
    config: &cpal::SupportedStreamConfig,
) -> Result<(cpal::StreamConfig, SampleFormat), String> {
    let format = config.sample_format();
    if !readable(format) {
        return Err(format!(
            "The sound device “{name}” uses a format ShackHub does not know ({format})"
        ));
    }
    let mut setup = config.config();
    if id.starts_with("alsa:") {
        // Left to itself, ALSA may collect seconds of sound first.
        if let cpal::SupportedBufferSize::Range { min, max } = *config.buffer_size() {
            setup.buffer_size = cpal::BufferSize::Fixed((setup.sample_rate / 50).clamp(min, max));
        }
    }
    Ok((setup, format))
}

/// Send a microphone to a sound device until the line is closed.
pub fn play(name: &str, line: &Line) -> Result<(), String> {
    let (device, id) = open(name, Way::Out)?;
    let words = |e| words(name, e);
    let config = device.default_output_config().map_err(words)?;
    let (setup, format) = setup(name, &id, &config)?;
    let (rate, channels) = (setup.sample_rate, setup.channels.max(1) as usize);
    let (failed_tx, failed) = mpsc::channel();
    let from = line.clone();
    let stream = device
        .build_output_stream_raw(
            setup,
            format,
            move |data, _| {
                let size = format.sample_size();
                let mut frames = data.bytes_mut().chunks_exact_mut(size * channels);
                let count = frames.len();
                from.fill(rate, count, |s| {
                    for to in frames
                        .next()
                        .into_iter()
                        .flat_map(|f| f.chunks_exact_mut(size))
                    {
                        write(format, s, to);
                    }
                });
            },
            move |e: cpal::Error| {
                if !harmless(&e) {
                    let _ = failed_tx.send(e);
                }
            },
            Some(Duration::from_secs(3)),
        )
        .map_err(words)?;
    stream.play().map_err(words)?;
    while !line.closed() {
        if let Ok(e) = failed.recv_timeout(Duration::from_millis(100)) {
            return Err(words(e));
        }
    }
    Ok(())
}

/// Listen until nobody wants to hear it any more, or the device fails.
fn record_once(name: &str, feed: &Arc<Feed<String, Packet>>) -> Result<(), String> {
    let (device, id) = open(name, Way::In)?;
    let words = |e| words(name, e);
    let config = device.default_input_config().map_err(words)?;
    let (setup, format) = setup(name, &id, &config)?;
    let mut packer = Packer::new(config.sample_rate(), config.channels() as usize);
    let (failed_tx, failed) = mpsc::channel();
    let (heard_tx, heard) = mpsc::channel();
    let out = feed.clone();
    let stream = device
        .build_input_stream_raw(
            setup,
            format,
            move |data, _| {
                let mut sound = false;
                let samples = samples(data).inspect(|s| sound |= *s != 0.0);
                packer.push(samples, |b| out.send(Arc::new(b)));
                let _ = heard_tx.send(sound);
            },
            move |e: cpal::Error| {
                if !harmless(&e) {
                    let _ = failed_tx.send(e);
                }
            },
            Some(Duration::from_secs(3)),
        )
        .map_err(words)?;
    stream.play().map_err(words)?;
    let start = Instant::now();
    let (mut last, mut sound) = (start, false);
    while !feed.unwatched() {
        if let Ok(e) = failed.recv_timeout(Duration::from_millis(250)) {
            return Err(words(e));
        }
        for s in heard.try_iter() {
            last = Instant::now();
            sound |= s;
        }
        if last.elapsed() > Duration::from_secs(3) {
            return Err(format!("The sound device “{name}” delivers nothing"));
        }
        // Even a radio with the volume down is never exactly zero.
        if sound {
            feed.say("");
        } else if start.elapsed() > Duration::from_secs(4) {
            feed.say(SILENT);
        } else if last > start {
            feed.say("");
        }
    }
    Ok(())
}

fn readable(f: SampleFormat) -> bool {
    use SampleFormat::*;
    matches!(f, U8 | I16 | U16 | I24 | I32 | F32 | F64)
}

fn samples(data: &cpal::Data) -> impl Iterator<Item = f32> + '_ {
    let format = data.sample_format();
    data.bytes()
        .chunks_exact(format.sample_size())
        .map(move |b| {
            let four = || [b[0], b[1], b[2], b[3]];
            match format {
                SampleFormat::U8 => (b[0] as f32 - 128.0) / 128.0,
                SampleFormat::I16 => i16::from_ne_bytes([b[0], b[1]]) as f32 / 32_768.0,
                SampleFormat::U16 => u16::from_ne_bytes([b[0], b[1]]) as f32 / 32_768.0 - 1.0,
                // In the lower three bytes of four.
                SampleFormat::I24 => i32::from_ne_bytes(four()) as f32 / 8_388_608.0,
                SampleFormat::I32 => i32::from_ne_bytes(four()) as f32 / 2_147_483_648.0,
                SampleFormat::F32 => f32::from_ne_bytes(four()),
                SampleFormat::F64 => f64::from_ne_bytes(b.try_into().unwrap()) as f32,
                _ => 0.0,
            }
        })
}

/// One sample from -1 to 1, the other way round.
fn write(f: SampleFormat, s: f32, to: &mut [u8]) {
    let s = s.clamp(-1.0, 1.0);
    match f {
        SampleFormat::U8 => to.copy_from_slice(&[(s * 127.0 + 128.0) as u8]),
        SampleFormat::I16 => to.copy_from_slice(&((s * 32_767.0) as i16).to_ne_bytes()),
        SampleFormat::U16 => to.copy_from_slice(&(((s + 1.0) * 32_767.5) as u16).to_ne_bytes()),
        SampleFormat::I24 => to.copy_from_slice(&((s * 8_388_607.0) as i32).to_ne_bytes()),
        SampleFormat::I32 => {
            to.copy_from_slice(&((s as f64 * 2_147_483_647.0) as i32).to_ne_bytes())
        }
        SampleFormat::F32 => to.copy_from_slice(&s.to_ne_bytes()),
        SampleFormat::F64 => to.copy_from_slice(&(s as f64).to_ne_bytes()),
        _ => to.fill(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_stream::tests::radio;
    use tokio::time::timeout;

    fn frame(receiver: u32, value: i16) -> Vec<u8> {
        let mut f = Vec::new();
        for w in [receiver, 48_000, 0, 0, 0, 2048, 1, 2] {
            f.extend(w.to_le_bytes());
        }
        f.resize(64, 0);
        f.extend(value.to_le_bytes().repeat(2048));
        f
    }

    #[tokio::test]
    async fn tci_audio_runs_only_while_someone_listens() {
        let (url, radio) = radio("ready;", vec![frame(0, 1000), frame(1, 8000)]).await;
        let streams = Streams::default();
        let mut w = streams.watch(&Source::Tci((url, 1)));
        let mut last = Vec::new();
        for _ in 0..5 {
            let p = timeout(Duration::from_secs(5), w.items.recv()).await;
            last = p.unwrap().unwrap().to_vec();
        }
        assert_eq!(*w.says.borrow(), "");
        assert_eq!(last.len(), 4 + 2 * 600);
        assert_eq!(last[..4], 24_000u32.to_le_bytes());
        // Only the receiver asked for.
        let v = i16::from_le_bytes([last[4], last[5]]);
        assert!((v - 8000).abs() <= 1, "{v}");
        drop(w);
        let heard = timeout(Duration::from_secs(3), radio)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(heard, ["audio_start:1;", "audio_stop:1;"]);
        assert!(streams.tci.is_empty());
    }

    #[tokio::test]
    async fn a_missing_device_is_explained() {
        let streams = Streams::default();
        let mut w = streams.watch(&Source::Device("no such radio".into()));
        timeout(Duration::from_secs(20), w.says.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(w.says.borrow().contains("no sound device “no such radio”"));
    }

    #[test]
    fn samples_survive_every_format() {
        use SampleFormat::*;
        for f in [U8, I16, U16, I24, I32, F32, F64] {
            for v in [-1.0f32, -0.5, 0.0, 0.25, 1.0] {
                let mut b = vec![0; f.sample_size()];
                write(f, v, &mut b);
                let data = unsafe { cpal::Data::from_parts(b.as_mut_ptr().cast(), 1, f) };
                let back = samples(&data).next().unwrap();
                assert!((back - v).abs() < 0.02, "{f}: {v} became {back}");
            }
        }
    }

    #[test]
    fn devices_are_found_by_id_name_or_part_of_it() {
        let all = [
            ("alsa:hw:CARD=CODEC,DEV=0", "USB Audio CODEC"),
            ("alsa:plughw:CARD=CODEC,DEV=0", "USB Audio CODEC"),
            ("alsa:plughw:CARD=PCH,DEV=0", "HDA Intel"),
            ("alsa:plughw:CARD=1,DEV=0", "HDA Intel"),
        ];
        let f = |w: &str| find(w, all.iter().copied());
        assert_eq!(f("alsa:hw:CARD=CODEC,DEV=0"), Some(0));
        assert_eq!(f("USB Audio CODEC"), Some(1));
        assert_eq!(f("usb audio"), Some(1));
        assert_eq!(f("HDA Intel"), Some(2));
        assert_eq!(f("A"), None); // more than one
        assert_eq!(f("FTX-1"), None);
        // Other systems list each device once.
        let win = [
            ("wasapi:{1}", "Line (2- USB Audio)"),
            ("wasapi:{2}", "Line (USB Audio)"),
        ];
        assert_eq!(find("Line (USB Audio)", win.into_iter()), Some(1));
    }
}
