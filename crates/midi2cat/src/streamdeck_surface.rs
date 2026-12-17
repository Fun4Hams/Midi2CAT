// SPDX-License-Identifier: GPL-3.0-or-later
//! Elgato Stream Deck surface (USB HID).
//!
//! Keys, dials and the touch strip are turned into MIDI messages (see
//! `midi2cat_core::streamdeck`), so mappings and MIDI-learn work as for any
//! MIDI controller. Feedback arrives as private sysex messages and is drawn
//! into key images: a coloured background for LED feedback, and text.

use crate::runtime::{Event, Outputs, SurfaceOut};
use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use elgato_streamdeck::info::Kind;
use elgato_streamdeck::{DeviceStateUpdate, StreamDeck};
use image::{DynamicImage, Rgb, RgbImage};
use midi2cat_core::midi::MidiMessage;
use midi2cat_core::streamdeck::{self as sd, Output, Target};
use midi2cat_core::xtouch::LcdColor;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

const BLINK: Duration = Duration::from_millis(400);
const OFF_BG: [u8; 3] = [24, 24, 24];

/// What one key (or one dial field of the LCD) shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Face {
    /// 0 off, 1 on, 2 blink.
    pub state: u8,
    pub color: Option<LcdColor>,
    pub text: String,
    pub text_color: Option<LcdColor>,
}

impl Face {
    fn background(&self, blink_on: bool) -> [u8; 3] {
        let lit = self.state == 1 || (self.state == 2 && blink_on);
        match (lit, self.color) {
            (true, Some(c)) => sd::rgb(c),
            (true, None) => sd::rgb(LcdColor::Green),
            _ => OFF_BG,
        }
    }
}

