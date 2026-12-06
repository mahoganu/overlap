//! Talking to the relay over a WebSocket. The relay only forwards; everything sent after
//! pairing is already encrypted by the session.
//!
//! Every read and write uses a short socket timeout and retries, checking `Cancel` and its own
//! deadline each time, so Cancel takes effect within a quarter of a second at any stage. (On
//! Windows, shutting a socket down from another thread doesn't wake a read that has a timeout.)

use crate::proto::{ws_config, Control, ROOMS};
use overlap_core::error::{Error, Result};
use overlap_core::session::Channel;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::handshake::HandshakeError;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// How long the partner may go quiet once paired (large files take minutes to prepare).
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long connecting and the relay's first answer may take.
const SETUP_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a waiting room stays open (the relay's own limit).
const ROOM_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const TICK: Duration = Duration::from_millis(250);

/// Set from the window's thread to stop a run.
#[derive(Default)]
pub struct Cancel(AtomicBool);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A socket whose timeouts read as "would block" on every platform (Windows says "timed out"),
/// which the WebSocket and TLS layers treat as "try again later" rather than a failure.
struct Tick(TcpStream);

fn tick(r: io::Result<usize>) -> io::Result<usize> {
    r.map_err(|e| if e.kind() == ErrorKind::TimedOut { ErrorKind::WouldBlock.into() } else { e })
}

impl Read for Tick {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        tick(self.0.read(buf))
    }
}

impl Write for Tick {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        tick(self.0.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub struct Link {
    ws: WebSocket<MaybeTlsStream<Tick>>,
    cancel: Arc<Cancel>,
}

fn unreachable() -> Error {
    Error::Network("Couldn't reach the relay. Check your internet connection and the relay address, then try again.".into())
}

fn lost() -> Error {
    Error::Network("The connection was lost. Check your internet connection and try again.".into())
}

fn left() -> Error {
    Error::Network("Your partner left or the connection dropped. Nothing more was shared.".into())
}

fn is_tick(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
}

/// Host and port from `ws://` or `wss://` URLs, including `[::1]:8787` and `user@host`.
fn host_port(url: &str) -> Result<(String, u16)> {
    let (secure, rest) = match url.split_once("://") {
        Some(("wss", r)) => (true, r),
        Some(("ws", r)) => (false, r),
        _ => return Err(Error::Usage("The relay address must start with wss:// (or ws:// on your own network).".into())),
    };
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let default = if secure { 443 } else { 80 };
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, after) = v6.split_once(']').ok_or_else(unreachable)?;
        (h, after.strip_prefix(':'))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    let port = match port {
        Some(p) => p.parse().map_err(|_| unreachable())?,
        None => default,
    };
    if host.is_empty() {
        return Err(unreachable());
    }
    Ok((host.to_string(), port))
}

fn connect(url: &str, cancel: &Arc<Cancel>) -> Result<Link> {
    let (host, port) = host_port(url)?;
    let deadline = Instant::now() + SETUP_TIMEOUT;
    let mut tcp = None;
    for addr in (host.as_str(), port).to_socket_addrs().map_err(|_| unreachable())? {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if let Ok(s) = TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
            tcp = Some(s);
            break;
        }
    }
    let tcp = tcp.ok_or_else(unreachable)?;
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(TICK));
    let _ = tcp.set_write_timeout(Some(TICK));
    let mut attempt = tungstenite::client_tls_with_config(url, Tick(tcp), Some(ws_config()), None);
    loop {
        match attempt {
            Ok((ws, _)) => return Ok(Link { ws, cancel: cancel.clone() }),
            Err(HandshakeError::Interrupted(mid)) => {
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                if Instant::now() > deadline {
                    return Err(unreachable());
                }
                attempt = mid.handshake();
            }
            Err(HandshakeError::Failure(_)) => return Err(unreachable()),
        }
    }
}

impl Link {
    /// Read the next message, retrying on timeouts until `wait` passes or the run is cancelled.
    fn read(&mut self, wait: Duration) -> Result<Message> {
        let deadline = Instant::now() + wait;
        loop {
            match self.ws.read() {
                Ok(m) => return Ok(m),
                Err(e) if is_tick(&e) => {
                    if self.cancel.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    if Instant::now() > deadline {
                        return Err(Error::Network("Your partner stopped responding. Nothing more was shared.".into()));
                    }
                }
                Err(_) => return Err(left()),
            }
        }
    }

