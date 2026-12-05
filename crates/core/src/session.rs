//! The authenticated, encrypted session over a mailbox.
//!
//! Handshake (Noise NNpsk-style, symmetric start): each side writes a hello holding a fresh
//! X25519 key; both derive keys from HKDF(dh || psk, transcript) and exchange key-confirmation
//! MACs before anything else. A side that holds a previous secret (after a cut run) also watches
//! that secret's mailbox and moves there if its partner is waiting there.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand_core::OsRng;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use x25519_dalek::{PublicKey, StaticSecret};

use crate::error::{protocol, Error, Result};
use crate::mailbox::{mailbox_id, Backend, Env, Poller, Store, MAX_MESSAGE_BYTES};
use crate::terms::Role;
use crate::util::{hex, padme, random_bytes};

pub const PROTOCOL: u32 = 1;
pub const MIN_PROTOCOL: u32 = 1;
const MAGIC: &[u8; 4] = b"OVL1";
const HELLO_LEN: usize = 4 + 4 + 4 + 8 + 32;
const CHUNK: usize = 4 * 1024 * 1024;
const MAX_TOTAL: usize = 1 << 30;

#[derive(Clone)]
pub struct Secrets {
    pub current: [u8; 32],
    pub previous: Option<[u8; 32]>,
}

pub struct ConnectOptions {
    pub role: Role,
    /// How long to wait for the partner to appear.
    pub timeout_ms: u64,
    /// How long to wait for any single message once connected.
    pub idle_ms: u64,
}

struct Hello {
    protocol: u32,
    min_protocol: u32,
    sid: String,
    public: [u8; 32],
}

fn encode_hello(sid: &[u8; 8], public: &PublicKey) -> Vec<u8> {
    [&MAGIC[..], &PROTOCOL.to_be_bytes(), &MIN_PROTOCOL.to_be_bytes(), sid, public.as_bytes()].concat()
}

fn decode_hello(b: &[u8]) -> Result<Hello> {
    if b.len() != HELLO_LEN || &b[..4] != MAGIC {
        return protocol("malformed hello");
    }
    Ok(Hello {
        protocol: u32::from_be_bytes(b[4..8].try_into().unwrap()),
        min_protocol: u32::from_be_bytes(b[8..12].try_into().unwrap()),
        sid: hex(&b[12..20]),
        public: b[20..52].try_into().unwrap(),
    })
}

fn tag(r: Role) -> &'static str {
    match r {
        Role::Inviter => "i",
        Role::Acceptor => "a",
    }
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().into()
}

fn nonce(n: u64) -> XNonce {
    let mut b = [0u8; 24];
    b[16..].copy_from_slice(&n.to_be_bytes());
    XNonce::from(b)
}

fn aad(dir: &str, n: u64, last: u8) -> Vec<u8> {
    [format!("overlap/1 frame {dir}").as_bytes(), &n.to_be_bytes(), &[last]].concat()
}

pub struct Session<S: Store> {
    store: S,
    me: &'static str,
    them: &'static str,
    sid: String,
    psid: String,
    out: XChaCha20Poly1305,
    inp: XChaCha20Poly1305,
    sent: u64,
    received: u64,
    idle_ms: u64,
    /// The secret both sides store after a completed run.
    pub next_secret: [u8; 32],
    /// True when the run met under the previous secret: it heals a cut run.
    pub used_previous: bool,
}