/// Lists the connected Stream Decks as (model, serial number).
pub fn list() -> Vec<(String, String)> {
    match elgato_streamdeck::new_hidapi() {
        Ok(api) => elgato_streamdeck::list_devices(&api)
            .into_iter()
            .map(|(k, s)| (format!("{k:?}"), s))
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub fn run(
    name: String,
    serial: Option<String>,
    brightness: Option<u8>,
    tx: UnboundedSender<Event>,
    outputs: Outputs,
    stop: Arc<AtomicBool>,
) {
    let log = |s: String| {
        let _ = tx.send(Event::Log(format!("surface {name}: {s}")));
    };
    let mut warned = false;
    // Faces survive a reconnect, so the keys come back as they were.
    let mut keys: HashMap<u8, Face> = HashMap::new();
    let mut dials: HashMap<u8, Face> = HashMap::new();
    loop {
        match open(serial.as_deref()) {
            Ok(Some((deck, kind, sn))) => {
                warned = false;
                log(format!("connected ({kind:?}, serial {sn})"));
                let (out_tx, out_rx) = channel();
                outputs
                    .lock()
                    .unwrap()
                    .insert(name.clone(), SurfaceOut::Channel(out_tx));
                let _ = tx.send(Event::SurfaceUp(name.clone()));
                let res = serve(
                    &name,
                    &deck,
                    kind,
                    brightness.unwrap_or(70),
                    &out_rx,
                    &tx,
                    &stop,
                    &mut keys,
                    &mut dials,
                );
                outputs.lock().unwrap().remove(&name);
                match res {
                    Ok(()) => return,
                    Err(e) => log(format!("disconnected: {e}")),
                }
            }
            Ok(None) => {
                if !warned {
                    warned = true;
                    log(match &serial {
                        Some(s) => format!("waiting for Stream Deck with serial {s}"),
                        None => "waiting for a Stream Deck".into(),
                    });
                }
            }
            Err(e) => {
                if !warned {
                    warned = true;
                    log(format!("cannot open USB HID: {e}"));
                }
            }
        }
        for _ in 0..20 {
            if stop.load(Ordering::Relaxed) || tx.is_closed() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

type Opened = (Arc<StreamDeck>, Kind, String);

fn open(serial: Option<&str>) -> Result<Option<Opened>, String> {
    let api = elgato_streamdeck::new_hidapi().map_err(|e| e.to_string())?;
    let found = elgato_streamdeck::list_devices(&api)
        .into_iter()
        .find(|(_, s)| serial.is_none_or(|want| want == s));
    let Some((kind, sn)) = found else {
        return Ok(None);
    };
    let deck = StreamDeck::connect(&api, kind, &sn).map_err(|e| format!("{e:?}"))?;
    // `get_reader` needs an Arc; the deck stays on this one thread.
    #[allow(clippy::arc_with_non_send_sync)]
    let deck = Arc::new(deck);
    Ok(Some((deck, kind, sn)))
}

#[allow(clippy::too_many_arguments)]
fn serve(
    name: &str,
    deck: &Arc<StreamDeck>,
    kind: Kind,
    brightness: u8,
    rx: &Receiver<Vec<u8>>,
    tx: &UnboundedSender<Event>,
    stop: &AtomicBool,
    keys: &mut HashMap<u8, Face>,
    dials: &mut HashMap<u8, Face>,
) -> Result<(), String> {
    let err = |e: elgato_streamdeck::StreamDeckError| format!("{e:?}");
    let font =
        FontRef::try_from_slice(epaint_default_fonts::HACK_REGULAR).map_err(|e| e.to_string())?;
    deck.reset().map_err(err)?;
    deck.set_brightness(brightness.min(100)).map_err(err)?;
    let reader = deck.get_reader();
    let key_size = kind.key_image_format().size;
    let lcd = kind.lcd_strip_size();
    let encoders = kind.encoder_count();

    let mut dirty_keys: Vec<u8> = (0..kind.key_count()).collect();
    let mut dirty_lcd = lcd.is_some();
    let mut blink_on = true;
    let mut last_blink = Instant::now();
    let send = |msg: MidiMessage| {
        let _ = tx.send(Event::Midi {
            surface: name.to_string(),
            msg,
        });
    };
    let note = |note: u8, down: bool| MidiMessage::NoteOn {
        channel: 1,
        note,
        velocity: if down { 127 } else { 0 },
    };

    loop {
        for u in reader.read(Some(Duration::from_millis(20))).map_err(err)? {
            match u {
                DeviceStateUpdate::ButtonDown(k) => send(note(k, true)),
                DeviceStateUpdate::ButtonUp(k) => send(note(k, false)),
                DeviceStateUpdate::EncoderDown(e) => send(note(sd::DIAL_PUSH_NOTE + e, true)),
                DeviceStateUpdate::EncoderUp(e) => send(note(sd::DIAL_PUSH_NOTE + e, false)),
                DeviceStateUpdate::EncoderTwist(e, d) => send(MidiMessage::ControlChange {
                    channel: 1,
                    cc: e,
                    value: (d as u8) & 0x7F, // two's complement
                }),
                DeviceStateUpdate::TouchScreenPress(x, _)
                | DeviceStateUpdate::TouchScreenLongPress(x, _) => {
                    if let (Some((w, _)), true) = (lcd, encoders > 0) {
                        let field = (x as usize * encoders as usize / w.max(1)) as u8;
                        send(note(sd::TOUCH_NOTE + field, true));
                        send(note(sd::TOUCH_NOTE + field, false));
                    }
                }
                _ => {}
            }
        }

        loop {
            match rx.try_recv() {
                Ok(bytes) => match sd::parse(&bytes) {
                    Some(Output::Led { key, state, color }) => {
                        let f = keys.entry(key).or_default();
                        f.state = state;
                        f.color = Some(color);
                        dirty_keys.push(key);
                    }
                    Some(Output::Text {
                        target: Target::Key(k),
                        color,
                        text,
                    }) => {
                        let f = keys.entry(k).or_default();
                        f.text = text;
                        f.text_color = color;
                        dirty_keys.push(k);
                    }
                    Some(Output::Text {
                        target: Target::Dial(d),
                        color,
                        text,
                    }) => {
                        let f = dials.entry(d).or_default();
                        f.text = text;
                        f.text_color = color;
                        dirty_lcd = true;
                    }
                    None => {}
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }

        if last_blink.elapsed() >= BLINK {
            last_blink = Instant::now();
            blink_on = !blink_on;
            dirty_keys.extend(keys.iter().filter(|(_, f)| f.state == 2).map(|(k, _)| *k));
        }

        if !dirty_keys.is_empty() || dirty_lcd {
            dirty_keys.sort_unstable();
            dirty_keys.dedup();
            for k in dirty_keys.drain(..) {
                if k >= kind.key_count() || key_size.0 == 0 {
                    continue;
                }
                let face = keys.get(&k).cloned().unwrap_or_default();
                let img = render(&font, key_size.0 as u32, key_size.1 as u32, &face, blink_on);
                deck.set_button_image(k, DynamicImage::ImageRgb8(img))
                    .map_err(err)?;
            }
            if dirty_lcd {
                dirty_lcd = false;
                if let (Some((w, h)), true) = (lcd, encoders > 0) {
                    let fw = (w / encoders as usize) as u32;
                    for d in 0..encoders {
                        let face = dials.get(&d).cloned().unwrap_or_default();
                        let img = render(&font, fw, h as u32, &face, blink_on);
                        let rect = elgato_streamdeck::images::ImageRect::from_image(
                            DynamicImage::ImageRgb8(img),
                        )
                        .map_err(err)?;
                        deck.write_lcd(d as u16 * fw as u16, 0, &rect)
                            .map_err(err)?;
                    }
                }
            }
            deck.flush().map_err(err)?;
        }

        if stop.load(Ordering::Relaxed) || tx.is_closed() {
            let _ = deck.reset();
            return Ok(());
        }
    }
}

/// Draws a key: background colour, then up to two centred lines of text.
pub fn render(font: &FontRef, w: u32, h: u32, face: &Face, blink_on: bool) -> RgbImage {
    let bg = face.background(blink_on);
    let mut img = RgbImage::from_pixel(w, h, Rgb(bg));
    let lines: Vec<&str> = face
        .text
        .split('|')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(2)
        .collect();
    if lines.is_empty() {
        return img;
    }
    let fg = match face.text_color {
        Some(c) if c != LcdColor::Black || bg != OFF_BG => sd::rgb(c),
        _ => {
            // Dark text on light backgrounds.
            let luma = bg[0] as u32 * 3 + bg[1] as u32 * 6 + bg[2] as u32;
            if luma > 1300 {
                [0, 0, 0]
            } else {
                [255, 255, 255]
            }
        }
    };
    let n = lines.len() as f32;
    let margin = w as f32 * 0.06;
    let line_h = (h as f32 - 2.0 * margin) / n;
    for (i, line) in lines.iter().enumerate() {
        // Largest size that fits the width (Hack is monospaced) and height.
        let unit = font.as_scaled(PxScale::from(100.0));
        let width_100: f32 = line.chars().map(|c| unit.h_advance(font.glyph_id(c))).sum();
        let by_width = (w as f32 - 2.0 * margin) * 100.0 / width_100.max(1.0);
        let px = by_width.min(line_h * 0.9).min(h as f32 * 0.45);
        let sf = font.as_scaled(PxScale::from(px));
        let text_w: f32 = line.chars().map(|c| sf.h_advance(font.glyph_id(c))).sum();
        let mut x = (w as f32 - text_w) / 2.0;
        let top = margin + line_h * i as f32 + (line_h - (sf.ascent() - sf.descent())) / 2.0;
        let baseline = top + sf.ascent();
        for c in line.chars() {
            let id = font.glyph_id(c);
            let g = id.with_scale_and_position(px, ab_glyph::point(x, baseline));
            x += sf.h_advance(id);
            let Some(outline) = font.outline_glyph(g) else {
                continue;
            };
            let b = outline.px_bounds();
            outline.draw(|gx, gy, cov| {
                let (px_x, px_y) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                if px_x < 0 || px_y < 0 || px_x >= w as i32 || px_y >= h as i32 {
                    return;
                }
                let p = img.get_pixel_mut(px_x as u32, px_y as u32);
                for ch in 0..3 {
                    let v = p[ch] as f32 * (1.0 - cov) + fg[ch] as f32 * cov;
                    p[ch] = v.round().clamp(0.0, 255.0) as u8;
                }
            });
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_background_and_text() {
        let font = FontRef::try_from_slice(epaint_default_fonts::HACK_REGULAR).unwrap();
        let mut face = Face {
            state: 1,
            color: Some(LcdColor::Red),
            ..Default::default()
        };
        let img = render(&font, 72, 72, &face, true);
        assert_eq!(img.get_pixel(1, 1).0, sd::rgb(LcdColor::Red));

        face.text = "14.074|USB".into();
        let img = render(&font, 72, 72, &face, true);
        let white = img.pixels().filter(|p| p.0 == [255, 255, 255]).count();
        assert!(white > 20, "text drawn: {white} white pixels");

        // Blinking key in its dark phase
        face.state = 2;
        let img = render(&font, 72, 72, &face, false);
        assert_eq!(img.get_pixel(1, 1).0, OFF_BG);
    }
}
