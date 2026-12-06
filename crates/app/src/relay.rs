//! The relay: pairs two apps by a room number and forwards their (encrypted) messages.
//! It stores nothing and logs no addresses. `/new` opens a room and answers `{"room": n}`;
//! `/join/<n>` pairs with it once; both then get `{"paired": true}` and binary messages flow.

use overlap_core::session::MAX_FRAME;
use rand_core::{OsRng, RngCore};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{Request, Response};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{accept_hdr_with_config, Message};

const MAX_ROOMS: usize = 8000;
const MAX_CONNECTIONS: usize = 2 * MAX_ROOMS;
const UNPAIRED_FOR: Duration = Duration::from_secs(60 * 60);
const IDLE_FOR: Duration = Duration::from_secs(30 * 60);

enum ToPeer {
    Data(Vec<u8>),
    Paired(Sender<ToPeer>),
    Closed,
}

struct Room {
    creator: Sender<ToPeer>,
    paired: bool,
}

type Rooms = Arc<Mutex<HashMap<u32, Room>>>;

pub fn serve(listen: &str) -> std::io::Result<()> {
    let listener = TcpListener::bind(listen)?;
    eprintln!("overlap relay listening on {listen}. Put it behind HTTPS (wss://) before sharing it.");
    serve_on(listener)
}

pub fn serve_on(listener: TcpListener) -> std::io::Result<()> {
    let rooms: Rooms = Arc::default();
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let (rooms, active) = (rooms.clone(), active.clone());
        std::thread::spawn(move || {
            handle(stream, &rooms);
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

fn json(s: &str) -> Message {
    Message::Text(s.to_string().into())
}

fn handle(stream: TcpStream, rooms: &Rooms) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut path = String::new();
    let cfg = WebSocketConfig::default().max_message_size(Some(MAX_FRAME + 1024)).max_frame_size(Some(MAX_FRAME + 1024));
    let cb = |req: &Request, resp: Response| {
        path = req.uri().path().to_string();
        Ok(resp)
    };
    let Ok(mut ws) = accept_hdr_with_config(stream, cb, Some(cfg)) else { return };
    let (tx, rx) = channel();
    let mut peer: Option<Sender<ToPeer>> = None;
    let mut my_room: Option<u32> = None;

    if path == "/new" {
        let mut map = rooms.lock().unwrap();
        if map.len() >= MAX_ROOMS {
            drop(map);
            let _ = ws.send(json(r#"{"error":"busy"}"#));
            let _ = ws.close(None);
            return;
        }
        let room = loop {
            let r = 1000 + (OsRng.next_u32() % 9000);
            if !map.contains_key(&r) {
                break r;
            }
        };
        map.insert(room, Room { creator: tx.clone(), paired: false });
        drop(map);
        my_room = Some(room);
        if ws.send(json(&format!(r#"{{"room":{room}}}"#))).is_err() {
            rooms.lock().unwrap().remove(&room);
            return;
        }
    } else if let Some(n) = path.strip_prefix("/join/").and_then(|n| n.parse::<u32>().ok()) {
        let mut map = rooms.lock().unwrap();
        match map.get_mut(&n) {
            Some(room) if !room.paired => {
                room.paired = true;
                peer = Some(room.creator.clone());
                let _ = room.creator.send(ToPeer::Paired(tx.clone()));
                drop(map);
                if ws.send(json(r#"{"paired":true}"#)).is_err() {
                    return;
                }
            }
            _ => {
                drop(map);
                let _ = ws.send(json(r#"{"error":"no such room"}"#));
                let _ = ws.close(None);
                return;
            }
        }
    } else {
        let _ = ws.close(None);
        return;
    }

    // Short reads so this loop can also forward what the partner sends.
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(50)));
    let opened = Instant::now();
    let mut last = Instant::now();
    'outer: loop {
        match ws.read() {
            Ok(Message::Binary(b)) => {
                last = Instant::now();
                if let Some(p) = &peer {
                    if p.send(ToPeer::Data(b.to_vec())).is_err() {
                        break;
                    }
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
        loop {
            match rx.try_recv() {
                Ok(ToPeer::Data(b)) => {
                    last = Instant::now();
                    if ws.send(Message::Binary(b.into())).is_err() {
                        break 'outer;
                    }
                }
                Ok(ToPeer::Paired(p)) => {
                    peer = Some(p);
                    last = Instant::now();
                    if ws.send(json(r#"{"paired":true}"#)).is_err() {
                        break 'outer;
                    }
                }
                Ok(ToPeer::Closed) => break 'outer,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'outer,
            }
        }
        if last.elapsed() > IDLE_FOR || (peer.is_none() && opened.elapsed() > UNPAIRED_FOR) {
            break;
        }
    }
    if let Some(p) = peer {
        let _ = p.send(ToPeer::Closed);
    }
    if let Some(r) = my_room {
        rooms.lock().unwrap().remove(&r);
    }
    let _ = ws.close(None);
    let _ = ws.flush();
}
