//! The encrypted session. SPAKE2 over the short code gives both sides the same key only if they
//! typed the same code; key confirmation proves it before anything else is sent. Then every
//! message is XChaCha20-Poly1305 with a counter nonce, padded with Padmé.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::sync::mpsc::{channel, Receiver, Sender};
use subtle::ConstantTimeEq;

use crate::error::{partner, Error, Result};
use crate::util::padme;

/// One relay message is at most this large; longer messages are split.
pub const MAX_FRAME: usize = 8 * 1024 * 1024;
const CHUNK: usize = 4 * 1024 * 1024;
const MAX_MESSAGE: usize = 1 << 30;

/// Ordered, reliable delivery of opaque messages between the two apps.
pub trait Channel {
    fn send(&mut self, data: &[u8]) -> Result<()>;
    fn recv(&mut self) -> Result<Vec<u8>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Got the code and read it out.
    Start,
    /// Typed the code in.
    Join,
}

impl Role {
    fn tag(self) -> &'static str {
        match self {
            Role::Start => "start",
            Role::Join => "join",
        }
    }
}

pub struct Secure<C: Channel> {
    ch: C,
    role: Role,
    out: XChaCha20Poly1305,
    inp: XChaCha20Poly1305,
    sent: u64,
    received: u64,
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

/// Run SPAKE2 over `code` and confirm both sides derived the same key.
pub fn handshake<C: Channel>(mut ch: C, role: Role, code: &str) -> Result<Secure<C>> {
    let (a, b) = (Identity::new(b"overlap/1 start"), Identity::new(b"overlap/1 join"));
    let pw = Password::new(code.as_bytes());
    let (state, mine) = match role {
        Role::Start => Spake2::<Ed25519Group>::start_a(&pw, &a, &b),
        Role::Join => Spake2::<Ed25519Group>::start_b(&pw, &a, &b),
    };
    ch.send(&mine)?;
    let theirs = ch.recv()?;
    if theirs.len() != mine.len() {
        return partner("the handshake message was malformed");
    }
    let key = state.finish(&theirs).map_err(|_| Error::WrongCode)?;
    let (ma, mb) = if role == Role::Start { (&mine, &theirs) } else { (&theirs, &mine) };
    let th: [u8; 32] = Sha256::new().chain_update(b"overlap/1 transcript").chain_update(ma).chain_update(mb).finalize().into();
    let mut okm = [0u8; 96];
    Hkdf::<Sha256>::new(Some(&th), &key).expand(b"overlap/1 keys", &mut okm).expect("hkdf length");
    let (k_sj, k_js, kc) = (&okm[..32], &okm[32..64], &okm[64..]);
    let other = if role == Role::Start { Role::Join } else { Role::Start };
    ch.send(&hmac(kc, &[role.tag().as_bytes(), &th]))?;
    let confirm = ch.recv()?;
    if !bool::from(confirm.as_slice().ct_eq(&hmac(kc, &[other.tag().as_bytes(), &th]))) {
        return Err(Error::WrongCode);
    }
    let (k_out, k_in) = if role == Role::Start { (k_sj, k_js) } else { (k_js, k_sj) };
    Ok(Secure {
        ch,
        role,
        out: XChaCha20Poly1305::new_from_slice(k_out).expect("key"),
        inp: XChaCha20Poly1305::new_from_slice(k_in).expect("key"),
        sent: 0,
        received: 0,
    })
}

fn nonce(n: u64) -> XNonce {
    let mut b = [0u8; 24];
    b[16..].copy_from_slice(&n.to_be_bytes());
    XNonce::from(b)
}

fn aad(dir: &str, n: u64, last: u8) -> Vec<u8> {
    [format!("overlap/1 frame {dir}").as_bytes(), &n.to_be_bytes(), &[last]].concat()
}

impl<C: Channel> Secure<C> {
    pub fn role(&self) -> Role {
        self.role
    }

    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        if data.len() > MAX_MESSAGE {
            return Err(Error::Usage("The file is too large to send.".into()));
        }
        let mut padded = vec![0u8; padme(data.len() + 4)];
        padded[..4].copy_from_slice(&(data.len() as u32).to_be_bytes());
        padded[4..4 + data.len()].copy_from_slice(data);
        let chunks: Vec<&[u8]> = padded.chunks(CHUNK).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            let last = u8::from(i + 1 == chunks.len());
            self.sent += 1;
            let ct = self
                .out
                .encrypt(&nonce(self.sent), Payload { msg: chunk, aad: &aad(self.role.tag(), self.sent, last) })
                .expect("encrypt");
            self.ch.send(&[&[last][..], &ct].concat())?;
        }
        Ok(())
    }

    pub fn recv(&mut self) -> Result<Vec<u8>> {
        let other = if self.role == Role::Start { Role::Join } else { Role::Start };
        let mut all = Vec::new();
        loop {
            let msg = self.ch.recv()?;
            if msg.len() < 17 || msg.len() > MAX_FRAME || msg[0] > 1 {
                return partner("a message was malformed");
            }
            self.received += 1;
            let pt = self
                .inp
                .decrypt(&nonce(self.received), Payload { msg: &msg[1..], aad: &aad(other.tag(), self.received, msg[0]) })
                .map_err(|_| Error::Partner("a message was altered on the way".into()))?;
            all.extend_from_slice(&pt);
            if all.len() > MAX_MESSAGE + 4 {
                return partner("a message was too large");
            }
            if msg[0] == 1 {
                break;
            }
        }
        let len = all.get(..4).map(|b| u32::from_be_bytes(b.try_into().unwrap()) as usize);
        match len {
            Some(len) if len + 4 <= all.len() => {
                all.truncate(len + 4);
                all.drain(..4);
                Ok(all)
            }
            _ => partner("a message had bad padding"),
        }
    }

    pub fn send_json<T: serde::Serialize>(&mut self, x: &T) -> Result<()> {
        self.send(&serde_json::to_vec(x).expect("serialize"))
    }

    pub fn recv_json<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        serde_json::from_slice(&self.recv()?).map_err(|_| Error::Partner("your partner sent something unexpected".into()))
    }
}

