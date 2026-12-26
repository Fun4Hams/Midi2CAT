// SPDX-License-Identifier: GPL-3.0-or-later
//! Fetches a receiver's signal over TCI for the spectrum on web panels.

use crate::hub::Hub;
use crate::live_stream::{self, Feed, TciReader, TciSource, Watching};
use shackhub_core::spectrum::{Analyzer, IqFrame, Row};
use std::sync::Arc;
use tokio::sync::broadcast;

pub type Streams = live_stream::Streams<TciSource, Arc<Row>>;

const NO_SIGNAL: &str =
    "The radio sends no signal data (IQ) over TCI. Is it switched on, and does its software support it?";
const NO_CENTER: &str = "The radio doesn't say where its signal data belongs (TCI: dds)";

pub fn watch(streams: &Streams, url: &str, receiver: u32, tuned: Tuned) -> Watching<Arc<Row>> {
    streams.watch((url.to_string(), receiver), 2, |feed| {
        tokio::spawn(live_stream::run_tci(feed, "iq", NO_SIGNAL, move || Iq {
            receiver,
            center: None,
            moved: None,
            analyzer: None,
            tuned: tuned.changes.subscribe(),
            keys: tuned.clone(),
            told: false,
        }));
    })
}

/// What the radio says on its control connection about this receiver. A
/// server like Thetis sends signal data ahead of messages, so on the
/// connection for the data they can be late or never come.
#[derive(Clone)]
pub struct Tuned {
    changes: broadcast::Sender<(String, f64)>,
    dds: String,
    vfo: String,
}

impl Tuned {
    pub fn new(hub: &Hub, endpoint: &str, receiver: u32) -> Self {
        let rx = format!("radio.{endpoint}.rx{}", receiver + 1);
        Tuned {
            changes: hub.tuned(),
            dds: format!("{rx}.dds"),
            vfo: format!("{rx}.vfo.a.freq"),
        }
    }
}

struct Iq {
    receiver: u32,
    center: Option<f64>,
    /// The receiver was tuned to this frequency and no `dds` came since;
    /// whether the radio was asked for it.
    moved: Option<(f64, bool)>,
    analyzer: Option<Analyzer>,
    tuned: broadcast::Receiver<(String, f64)>,
    keys: Tuned,
    /// The control connection has told something. What this one says may be
    /// older then, except for an answer.
    told: bool,
}

impl Iq {
    fn centered(&mut self, hz: f64) {
        self.center = Some(hz);
        self.moved = None;
    }

    fn moved(&mut self, vfo: f64) {
        self.moved = Some((vfo, self.moved.is_some_and(|m| m.1)));
    }

