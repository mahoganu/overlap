//! The mailbox server: stores opaque, already-encrypted messages under unguessable mailbox ids
//! and hands them back. It never sees plaintext or secrets.
//!
//! Routes: PUT / GET / DELETE /v1/<box>/<name>  (GET takes ?wait=<seconds> to long-poll),
//!         GET /v1/<box>/?prefix=<p> lists names.
//! It logs counts only: no client addresses, no mailbox ids.

use overlap_core::mailbox::{valid_box_id, valid_name, MAX_MESSAGE_BYTES};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tiny_http::{Header, Method, Request, Response, Server};

pub struct ServerOptions {
    pub listen: String,
    pub data: PathBuf,
    pub max_total_bytes: u64,
    pub ttl: Duration,
    pub max_threads: usize,
}

struct State {
    data: PathBuf,
    usage: Mutex<HashMap<String, u64>>,
    changed: Condvar,
    total: Mutex<u64>,
    opts_max: u64,
    active: AtomicUsize,
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("header")
}

fn respond(req: Request, status: u16, body: Vec<u8>, kind: &str) {
    let mut r = Response::from_data(body).with_status_code(status);
    for (k, v) in [
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Methods", "GET, PUT, DELETE, OPTIONS"),
        ("Access-Control-Allow-Headers", "Content-Type"),
        ("Access-Control-Allow-Private-Network", "true"),
        ("Access-Control-Max-Age", "600"),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Content-Type", kind),
    ] {
        r.add_header(header(k, v));
    }
    let _ = req.respond(r);
}

fn text(req: Request, status: u16, msg: &str) {
    respond(req, status, msg.as_bytes().to_vec(), "text/plain; charset=utf-8");
}

pub fn serve(o: ServerOptions) -> Result<(), String> {
    fs::create_dir_all(&o.data).map_err(|e| format!("cannot create {}: {e}", o.data.display()))?;
    let server = Server::http(&o.listen).map_err(|e| format!("cannot listen on {}: {e}", o.listen))?;
    let total = dir_size(&o.data);
    let state = Arc::new(State {
        data: o.data.clone(),
        usage: Mutex::new(HashMap::new()),
        changed: Condvar::new(),
        total: Mutex::new(total),
        opts_max: o.max_total_bytes,
        active: AtomicUsize::new(0),
    });
    eprintln!("overlap mailbox server on http://{} (data in {})", o.listen, o.data.display());
    {
        let s = state.clone();
        let ttl = o.ttl;
        std::thread::spawn(move || loop {
            sweep(&s, ttl);
            std::thread::sleep(Duration::from_secs(600));
        });
    }
    for req in server.incoming_requests() {
        if state.active.load(Ordering::SeqCst) >= o.max_threads {
            text(req, 503, "busy; retry shortly");
            continue;
        }
        state.active.fetch_add(1, Ordering::SeqCst);
        let s = state.clone();
        std::thread::spawn(move || {
            handle(&s, req);
            s.active.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

fn dir_size(p: &Path) -> u64 {
    walk(p).iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()
}

fn walk(p: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
    }
    out
}

fn sweep(s: &State, ttl: Duration) {
    let mut removed = 0;
    for f in walk(&s.data) {
        let old = f.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
        if old.is_some_and(|age| age > ttl) {
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(&f).is_ok() {
                let mut t = s.total.lock().unwrap();
                *t = t.saturating_sub(len);
                removed += 1;
            }
        }
    }
    if let Ok(rd) = fs::read_dir(&s.data) {
        for d in rd.flatten() {
            let _ = fs::remove_dir(d.path());
        }
    }
    if removed > 0 {
        eprintln!("swept {removed} expired messages");
    }
}

fn handle(s: &State, mut req: Request) {
    if *req.method() == Method::Options {
        return respond(req, 204, vec![], "text/plain");
    }
    let url = req.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let param = |k: &str| {
        query.split('&').find_map(|kv| kv.strip_prefix(&format!("{k}=")).map(String::from))
    };
    match parts.as_slice() {
        ["v1", b, ""] if valid_box_id(b) && *req.method() == Method::Get => {
            let prefix = param("prefix").unwrap_or_default();
            let names: Vec<String> = fs::read_dir(s.data.join(b))
                .map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect())
                .unwrap_or_default();
            let names: Vec<String> = names.into_iter().filter(|n| valid_name(n) && n.starts_with(&prefix)).collect();
            respond(req, 200, serde_json::to_vec(&names).unwrap(), "application/json");
        }
        ["v1", b, n] if valid_box_id(b) && valid_name(n) => {
            let file = s.data.join(b).join(n);
            match req.method().clone() {
                Method::Put => {
                    let mut body = Vec::new();
                    let limit = MAX_MESSAGE_BYTES as u64 + 1;
                    if req.as_reader().take(limit).read_to_end(&mut body).is_err() {
                        return text(req, 400, "bad body");
                    }
                    if body.len() > MAX_MESSAGE_BYTES {
                        return text(req, 413, "message too large");
                    }
                    let old = file.metadata().map(|m| m.len()).unwrap_or(0);
                    {
                        let mut t = s.total.lock().unwrap();
                        if *t - old.min(*t) + body.len() as u64 > s.opts_max {
                            drop(t);
                            return text(req, 507, "the mailbox server is full; retry later");
                        }
                        *t = *t - old.min(*t) + body.len() as u64;
                    }
                    let _ = fs::create_dir_all(s.data.join(b));
                    let tmp = s.data.join(b).join(format!(".{n}.tmp"));
                    if fs::write(&tmp, &body).and_then(|_| fs::rename(&tmp, &file)).is_err() {
                        return text(req, 500, "cannot store the message");
                    }
                    let _g = s.usage.lock().unwrap();
                    s.changed.notify_all();
                    respond(req, 204, vec![], "text/plain");
                }
                Method::Get => {
                    let wait = param("wait").and_then(|w| w.parse::<u64>().ok()).unwrap_or(0).min(25);
                    let deadline = Instant::now() + Duration::from_secs(wait);
                    loop {
                        if let Ok(b) = fs::read(&file) {
                            return respond(req, 200, b, "application/octet-stream");
                        }
                        let now = Instant::now();
                        if now >= deadline {
                            return text(req, 404, "");
                        }
                        let g = s.usage.lock().unwrap();
                        let _ = s.changed.wait_timeout(g, deadline - now).unwrap();
                    }
                }
                Method::Delete => {
                    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
                    match fs::remove_file(&file) {
                        Ok(()) => {
                            let mut t = s.total.lock().unwrap();
                            *t = t.saturating_sub(len);
                            drop(t);
                            let _ = fs::remove_dir(s.data.join(b));
                            respond(req, 204, vec![], "text/plain")
                        }
                        Err(_) => text(req, 404, ""),
                    }
                }
                _ => text(req, 405, "method not allowed"),
            }
        }
        [""] | ["health"] => text(req, 200, "overlap mailbox server"),
        _ => text(req, 404, "not found"),
    }
}
