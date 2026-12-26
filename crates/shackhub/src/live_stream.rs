// SPDX-License-Identifier: GPL-3.0-or-later
//! Data that runs only while a web page uses it, like a radio's spectrum or
//! sound. All pages that want the same share one source.

use futures_util::{SinkExt, StreamExt};
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::time::{timeout, Instant};
use tokio_tungstenite::tungstenite::Message;

/// A line for the user. Empty while everything is fine.
pub type Says = Cow<'static, str>;

pub const CONNECTING: &str = "Waiting for the radio's signal";
const NO_CONNECTION: &str = "Can't connect to the radio's TCI server";

/// The sources that run now.
pub struct Streams<S, T>(Arc<Mutex<HashMap<S, Stream<T>>>>);

struct Stream<T> {
    items: broadcast::Sender<T>,
    says: watch::Receiver<Says>,
}

pub struct Watching<T> {
    /// Slow readers miss items instead of falling behind.
    pub items: broadcast::Receiver<T>,
    /// Why there is nothing; empty while it comes.
    pub says: watch::Receiver<Says>,
}

/// The end a source writes to.
pub struct Feed<S, T> {
    streams: Streams<S, T>,
    source: S,
    items: broadcast::Sender<T>,
    says: watch::Sender<Says>,
}

impl<S, T> Clone for Streams<S, T> {
    fn clone(&self) -> Self {
        Streams(self.0.clone())
    }
}

impl<S, T> Default for Streams<S, T> {
    fn default() -> Self {
        Streams(Arc::default())
    }
}

impl<S: Clone + Eq + Hash, T: Clone> Streams<S, T> {
    /// Join the source, or `start` it. It keeps up to `backlog` items for a
    /// page that is a little late.
    pub fn watch(&self, source: S, backlog: usize, start: impl FnOnce(Feed<S, T>)) -> Watching<T> {
        let mut all = self.0.lock().unwrap();
        let s = all.entry(source.clone()).or_insert_with(|| {
            let (items, _) = broadcast::channel(backlog);
            let (says_tx, says) = watch::channel(CONNECTING.into());
            start(Feed {
                streams: self.clone(),
                source,
                items: items.clone(),
                says: says_tx,
            });
            Stream { items, says }
        });
        Watching {
            items: s.items.subscribe(),
            says: s.says.clone(),
        }
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }
}

impl<S: Clone + Eq + Hash, T: Clone> Feed<S, T> {
    pub fn send(&self, item: T) {
        let _ = self.items.send(item);
    }

    pub fn say(&self, s: impl Into<Says>) {
        let s = s.into();
        self.says.send_if_modified(|now| {
            let new = *now != s;
            *now = s;
            new
        });
    }

    /// Whether nobody watches any more. The source is forgotten then and
    /// has to end.
    pub fn unwatched(&self) -> bool {
        let mut all = self.streams.0.lock().unwrap();
        let idle = all
            .get(&self.source)
            .is_none_or(|s| s.items.receiver_count() == 0);
        if idle {
            all.remove(&self.source);
        }
        idle
    }
}

/// The address of a TCI server and the receiver, from 0.
pub type TciSource = (String, u32);

/// What makes items from the messages of one TCI connection.
pub trait TciReader<T>: Send {
    /// A text command.
    fn text(&mut self, _name: &str, _args: &str) {}
    /// Called twice a second: a command to send, if something is missing.
    fn ask(&mut self) -> Option<String> {
        None
    }
    /// A binary frame. False: it is not one of ours.
    fn frame(&mut self, frame: &[u8], feed: &Feed<TciSource, T>) -> bool;
}

/// Fetch a stream over TCI (`iq` or `audio`) on a connection of its own, so
/// that it never holds up the radio's controls. `silent` is said when nothing
/// comes.
pub async fn run_tci<T, R>(
    feed: Feed<TciSource, T>,
    stream: &'static str,
    silent: &'static str,
    reader: impl Fn() -> R,
) where
    T: Clone,
    R: TciReader<T>,
{
    let (url, receiver) = feed.source.clone();
    let start = format!("{stream}_start:{receiver};");
    while !feed.unwatched() {
        let connect = tokio_tungstenite::connect_async(url.as_str());
        let Ok(Ok((ws, _))) = timeout(Duration::from_secs(5), connect).await else {
            feed.say(NO_CONNECTION);
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        let (mut tx, mut rx) = ws.split();
        let mut asked: Option<Instant> = None;
        let mut heard = Instant::now();
        let mut reader = reader();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                msg = rx.next() => match msg {
                    Some(Ok(Message::Text(t))) => {
                        for c in t.split(';') {
                            let (name, args) = c.trim().split_once(':').unwrap_or((c.trim(), ""));
                            reader.text(name, args);
                            if name.eq_ignore_ascii_case("ready") && asked.is_none() {
                                asked = Some(Instant::now());
                                if tx.send(Message::text(start.clone())).await.is_err() { break; }
                            }
                        }
                    }
                    Some(Ok(Message::Binary(b))) => {
                        if reader.frame(&b, &feed) {
                            heard = Instant::now();
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    Some(Ok(_)) => {}
                },
                _ = tick.tick() => {
                    if feed.unwatched() {
                        let _ = tx.send(Message::text(format!("{stream}_stop:{receiver};"))).await;
                        let _ = tx.close().await;
                        // Read on until the radio has closed too. Leaving with
                        // unread data resets the connection, and the stop
                        // could get lost (seen on Windows).
                        let end = async { while let Some(Ok(_)) = rx.next().await {} };
                        let _ = timeout(Duration::from_secs(1), end).await;
                        return;
                    }
                    if let Some(q) = reader.ask() {
                        if tx.send(Message::text(q)).await.is_err() { break; }
                    }
                    let quiet = heard.elapsed() > Duration::from_secs(4);
                    if quiet {
                        feed.say(silent);
                    }
                    // Again once in a while: the radio may have been off.
                    // Some servers never say that they are ready.
                    let due = match asked {
                        None => heard.elapsed() > Duration::from_secs(2),
                        Some(at) => quiet && at.elapsed() > Duration::from_secs(5),
                    };
                    if due {
                        asked = Some(Instant::now());
                        if tx.send(Message::text(start.clone())).await.is_err() { break; }
                    }
                }
            }
        }
        feed.say(NO_CONNECTION);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A TCI server for one client: says hello, streams `frames` once it is
    /// asked for something and returns what it was asked.
    pub async fn radio(
        hello: &'static str,
        frames: Vec<Vec<u8>>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let radio = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            ws.send(Message::text(hello)).await.unwrap();
            let mut heard = Vec::new();
            loop {
                match timeout(Duration::from_millis(20), ws.next()).await {
                    Err(_) if heard.is_empty() => {}
                    Err(_) => {
                        for f in &frames {
                            let _ = ws.send(Message::binary(f.clone())).await;
                        }
                    }
                    Ok(Some(Ok(Message::Text(t)))) => heard.push(t.to_string()),
                    Ok(_) => return heard,
                }
            }
        });
        (url, radio)
    }
}