    fn listen(&mut self) {
        loop {
            match self.tuned.try_recv() {
                Ok((key, hz)) if key == self.keys.dds => {
                    self.told = true;
                    self.centered(hz);
                }
                Ok((key, hz)) if key == self.keys.vfo => {
                    self.told = true;
                    self.moved(hz);
                }
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    }
}

impl TciReader<Arc<Row>> for Iq {
    fn text(&mut self, name: &str, args: &str) {
        if name.eq_ignore_ascii_case("dds") {
            self.listen();
            let answer = self.moved.is_some_and(|m| m.1);
            if let Some(hz) = of_receiver(args, self.receiver).filter(|_| answer || !self.told) {
                self.centered(hz);
            }
        } else if name.eq_ignore_ascii_case("vfo") && !self.told {
            // `<receiver>,<channel>,<Hz>`; channel 0 is the one received.
            let vfo = args.split_once(',').and_then(|(rx, rest)| {
                let hz = of_receiver(rest, 0)?;
                (rx.trim().parse() == Ok(self.receiver)).then_some(hz)
            });
            if let Some(hz) = vfo {
                self.moved(hz);
            }
        }
    }

    // Without the message about a new center the picture would stay on the
    // old band.
    fn ask(&mut self) -> Option<String> {
        self.listen();
        let (vfo, asked) = self.moved?;
        if !asked {
            self.moved = Some((vfo, true));
            return Some(format!("dds:{};", self.receiver));
        }
        // No answer. What the receiver hears is always within its signal
        // data, so the old center is wrong if it is not.
        let half = self.analyzer.as_ref()?.rate() as f64 / 2.0;
        if self.center.is_none_or(|c| (vfo - c).abs() > half) {
            self.center = Some(vfo);
        }
        self.moved = None;
        None
    }

    fn frame(&mut self, frame: &[u8], feed: &Feed<TciSource, Arc<Row>>) -> bool {
        let Some(f) = IqFrame::parse(frame).filter(|f| f.receiver == self.receiver) else {
            return false;
        };
        self.listen();
        let Some(center) = self.center else {
            feed.say(NO_CENTER);
            return true;
        };
        if self.analyzer.as_ref().is_none_or(|a| a.rate() != f.rate) {
            self.analyzer = Some(Analyzer::new(f.rate));
        }
        let a = self.analyzer.as_mut().expect("just set");
        if let Some(row) = a.push(f.samples(), center) {
            feed.say("");
            feed.send(Arc::new(row));
        }
        true
    }
}

/// The frequency in `<receiver>,<Hz>`, if it is about this receiver.
fn of_receiver(args: &str, receiver: u32) -> Option<f64> {
    let (rx, hz) = args.split_once(',')?;
    let hz: f64 = hz.trim().parse().ok()?;
    (rx.trim().parse() == Ok(receiver) && hz.is_finite()).then_some(hz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_stream::tests::radio;
    use shackhub_core::state::Value;
    use std::time::Duration;
    use tokio::time::timeout;

    fn frame(receiver: u32, n: usize) -> Vec<u8> {
        let mut f = Vec::new();
        for w in [receiver, 48_000, 3, 0, 0, n as u32 * 2, 0, 2] {
            f.extend(w.to_le_bytes());
        }
        f.resize(64, 0);
        for _ in 0..n {
            f.extend(0.1f32.to_le_bytes());
            f.extend(0f32.to_le_bytes());
        }
        f
    }

    #[test]
    fn follows_a_change_of_band_without_a_new_center() {
        let hub = Hub::new();
        let mut iq = Iq {
            receiver: 0,
            center: None,
            moved: None,
            analyzer: Some(Analyzer::new(192_000)),
            tuned: hub.tuned().subscribe(),
            keys: Tuned::new(&hub, "sdr", 0),
            told: false,
        };
        iq.text("dds", "0,14100000");
        iq.text("vfo", "0,0,14074000");
        iq.text("dds", "0,14100000");
        assert_eq!(iq.ask(), None, "nothing is missing");

        // Another receiver, or the other VFO: not ours.
        iq.text("vfo", "1,0,7100000");
        iq.text("vfo", "0,1,7100000");
        assert_eq!(iq.ask(), None);

        // The radio answers.
        iq.text("VFO", "0,0,7100000");
        assert_eq!(iq.ask().as_deref(), Some("dds:0;"));
        iq.text("dds", "0,7120000");
        assert_eq!(iq.ask(), None);
        assert_eq!(iq.center, Some(7_120_000.0));

        // It doesn't, but the frequency is still in the picture.
        iq.text("vfo", "0,0,7050000");
        assert!(iq.ask().is_some());
        assert_eq!(iq.ask(), None);
        assert_eq!(iq.center, Some(7_120_000.0));

        // It doesn't, and the picture is of another band.
        iq.text("vfo", "0,0,3700000");
        assert!(iq.ask().is_some());
        assert_eq!(iq.ask(), None);
        assert_eq!(iq.center, Some(3_700_000.0));
        assert_eq!(iq.ask(), None);

        // The control connection is faster; this one lags behind.
        let tell = |key: &str, hz| hub.state(key, &Value::Number(hz));
        tell("radio.sdr.rx1.vfo.a.freq", 21_200_000.0);
        tell("radio.sdr.rx1.dds", 21_210_000.0);
        tell("radio.sdr.rx2.dds", 1_850_000.0);
        tell("radio.other.rx1.dds", 1_850_000.0);
        iq.text("vfo", "0,0,3700000");
        iq.text("dds", "0,3700000");
        assert_eq!(iq.ask(), None);
        assert_eq!(iq.center, Some(21_210_000.0));

        // A new frequency, and no center from either.
        tell("radio.sdr.rx1.vfo.a.freq", 28_400_000.0);
        assert!(iq.ask().is_some());
        assert_eq!(iq.ask(), None);
        assert_eq!(iq.center, Some(28_400_000.0));
    }

    #[tokio::test]
    async fn streams_only_while_someone_watches() {
        let hello = "dds:0,7000000;DDS:1,14100000;ready;";
        let (url, radio) = radio(hello, vec![frame(0, 1024), frame(1, 1024)]).await;
        let streams = Streams::default();
        let tuned = Tuned::new(&Hub::new(), "sdr", 1);
        let mut a = watch(&streams, &url, 1, tuned.clone());
        let mut b = watch(&streams, &url, 1, tuned);
        let row = timeout(Duration::from_secs(5), a.items.recv()).await;
        assert_eq!(row.unwrap().unwrap().center, 14_100_000.0);
        assert_eq!(*a.says.borrow(), "");
        drop(a);
        // The second one still gets rows.
        tokio::time::sleep(Duration::from_millis(700)).await;
        while b.items.try_recv().is_ok() {}
        assert!(timeout(Duration::from_secs(2), b.items.recv())
            .await
            .is_ok());
        drop(b);
        let heard = timeout(Duration::from_secs(3), radio)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(heard, ["iq_start:1;", "iq_stop:1;"]);
        assert!(streams.is_empty());
    }
}
