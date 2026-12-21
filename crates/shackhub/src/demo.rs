// SPDX-License-Identifier: GPL-3.0-or-later
//! Hands-on demo for the X-Touch One in "CChg"/"CChgRel" mode, without a
//! radio: the jog wheel tunes a virtual VFO with acceleration (shown on the
//! 7-segment display), the fader sets a volume through the log curve (shown
//! on the LCD and the meter), buttons toggle their own LEDs, the foot switch
//! acts as a PTT indicator.

use anyhow::{anyhow, Result};
use midir::{MidiInput, MidiOutput, MidiOutputConnection};
use shackhub_core::curve::Curve;
use shackhub_core::encoder::{
    snap, AccelerationConfig, Accelerator, RelativeDecoder, RelativeEncoding, StepRange,
};
use shackhub_core::midi::MidiMessage;
use shackhub_core::xtouch::{self, LcdColor};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Demo {
    out: MidiOutputConnection,
    dev: u8,
    freq: f64,
    step_hz: f64,
    jog: RelativeDecoder,
    accel: Accelerator,
    leds: [bool; 35],
    ring: i32,
    touched: bool,
    ptt: bool,
    start: Instant,
}

impl Demo {
    fn send(&mut self, bytes: &[u8]) {
        let _ = self.out.send(bytes);
    }

    fn cc(&mut self, cc: u8, value: u8) {
        self.send(&[0xB0, cc, value]);
    }

    fn lcd(&mut self, upper: &str, lower: &str) {
        let color = if self.ptt {
            LcdColor::Red
        } else if self.touched {
            LcdColor::Yellow
        } else {
            LcdColor::Green
        };
        let m = xtouch::lcd_sysex(self.dev, color, upper, lower, false, false);
        self.send(&m);
    }

    fn show_freq(&mut self) {
        let m = xtouch::segment_sysex(self.dev, &xtouch::format_frequency(self.freq as u64));
        self.send(&m);
    }

    fn handle(&mut self, msg: MidiMessage) {
        let now_ms = self.start.elapsed().as_secs_f64() * 1000.0;
        match msg {
            MidiMessage::ControlChange {
                cc: xtouch::CC_JOG,
                value,
                ..
            } => {
                let ticks = self.jog.decode(value);
                let level = self.accel.update(ticks, now_ms);
                let range = StepRange {
                    min: self.step_hz,
                    max: Some(self.step_hz * 100.0),
                    snap: None,
                };
                let step_hz = range.step_at(level);
                self.freq = snap(self.freq + ticks as f64 * step_hz, range.grid()).max(0.0);
                self.show_freq();
                let rate = format!("{:5.1}/s", self.accel.rate());
                let step = format!("{step_hz} Hz");
                self.lcd(&step, &rate);
            }
            MidiMessage::ControlChange {
                cc: xtouch::CC_ENCODER,
                value,
                ..
            } => {
                // Relative mode sends 65/1, absolute mode the position.
                match value {
                    65 => self.ring = (self.ring + 4).min(127),
                    1 => self.ring = (self.ring - 4).max(0),
                    v => self.ring = v as i32,
                }
                self.step_hz = [1.0, 5.0, 10.0, 50.0, 100.0, 500.0, 1000.0]
                    [(self.ring as usize * 7 / 128).min(6)];
                self.cc(xtouch::CC_ENCODER, self.ring as u8);
                let s = format!("{} Hz", self.step_hz);
                self.lcd("STEP", &s);
            }
            MidiMessage::ControlChange {
                cc: xtouch::CC_FADER,
                value,
                ..
            } => {
                let amp = Curve::Log { range_db: 60.0 }.apply(value as f64 / 127.0);
                let text = if amp <= 0.0 {
                    "-inf dB".to_string()
                } else {
                    format!("{:.0} dB", 20.0 * amp.log10())
                };
                self.cc(xtouch::CC_METER, value);
                self.lcd("VOLUME", &text);
            }
            MidiMessage::ControlChange {
                cc: xtouch::CC_FOOTSWITCH,
                value,
                ..
            } => {
                self.ptt = value >= 64;
                let lower = if self.ptt { "TX" } else { "RX" };
                self.lcd("PTT", lower);
            }
            MidiMessage::ControlChange { cc, value, .. } if xtouch::BUTTON_CCS.contains(&cc) => {
                if value >= 64 {
                    let on = !self.leds[cc as usize];
                    self.leds[cc as usize] = on;
                    self.cc(cc, if on { xtouch::LED_ON } else { xtouch::LED_OFF });
                    let upper = format!("BTN {cc}");
                    self.lcd(&upper, if on { "ON" } else { "OFF" });
                }
            }
            MidiMessage::NoteOn {
                note: xtouch::NOTE_FADER_TOUCH,
                ..
            } => {
                self.touched = true;
                self.lcd("FADER", "touched");
            }
            MidiMessage::NoteOff {
                note: xtouch::NOTE_FADER_TOUCH,
                ..
            } => {
                self.touched = false;
                self.lcd("FADER", "release");
            }
            _ => {}
        }
    }
}