impl<S: Store> Session<S> {
    pub async fn send(&mut self, data: &[u8]) -> Result<()> {
        if data.len() > MAX_TOTAL {
            return protocol("message too large");
        }
        let mut padded = vec![0u8; padme(data.len() + 4)];
        padded[..4].copy_from_slice(&(data.len() as u32).to_be_bytes());
        padded[4..4 + data.len()].copy_from_slice(data);
        let chunks: Vec<&[u8]> = padded.chunks(CHUNK).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            let last = u8::from(i + 1 == chunks.len());
            self.sent += 1;
            let n = self.sent;
            let ct = self
                .out
                .encrypt(&nonce(n), Payload { msg: chunk, aad: &aad(self.me, n, last) })
                .map_err(|_| Error::Protocol("encryption failed".into()))?;
            let mut msg = Vec::with_capacity(ct.len() + 1);
            msg.push(last);
            msg.extend_from_slice(&ct);
            self.store.put(&format!("{}-{}-{n}", self.me, self.sid), &msg).await?;
        }
        Ok(())
    }

    pub async fn recv(&mut self, env: &impl Env) -> Result<Vec<u8>> {
        let mut all = Vec::new();
        loop {
            self.received += 1;
            let n = self.received;
            let name = format!("{}-{}-{n}", self.them, self.psid);
            let mut poller = Poller::new(env, self.idle_ms);
            let msg = loop {
                if let Some(m) = self.store.get(&name, poller.hold(env)).await? {
                    break m;
                }
                match self.store.get(&format!("hello-{}", self.them), 0).await? {
                    Some(h) if decode_hello(&h)?.sid == self.psid => {}
                    _ => return Err(Error::PartnerRestarted),
                }
                poller.wait(env, "your partner's next message").await?;
            };
            if msg.len() < 17 || msg.len() > MAX_MESSAGE_BYTES || msg[0] > 1 {
                return protocol("malformed frame");
            }
            let last = msg[0];
            let pt = self
                .inp
                .decrypt(&nonce(n), Payload { msg: &msg[1..], aad: &aad(self.them, n, last) })
                .map_err(|_| Error::Protocol("a message failed authentication".into()))?;
            all.extend_from_slice(&pt);
            if all.len() > MAX_TOTAL + 4 {
                return protocol("message too large");
            }
            if last == 1 {
                break;
            }
        }
        if all.len() < 4 {
            return protocol("bad padding");
        }
        let len = u32::from_be_bytes(all[..4].try_into().unwrap()) as usize;
        if len + 4 > all.len() {
            return protocol("bad padding");
        }
        all.truncate(len + 4);
        all.drain(..4);
        Ok(all)
    }

    pub async fn send_json<T: serde::Serialize>(&mut self, x: &T) -> Result<()> {
        self.send(&serde_json::to_vec(x).expect("serialize")).await
    }

    pub async fn recv_json<T: serde::de::DeserializeOwned>(&mut self, env: &impl Env) -> Result<T> {
        let b = self.recv(env).await?;
        serde_json::from_slice(&b).map_err(|_| Error::Protocol("your partner sent malformed data".into()))
    }

    /// Remove this side's messages except the last, which the partner may still be reading.
    /// The next run removes that one from its previous-secret mailbox.
    pub async fn close(self) -> Result<()> {
        let last = format!("{}-{}-{}", self.me, self.sid, self.sent);
        for n in self.store.list(&format!("{}-{}-", self.me, self.sid)).await? {
            if n != last {
                self.store.del(&n).await?;
            }
        }
        self.store.del(&format!("hello-{}", self.me)).await
    }
}