/// Two connected in-memory channels, for tests.
pub struct MemChannel {
    tx: Sender<Vec<u8>>,
    rx: Receiver<Vec<u8>>,
}

pub fn mem_pair() -> (MemChannel, MemChannel) {
    let (t1, r1) = channel();
    let (t2, r2) = channel();
    (MemChannel { tx: t1, rx: r2 }, MemChannel { tx: t2, rx: r1 })
}

impl Channel for MemChannel {
    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.tx.send(data.to_vec()).map_err(|_| Error::Network("Your partner disconnected.".into()))
    }
    fn recv(&mut self) -> Result<Vec<u8>> {
        self.rx.recv().map_err(|_| Error::Network("Your partner disconnected.".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(code_a: &str, code_b: &str) -> (Result<Secure<MemChannel>>, Result<Secure<MemChannel>>) {
        let (a, b) = mem_pair();
        let (ca, cb) = (code_a.to_string(), code_b.to_string());
        let t = std::thread::spawn(move || handshake(b, Role::Join, &cb));
        (handshake(a, Role::Start, &ca), t.join().unwrap())
    }

    #[test]
    fn same_code_talks_and_pads() {
        let (a, b) = pair("12-acid-acorn", "12-acid-acorn");
        let (mut a, mut b) = (a.unwrap(), b.unwrap());
        let big = vec![7u8; CHUNK * 2 + 5];
        a.send(b"hello").unwrap();
        a.send(&big).unwrap();
        assert_eq!(b.recv().unwrap(), b"hello");
        assert_eq!(b.recv().unwrap(), big);
        b.send(b"back").unwrap();
        assert_eq!(a.recv().unwrap(), b"back");
    }

    #[test]
    fn different_code_is_refused_on_both_sides() {
        let (a, b) = pair("12-acid-acorn", "12-acid-acre");
        assert_eq!(a.err(), Some(Error::WrongCode));
        assert_eq!(b.err(), Some(Error::WrongCode));
    }

    #[test]
    fn altered_frames_are_refused() {
        struct Flip(MemChannel);
        impl Channel for Flip {
            fn send(&mut self, d: &[u8]) -> Result<()> {
                self.0.send(d)
            }
            fn recv(&mut self) -> Result<Vec<u8>> {
                let mut m = self.0.recv()?;
                if m.len() > 40 {
                    let n = m.len() - 1;
                    m[n] ^= 1;
                }
                Ok(m)
            }
        }
        let (a, b) = mem_pair();
        let t = std::thread::spawn(move || handshake(Flip(b), Role::Join, "1-acid-acorn").map(|mut s| s.recv()));
        let mut a = handshake(a, Role::Start, "1-acid-acorn").unwrap();
        a.send(&[1u8; 100]).unwrap();
        assert!(matches!(t.join().unwrap().unwrap(), Err(Error::Partner(_))));
    }
}