    fn control(&mut self, wait: Duration) -> Result<Control> {
        loop {
            match self.read(wait)? {
                Message::Text(t) => return Control::parse(&t).ok_or_else(lost),
                Message::Close(_) => return Err(lost()),
                _ => {}
            }
        }
    }

    /// Wait until the partner has typed the code and joined.
    pub fn wait_paired(&mut self) -> Result<()> {
        match self.control(ROOM_TIMEOUT)? {
            Control::Paired => Ok(()),
            _ => Err(lost()),
        }
    }
}

/// Open a room. Returns the link and the room number for the code.
pub fn create(relay: &str, cancel: &Arc<Cancel>) -> Result<(Link, u32)> {
    let mut link = connect(&format!("{}/new", relay.trim().trim_end_matches('/')), cancel)?;
    match link.control(SETUP_TIMEOUT)? {
        Control::Room(r) if ROOMS.contains(&r) => Ok((link, r)),
        Control::Error(_) => Err(Error::Network("The relay is busy right now. Try again in a few minutes.".into())),
        _ => Err(lost()),
    }
}

/// Join the room a code names.
pub fn join(relay: &str, room: u32, cancel: &Arc<Cancel>) -> Result<Link> {
    let mut link = connect(&format!("{}/join/{room}", relay.trim().trim_end_matches('/')), cancel)?;
    match link.control(SETUP_TIMEOUT)? {
        Control::Paired => Ok(link),
        Control::Error(e) if e == "too many attempts" => {
            Err(Error::Usage("Too many codes were tried from your network. Wait a minute, then try again.".into()))
        }
        _ => Err(Error::Usage(
            "That code isn't active. Check it with your partner; if they closed Overlap, ask for a new code.".into(),
        )),
    }
}

/// Close politely: send a close frame and drain what's still arriving, for at most 2 seconds.
/// Dropping a socket that holds unread data makes Windows reset the connection, and the relay
/// can then lose our last message (for example "I decline") before forwarding it.
impl Drop for Link {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(2);
        let _ = self.ws.close(None);
        while Instant::now() < deadline {
            match self.ws.read() {
                Ok(_) => {}
                Err(e) if is_tick(&e) => {}
                Err(_) => break,
            }
        }
    }
}

impl Channel for Link {
    fn send(&mut self, data: &[u8]) -> Result<()> {
        let deadline = Instant::now() + EXCHANGE_TIMEOUT;
        let mut attempt = self.ws.send(Message::Binary(data.to_vec().into()));
        loop {
            match attempt {
                Ok(()) => return Ok(()),
                // The message is queued; keep flushing until the socket takes it.
                Err(e) if is_tick(&e) => {
                    if self.cancel.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    if Instant::now() > deadline {
                        return Err(left());
                    }
                    attempt = self.ws.flush();
                }
                Err(_) => return Err(left()),
            }
        }
    }

    fn recv(&mut self) -> Result<Vec<u8>> {
        loop {
            match self.read(EXCHANGE_TIMEOUT)? {
                Message::Binary(b) => return Ok(b.to_vec()),
                Message::Close(_) => return Err(left()),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_addresses() {
        assert_eq!(host_port("wss://relay.example.org").unwrap(), ("relay.example.org".into(), 443));
        assert_eq!(host_port("ws://192.168.0.222:8787/overlap").unwrap(), ("192.168.0.222".into(), 8787));
        assert_eq!(host_port("wss://[::1]").unwrap(), ("::1".into(), 443));
        assert_eq!(host_port("ws://[::1]:8787").unwrap(), ("::1".into(), 8787));
        assert_eq!(host_port("wss://user@host.example:9443").unwrap(), ("host.example".into(), 9443));
        assert!(host_port("http://x").is_err());
    }

    /// `cargo test -p overlap wss -- --ignored` (needs internet): a real TLS handshake. It must
    /// fail cleanly (an echo server isn't a relay), not panic for want of a crypto provider.
    #[test]
    #[ignore = "needs internet"]
    fn wss_connects_to_a_real_tls_server() {
        let r = create("wss://echo.websocket.org", &Arc::default());
        assert!(matches!(r, Err(Error::Network(_))), "{:?}", r.err());
    }

    #[test]
    fn tls_has_a_crypto_provider() {
        // Without one, building any TLS client config panics, so every wss:// connection would.
        let _ = rustls::ClientConfig::builder().with_root_certificates(rustls::RootCertStore::empty()).with_no_client_auth();
    }
}
