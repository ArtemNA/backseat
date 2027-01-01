//! Many rooms over one connection (`protocol::many`): each line is a `session` of its own, as if it
//! had come over its own connection.

use crate::{session, Open, Place, Server, JOIN_WITHIN, MAX_MSGS_PER_SEC};
use axum::extract::ws::{Message, WebSocket};
use futures_util::{sink, stream, SinkExt, StreamExt};
use protocol::many::{read, write, HELLO, MAX_LINES};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Messages of all lines together in one second; each has its own limit too.
const MAX_MSGS: u32 = 2 * MAX_MSGS_PER_SEC;
/// Messages read and not yet taken by the line they are for.
const WAITING: usize = 64;

/// Where what comes for each open line goes. A line is over once it is not here.
type Lines = Arc<Mutex<HashMap<u32, mpsc::Sender<Message>>>>;

pub(crate) async fn many(server: Arc<Server>, socket: WebSocket, place: Place) {
    let _open = Open::new(&server, |s| &s.connections);
    let cfg = server.cfg;
    let (mut sink, mut stream) = socket.split();
    // One at a time: what a slow client has not taken stays queued, and counted, in its line.
    let (out, mut rx) = mpsc::channel::<Message>(1);
    let writer = tokio::spawn(async move {
        if sink.send(Message::Text(HELLO.into())).await.is_err() {
            return;
        }
        let mut ping = tokio::time::interval(cfg.ping_interval);
        loop {
            let message = tokio::select! {
                m = rx.recv() => match m {
                    Some(m) => m,
                    None => break,
                },
                _ = ping.tick() => Message::Ping(Vec::new().into()),
            };
            if sink.send(message).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    });

    let lines = Lines::default();
    let mut next = 0u32;
    // Since when no line is open.
    let mut empty = Some(Instant::now());
    let (mut second, mut in_second) = (Instant::now(), 0u32);
    while let Ok(Some(Ok(frame))) = tokio::time::timeout(cfg.idle_timeout, stream.next()).await {
        if second.elapsed() >= Duration::from_secs(1) {
            (second, in_second) = (Instant::now(), 0);
        }
        in_second += 1;
        if in_second > MAX_MSGS {
            eprintln!("connection of many rooms: more than {MAX_MSGS} messages a second, cut off");
            break;
        }
        if lines.lock().unwrap().is_empty() {
            if empty.get_or_insert_with(Instant::now).elapsed() > JOIN_WITHIN {
                break;
            }
        } else {
            empty = None;
        }
        let text = match frame {
            Message::Text(t) => t,
            Message::Close(_) => break,
            Message::Binary(_) => continue,
            // The client is there: for every line, as each looks for it itself.
            alive => {
                for line in lines.lock().unwrap().values() {
                    let _ = line.try_send(alive.clone());
                }
                continue;
            }
        };
        let Some((n, message)) = read(&text) else { continue };
        let Some(message) = message else {
            lines.lock().unwrap().remove(&n);
            continue;
        };
        if n >= next {
            next = n.saturating_add(1);
            let full = lines.lock().unwrap().len() >= MAX_LINES || server.lines.load(Ordering::SeqCst) >= cfg.max_lines;
            let Some(place) = (!full).then(|| Place::new(&server, place.who, place.ours, true)).flatten() else {
                // Not waited for here: the writer may be held up by the client.
                let out = out.clone();
                tokio::spawn(async move { out.send(Message::Text(n.to_string().into())).await });
                continue;
            };
            open(&server, &lines, n, out.clone(), place);
        }
        // None: closed by us, and they do not know yet.
        let line = lines.lock().unwrap().get(&n).cloned();
        if let Some(line) = line {
            let _ = line.send(Message::Text(message.into())).await;
        }
    }
    // Every line ends as its connection would; a client that takes nothing more holds none of them up.
    lines.lock().unwrap().clear();
    drop(out);
    let abort = writer.abort_handle();
    if tokio::time::timeout(cfg.idle_timeout, writer).await.is_err() {
        abort.abort();
    }
}

fn open(server: &Arc<Server>, lines: &Lines, n: u32, out: mpsc::Sender<Message>, place: Place) {
    let (tx, rx) = mpsc::channel(WAITING);
    lines.lock().unwrap().insert(n, tx);
    let from = stream::unfold(rx, |mut rx: mpsc::Receiver<Message>| async move { rx.recv().await.map(|m| (Ok::<_, ()>(m), rx)) });
    let ended = lines.clone();
    let to = sink::unfold(out, move |out, message: Message| {
        let text = match message {
            Message::Text(t) => Some(write(n, &t)),
            Message::Close(_) => {
                // The session, if it still listens, hears that it is over.
                ended.lock().unwrap().remove(&n);
                Some(n.to_string())
            }
            // The connection has its own.
            _ => None,
        };
        async move {
            if let Some(text) = text {
                out.send(Message::Text(text.into())).await.map_err(|_| ())?;
            }
            Ok::<_, ()>(out)
        }
    });
    let (server, counted) = (server.clone(), Open::new(server, |s| &s.lines));
    tokio::spawn(async move {
        session(server, Box::pin(to), Box::pin(from), place).await;
        drop(counted);
    });
}