fn find_port<T: midir::MidiIO>(io: &T, pattern: &str) -> Option<T::Port> {
    let p = pattern.to_lowercase();
    io.ports().into_iter().find(|port| {
        io.port_name(port)
            .map(|n| n.to_lowercase().contains(&p))
            .unwrap_or(false)
    })
}

pub fn run(port: &str, device_id: u8) -> Result<()> {
    let input = MidiInput::new("shackhub-demo")?;
    let output = MidiOutput::new("shackhub-demo")?;
    let in_port =
        find_port(&input, port).ok_or_else(|| anyhow!("no MIDI input matching '{port}'"))?;
    let out_port =
        find_port(&output, port).ok_or_else(|| anyhow!("no MIDI output matching '{port}'"))?;
    let out = output
        .connect(&out_port, "shackhub-demo")
        .map_err(|e| anyhow!("cannot open output: {e}"))?;

    let demo = Arc::new(Mutex::new(Demo {
        out,
        dev: device_id,
        freq: 14_074_000.0,
        step_hz: 10.0,
        jog: RelativeDecoder::new(RelativeEncoding::IncDec { up: 65, down: 1 }),
        accel: Accelerator::new(AccelerationConfig::default()),
        leds: [false; 35],
        ring: 32,
        touched: false,
        ptt: false,
        start: Instant::now(),
    }));

    // Greeting: LED sweep, display, ring, meter.
    {
        let mut d = demo.lock().unwrap();
        d.lcd("Midi2", "CAT");
        d.show_freq();
        for cc in xtouch::BUTTON_CCS {
            d.cc(cc, xtouch::LED_ON);
            std::thread::sleep(Duration::from_millis(25));
            d.cc(cc, xtouch::LED_OFF);
        }
        d.cc(xtouch::CC_ENCODER, 32);
        d.cc(xtouch::CC_METER, 0);
    }

    let d2 = Arc::clone(&demo);
    let _conn = input
        .connect(
            &in_port,
            "shackhub-demo",
            move |_ts, bytes, _| {
                if let Some(m) = MidiMessage::parse(bytes) {
                    d2.lock().unwrap().handle(m);
                }
            },
            (),
        )
        .map_err(|e| anyhow!("cannot open input: {e}"))?;

    println!("Demo running: jog = tune, encoder = step size, fader = volume, buttons toggle LEDs, foot switch = PTT.");
    println!("Press Enter to stop.");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;

    let mut d = demo.lock().unwrap();
    for cc in xtouch::BUTTON_CCS {
        d.cc(cc, xtouch::LED_OFF);
    }
    d.cc(xtouch::CC_METER, 0);
    let blank = xtouch::lcd_sysex(device_id, LcdColor::Black, "", "", false, false);
    d.send(&blank);
    let seg = xtouch::segment_sysex(device_id, "");
    d.send(&seg);
    Ok(())
}