/// Meet the partner in the mailbox and complete the handshake.
pub async fn connect<B: Backend>(
    backend: &B,
    env: &impl Env,
    secrets: &Secrets,
    o: &ConnectOptions,
) -> Result<Session<B::Store>> {
    let me = tag(o.role);
    let them = tag(o.role.other());
    let sid_raw = random_bytes::<8>();
    let sid = hex(&sid_raw);
    let eph = StaticSecret::random_from_rng(OsRng);
    let hello = encode_hello(&sid_raw, &PublicKey::from(&eph));

    let mut cands = vec![(secrets.current, false)];
    if let Some(p) = secrets.previous {
        if p != secrets.current {
            cands.push((p, true));
        }
    }
    let mut boxes = Vec::new();
    for (secret, previous) in cands {
        let store = backend.open(&mailbox_id(&secret))?;
        for n in store.list(&format!("{me}-")).await? {
            store.del(&n).await?;
        }
        store.del(&format!("hello-{me}")).await?;
        boxes.push((secret, previous, store));
    }
    let mut at = 0;
    boxes[0].2.put(&format!("hello-{me}"), &hello).await?;
    env.status("waiting for your partner");

    let mut poller = Poller::new(env, o.timeout_ms);
    loop {
        let (k, ph_raw) = 'found: loop {
            for (k, b) in boxes.iter().enumerate() {
                let hold = if k == at { poller.hold(env) } else { 0 };
                if let Some(h) = b.2.get(&format!("hello-{them}"), hold).await? {
                    break 'found (k, h);
                }
            }
            poller.wait(env, "your partner").await?;
        };
        if k != at {
            boxes[at].2.del(&format!("hello-{me}")).await?;
            at = k;
            boxes[at].2.put(&format!("hello-{me}"), &hello).await?;
        }
        let ph = decode_hello(&ph_raw)?;
        if ph.protocol < MIN_PROTOCOL || PROTOCOL < ph.min_protocol {
            return Err(Error::Usage(format!(
                "your partner runs protocol {} (needs at least {}); this copy runs {PROTOCOL}. \
                 The older side must update.",
                ph.protocol, ph.min_protocol
            )));
        }
        let (secret, previous, store) = &boxes[at];
        let (hi, ha) = if me == "i" { (&hello, &ph_raw) } else { (&ph_raw, &hello) };
        let th: [u8; 32] = Sha256::new().chain_update(b"overlap/1 handshake").chain_update(hi).chain_update(ha)
            .finalize().into();
        let shared = eph.diffie_hellman(&PublicKey::from(ph.public));
        if !shared.was_contributory() {
            return protocol("your partner sent an invalid key");
        }
        let mut okm = [0u8; 128];
        Hkdf::<Sha256>::new(Some(&th), &[shared.as_bytes().as_slice(), secret].concat())
            .expand(b"overlap/1 keys", &mut okm)
            .expect("hkdf length");
        let kc = &okm[64..96];
        let role_byte = |r: &str| [if r == "i" { 1u8 } else { 2u8 }];
        let mine = hmac(kc, &[&role_byte(me), &th]);
        let theirs = hmac(kc, &[&role_byte(them), &th]);
        let psid_raw: Vec<u8> = (0..8).map(|i| u8::from_str_radix(&ph.sid[2 * i..2 * i + 2], 16).unwrap()).collect();
        store.put(&format!("{me}-{sid}-0"), &[psid_raw.as_slice(), &mine].concat()).await?;
        env.status("checking your partner's key");

        let mut confirm_poll = Poller::new(env, o.timeout_ms);
        let got: Option<Vec<u8>> = loop {
            if let Some(c) = store.get(&format!("{them}-{}-0", ph.sid), confirm_poll.hold(env)).await? {
                if c.len() == 40 && c[..8] == sid_raw {
                    break Some(c[8..].to_vec());
                }
            }
            match store.get(&format!("hello-{them}"), 0).await? {
                Some(h) if decode_hello(&h)?.sid == ph.sid => {}
                _ => break None,
            }
            confirm_poll.wait(env, "your partner's key confirmation").await?;
        };
        let Some(c) = got else {
            env.status("your partner restarted; meeting again");
            continue;
        };
        if !bool::from(c.ct_eq(&theirs)) {
            return Err(Error::WrongSecret);
        }
        let (k_out, k_in) = if me == "i" { (&okm[..32], &okm[32..64]) } else { (&okm[32..64], &okm[..32]) };
        env.status(if *previous { "connected (recovering an interrupted run)" } else { "connected" });
        let used_previous = *previous;
        let store = boxes.swap_remove(at).2;
        return Ok(Session {
            store,
            me,
            them,
            sid,
            psid: ph.sid,
            out: XChaCha20Poly1305::new_from_slice(k_out).expect("key"),
            inp: XChaCha20Poly1305::new_from_slice(k_in).expect("key"),
            sent: 0,
            received: 0,
            idle_ms: o.idle_ms,
            next_secret: okm[96..128].try_into().unwrap(),
            used_previous,
        });
    }
}
