//! Talking to the relay over a WebSocket. The relay only forwards; everything sent after
//! pairing is already encrypted by the session.

use overlap_core::error::{Error, Result};
use overlap_core::session::{Channel, MAX_FRAME};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::Duration;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

pub struct Link {
    ws: WebSocket<MaybeTlsStream<TcpStream>>,
}

/// Closes the connection from another thread, which unblocks any read.
pub struct Cancel(TcpStream);

impl Cancel {
    pub fn cancel(&self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

fn lost() -> Error {
    Error::Network("The connection was lost. Check your internet connection and start again.".into())
}

fn connect(url: &str) -> Result<(Link, Cancel)> {
    let unreachable = || Error::Network("Couldn't reach the relay. Check your internet connection and try again.".into());
    let (secure, rest) = match url.split_once("://") {
        Some(("wss", r)) => (true, r),
        Some(("ws", r)) => (false, r),
        _ => return Err(Error::Usage("The relay address must start with wss:// (or ws:// for testing).".into())),
    };
    let authority = rest.split('/').next().unwrap_or("");
    let addr = if authority.contains(':') { authority.to_string() } else { format!("{authority}:{}", if secure { 443 } else { 80 }) };
    let sock = addr.to_socket_addrs().map_err(|_| unreachable())?.next().ok_or_else(unreachable)?;
    let tcp = TcpStream::connect_timeout(&sock, Duration::from_secs(15)).map_err(|_| unreachable())?;
    let _ = tcp.set_nodelay(true);
    let cancel = Cancel(tcp.try_clone().map_err(|_| unreachable())?);
    let cfg = WebSocketConfig::default().max_message_size(Some(MAX_FRAME + 1024)).max_frame_size(Some(MAX_FRAME + 1024));
    let (ws, _) = tungstenite::client_tls_with_config(url, tcp, Some(cfg), None).map_err(|_| unreachable())?;
    Ok((Link { ws }, cancel))
}

impl Link {
    fn read_text(&mut self) -> Result<serde_json::Value> {
        loop {
            match self.ws.read().map_err(|_| lost())? {
                Message::Text(t) => return serde_json::from_str(&t).map_err(|_| lost()),
                Message::Close(_) => return Err(lost()),
                _ => {}
            }
        }
    }

    /// Wait until the partner has typed the code and joined.
    pub fn wait_paired(&mut self) -> Result<()> {
        match self.read_text()?.get("paired") {
            Some(serde_json::Value::Bool(true)) => Ok(()),
            _ => Err(lost()),
        }
    }
}

/// Open a room. Returns the link and the room number for the code.
pub fn create(relay: &str) -> Result<(Link, u32, Cancel)> {
    let (mut link, cancel) = connect(&format!("{}/new", relay.trim_end_matches('/')))?;
    let v = link.read_text()?;
    match v.get("room").and_then(|r| r.as_u64()) {
        Some(r) => Ok((link, r as u32, cancel)),
        None => Err(Error::Network("The relay is busy right now. Try again in a few minutes.".into())),
    }
}

/// Join the room a code names.
pub fn join(relay: &str, room: u32) -> Result<(Link, Cancel)> {
    let (mut link, cancel) = connect(&format!("{}/join/{room}", relay.trim_end_matches('/')))?;
    match link.read_text()?.get("paired") {
        Some(serde_json::Value::Bool(true)) => Ok((link, cancel)),
        _ => Err(Error::Usage(
            "That code isn't active. Check it with your partner; if they closed the app, ask them for a new code.".into(),
        )),
    }
}

/// Close politely: send a close frame and drain what's still arriving. Dropping a socket that
/// holds unread data makes Windows reset the connection, and the relay can then lose our last
/// message (for example "I decline") before forwarding it.
impl Drop for Link {
    fn drop(&mut self) {
        let timeout = Some(Duration::from_secs(2));
        let _ = match self.ws.get_ref() {
            MaybeTlsStream::Plain(s) => s.set_read_timeout(timeout),
            MaybeTlsStream::Rustls(s) => s.get_ref().set_read_timeout(timeout),
            _ => Ok(()),
        };
        if self.ws.close(None).is_ok() {
            while self.ws.read().is_ok() {}
        }
    }
}

impl Channel for Link {
    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.ws.send(Message::Binary(data.to_vec().into())).map_err(|_| lost())
    }

    fn recv(&mut self) -> Result<Vec<u8>> {
        loop {
            match self.ws.read() {
                Ok(Message::Binary(b)) => return Ok(b.to_vec()),
                Ok(Message::Close(_)) | Err(_) => {
                    return Err(Error::Network("Your partner left or the connection dropped. Nothing more was shared.".into()))
                }
                Ok(_) => {}
            }
        }
    }
}
