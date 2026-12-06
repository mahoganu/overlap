//! The relay: pairs two apps by a room number and forwards their (encrypted) messages.
//! It stores nothing and logs no addresses. `.../new` opens a room and answers `{"room": n}`;
//! `.../join/<n>` pairs with it once; both then get `"paired"` and binary messages flow.
//!
//! Limits: each direction buffers at most `QUEUE` frames (a slow reader pauses the sender, it
//! never grows memory), a client that stops reading is dropped after `WRITE_TIMEOUT`, and each
//! address may hold `PER_ADDRESS_ROOMS` open rooms and try `JOINS_PER_MINUTE` codes a minute.

use crate::proto::{ws_config, Control, ROOMS};
use overlap_core::util::random_bytes;
use std::collections::{HashMap, VecDeque};
use std::io::ErrorKind;
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{Request, Response};
use tungstenite::{accept_hdr_with_config, Message, WebSocket};

const MAX_ROOMS: usize = 20_000;
const MAX_CONNECTIONS: usize = 2 * MAX_ROOMS;
const PER_ADDRESS_ROOMS: usize = 20;
const JOINS_PER_MINUTE: usize = 30;
const QUEUE: usize = 8;
const UNPAIRED_FOR: Duration = Duration::from_secs(60 * 60);
const IDLE_FOR: Duration = Duration::from_secs(30 * 60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(120);

enum ToPeer {
    Data(Vec<u8>),
    Paired(SyncSender<ToPeer>),
}

struct Room {
    /// Taken by the joiner, so only the partner can reach the creator.
    creator: Option<SyncSender<ToPeer>>,
    address: IpAddr,
}

#[derive(Default)]
struct State {
    rooms: HashMap<u32, Room>,
    rooms_by_address: HashMap<IpAddr, usize>,
    joins: HashMap<IpAddr, VecDeque<Instant>>,
}

type Shared = Arc<Mutex<State>>;

pub fn serve(listen: &str) -> std::io::Result<()> {
    let listener = TcpListener::bind(listen)?;
    eprintln!("overlap relay listening on {listen}. Put it behind HTTPS (wss://) before sharing it.");
    serve_on(listener)
}

pub fn serve_on(listener: TcpListener) -> std::io::Result<()> {
    let state: Shared = Arc::default();
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let (state, active) = (state.clone(), active.clone());
        std::thread::spawn(move || {
            handle(stream, &state);
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

/// The client's address. Behind a tunnel or proxy on this machine, the address it forwards.
fn client_address(peer: Option<IpAddr>, forwarded: Option<String>) -> Option<IpAddr> {
    match (peer, forwarded) {
        (Some(p), Some(f)) if p.is_loopback() => f.split(',').next()?.trim().parse().ok().or(Some(p)),
        (p, _) => p,
    }
}

fn refuse(mut ws: WebSocket<TcpStream>, why: &str) {
    let _ = ws.send(Control::Error(why.into()).message());
    let _ = ws.close(None);
    let _ = ws.flush();
}

fn handle(stream: TcpStream, state: &Shared) {
    let peer_ip = stream.peer_addr().ok().map(|a| a.ip());
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let (mut path, mut forwarded) = (String::new(), None);
    let cb = |req: &Request, resp: Response| {
        path = req.uri().path().to_string();
        forwarded = ["cf-connecting-ip", "x-forwarded-for"]
            .iter()
            .find_map(|h| req.headers().get(*h).and_then(|v| v.to_str().ok()).map(String::from));
        Ok(resp)
    };
    let Ok(mut ws) = accept_hdr_with_config(stream, cb, Some(ws_config())) else { return };
    let Some(address) = client_address(peer_ip, forwarded) else { return };
    let (tx, rx) = sync_channel(QUEUE);
    let mut peer: Option<SyncSender<ToPeer>> = None;
    let mut my_room: Option<u32> = None;

    if path.ends_with("/new") {
        let mut s = state.lock().unwrap();
        if s.rooms.len() >= MAX_ROOMS || s.rooms_by_address.get(&address).copied().unwrap_or(0) >= PER_ADDRESS_ROOMS {
            drop(s);
            return refuse(ws, "busy");
        }
        let room = loop {
            let r = ROOMS.start + u32::from_le_bytes(random_bytes::<4>()) % (ROOMS.end - ROOMS.start);
            if !s.rooms.contains_key(&r) {
                break r;
            }
        };
        s.rooms.insert(room, Room { creator: Some(tx.clone()), address });
        *s.rooms_by_address.entry(address).or_default() += 1;
        drop(s);
        my_room = Some(room);
        if ws.send(Control::Room(room).message()).is_err() {
            close_room(state, room);
            return;
        }
    } else if let Some(n) = path.rsplit_once("/join/").and_then(|(_, n)| n.parse::<u32>().ok()) {
        let mut s = state.lock().unwrap();
        let now = Instant::now();
        let recent = s.joins.entry(address).or_default();
        recent.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        if recent.len() >= JOINS_PER_MINUTE {
            drop(s);
            return refuse(ws, "too many attempts");
        }
        recent.push_back(now);
        let creator = s.rooms.get_mut(&n).and_then(|r| r.creator.take());
        drop(s);
        let Some(creator) = creator else { return refuse(ws, "no such room") };
        if creator.try_send(ToPeer::Paired(tx.clone())).is_err() || ws.send(Control::Paired.message()).is_err() {
            return;
        }
        peer = Some(creator);
    } else {
        let _ = ws.close(None);
        return;
    }
    drop(tx);
    pump(&mut ws, peer, &rx);
    if let Some(r) = my_room {
        close_room(state, r);
    }
    let _ = ws.close(None);
    let _ = ws.flush();
}

fn close_room(state: &Shared, room: u32) {
    let mut s = state.lock().unwrap();
    if let Some(r) = s.rooms.remove(&room) {
        if let Some(n) = s.rooms_by_address.get_mut(&r.address) {
            *n -= 1;
            if *n == 0 {
                s.rooms_by_address.remove(&r.address);
            }
        }
    }
}

/// Forward until either side leaves. Reads are short so the same loop can also deliver what the
/// partner sends; a message the partner's queue can't take yet is held, and reading pauses.
fn pump(ws: &mut WebSocket<TcpStream>, mut peer: Option<SyncSender<ToPeer>>, rx: &Receiver<ToPeer>) {
    let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(50)));
    let opened = Instant::now();
    let mut last = Instant::now();
    let mut held: Option<Vec<u8>> = None;
    loop {
        if held.is_none() {
            match ws.read() {
                Ok(Message::Binary(b)) => {
                    last = Instant::now();
                    if peer.is_some() {
                        held = Some(b.to_vec());
                    }
                }
                Ok(Message::Close(_)) => return,
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
        }
        if let (Some(data), Some(p)) = (held.take(), &peer) {
            match p.try_send(ToPeer::Data(data)) {
                Ok(()) => {}
                Err(TrySendError::Full(ToPeer::Data(d))) => {
                    held = Some(d);
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return,
            }
        }
        loop {
            match rx.try_recv() {
                Ok(ToPeer::Data(b)) => {
                    last = Instant::now();
                    if ws.send(Message::Binary(b.into())).is_err() {
                        return;
                    }
                }
                Ok(ToPeer::Paired(p)) => {
                    peer = Some(p);
                    last = Instant::now();
                    if ws.send(Control::Paired.message()).is_err() {
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if last.elapsed() > IDLE_FOR || (peer.is_none() && opened.elapsed() > UNPAIRED_FOR) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_address_is_trusted_only_from_this_machine() {
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let remote: IpAddr = "203.0.113.9".parse().unwrap();
        let fwd = Some("198.51.100.7, 10.0.0.1".to_string());
        assert_eq!(client_address(Some(local), fwd.clone()), Some("198.51.100.7".parse().unwrap()));
        assert_eq!(client_address(Some(remote), fwd), Some(remote));
        assert_eq!(client_address(Some(local), None), Some(local));
    }
}
