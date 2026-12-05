//! The one transport: a mailbox of named messages. Backends (folder, SFTP, HTTP server, memory)
//! store opaque bytes under names and never see plaintext.
//!
//! Names: `hello-i` / `hello-a` (written fresh each run), then `<i|a>-<sid>-<n>`.

use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::error::{Error, Result};
use crate::util::hex;

pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;

#[allow(async_fn_in_trait)]
pub trait Store {
    async fn put(&self, name: &str, data: &[u8]) -> Result<()>;
    /// The message, or None if absent. A backend may hold the request open up to `wait_ms`.
    async fn get(&self, name: &str, wait_ms: u64) -> Result<Option<Vec<u8>>>;
    async fn del(&self, name: &str) -> Result<()>;
    async fn list(&self, prefix: &str) -> Result<Vec<String>>;
}

/// Opens the store for one mailbox id.
pub trait Backend {
    type Store: Store;
    fn open(&self, box_id: &str) -> Result<Self::Store>;
}

/// Timers, cancellation and progress, supplied by the runtime.
#[allow(async_fn_in_trait)]
pub trait Env {
    async fn sleep(&self, ms: u64);
    fn now_ms(&self) -> u64;
    fn aborted(&self) -> bool {
        false
    }
    fn status(&self, _s: &str) {}
}

/// The mailbox a secret meets in. A fresh secret each run gives a fresh mailbox each run.
pub fn mailbox_id(secret: &[u8; 32]) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("hmac key");
    m.update(b"overlap/1 mailbox");
    hex(&m.finalize().into_bytes()[..16])
}

pub fn valid_box_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn valid_name(s: &str) -> bool {
    if s == "hello-i" || s == "hello-a" {
        return true;
    }
    let p: Vec<&str> = s.split('-').collect();
    p.len() == 3
        && (p[0] == "i" || p[0] == "a")
        && p[1].len() == 16
        && p[1].bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        && (1..=9).contains(&p[2].len())
        && p[2].bytes().all(|b| b.is_ascii_digit())
}

/// Backoff from 200 ms to 2 s until a deadline, honoring cancellation.
pub struct Poller {
    end: u64,
    delay: u64,
}

impl Poller {
    pub fn new(env: &impl Env, timeout_ms: u64) -> Poller {
        Poller { end: env.now_ms().saturating_add(timeout_ms), delay: 200 }
    }

    /// How long a backend may hold one request open.
    pub fn hold(&self, env: &impl Env) -> u64 {
        self.end.saturating_sub(env.now_ms()).min(20_000)
    }

    pub async fn wait(&mut self, env: &impl Env, what: &str) -> Result<()> {
        if env.aborted() {
            return Err(Error::Aborted);
        }
        let now = env.now_ms();
        if now >= self.end {
            return Err(Error::Timeout(what.to_string()));
        }
        env.sleep(self.delay.min(self.end - now)).await;
        self.delay = (self.delay * 3 / 2).min(2000);
        if env.aborted() {
            return Err(Error::Aborted);
        }
        Ok(())
    }
}

/// In-memory backend for tests and same-process runs. Clones share the same mailboxes.
#[derive(Clone, Default)]
pub struct MemoryBackend(Rc<RefCell<Boxes>>);

type Boxes = BTreeMap<String, BTreeMap<String, Vec<u8>>>;

pub struct MemoryStore {
    all: MemoryBackend,
    id: String,
}

impl Backend for MemoryBackend {
    type Store = MemoryStore;
    fn open(&self, box_id: &str) -> Result<MemoryStore> {
        Ok(MemoryStore { all: self.clone(), id: box_id.to_string() })
    }
}

impl MemoryBackend {
    pub fn names(&self, box_id: &str) -> Vec<String> {
        self.0.borrow().get(box_id).map(|b| b.keys().cloned().collect()).unwrap_or_default()
    }
}

impl Store for MemoryStore {
    async fn put(&self, name: &str, data: &[u8]) -> Result<()> {
        if data.len() > MAX_MESSAGE_BYTES {
            return Err(Error::Io("message too large for the mailbox".into()));
        }
        self.all.0.borrow_mut().entry(self.id.clone()).or_default().insert(name.into(), data.to_vec());
        Ok(())
    }
    async fn get(&self, name: &str, _wait_ms: u64) -> Result<Option<Vec<u8>>> {
        Ok(self.all.0.borrow().get(&self.id).and_then(|b| b.get(name).cloned()))
    }
    async fn del(&self, name: &str) -> Result<()> {
        if let Some(b) = self.all.0.borrow_mut().get_mut(&self.id) {
            b.remove(name);
        }
        Ok(())
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        Ok(self.all.0.borrow().get(&self.id).map(|b| b.keys().filter(|k| k.starts_with(prefix)).cloned().collect())
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_ids() {
        assert!(valid_name("hello-i") && valid_name("a-0123456789abcdef-0") && valid_name("i-0123456789abcdef-123456789"));
        for bad in ["hello-x", "a-0123-1", "x-0123456789abcdef-1", "a-0123456789ABCDEF-1", "a-0123456789abcdef-", "../x"] {
            assert!(!valid_name(bad), "{bad}");
        }
        let id = mailbox_id(&[7; 32]);
        assert!(valid_box_id(&id));
        assert_ne!(id, mailbox_id(&[8; 32]));
    }
}
