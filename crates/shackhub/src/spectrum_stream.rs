// SPDX-License-Identifier: GPL-3.0-or-later
//! Fetches a receiver's signal over TCI for the spectrum on web panels.

use crate::live_stream::{self, Feed, TciReader, TciSource, Watching};
use shackhub_core::spectrum::{Analyzer, IqFrame, Row};
use std::sync::Arc;

pub type Streams = live_stream::Streams<TciSource, Arc<Row>>;

const NO_SIGNAL: &str =
    "The radio sends no signal data (IQ) over TCI. Is it switched on, and does its software support it?";
const NO_CENTER: &str = "The radio doesn't say where its signal data belongs (TCI: dds)";

pub fn watch(streams: &Streams, url: &str, receiver: u32) -> Watching<Arc<Row>> {
    streams.watch((url.to_string(), receiver), 2, |feed| {
        tokio::spawn(live_stream::run_tci(feed, "iq", NO_SIGNAL, move || Iq {
            receiver,
            center: None,
            analyzer: None,
        }));
    })
}

struct Iq {
    receiver: u32,
    center: Option<f64>,
    analyzer: Option<Analyzer>,
}

impl TciReader<Arc<Row>> for Iq {
    fn text(&mut self, name: &str, args: &str) {
        if name.eq_ignore_ascii_case("dds") {
            self.center = dds(args, self.receiver).or(self.center);
        }
    }

    fn frame(&mut self, frame: &[u8], feed: &Feed<TciSource, Arc<Row>>) -> bool {
        let Some(f) = IqFrame::parse(frame).filter(|f| f.receiver == self.receiver) else {
            return false;
        };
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

/// `<receiver>,<Hz>` of a `dds` message, if it is about this receiver.
fn dds(args: &str, receiver: u32) -> Option<f64> {
    let (rx, hz) = args.split_once(',')?;
    let hz: f64 = hz.trim().parse().ok()?;
    (rx.trim().parse() == Ok(receiver) && hz.is_finite()).then_some(hz)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live_stream::tests::radio;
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

    #[tokio::test]
    async fn streams_only_while_someone_watches() {
        let hello = "dds:0,7000000;DDS:1,14100000;ready;";
        let (url, radio) = radio(hello, vec![frame(0, 1024), frame(1, 1024)]).await;
        let streams = Streams::default();
        let mut a = watch(&streams, &url, 1);
        let mut b = watch(&streams, &url, 1);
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
