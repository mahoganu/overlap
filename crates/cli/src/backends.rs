//! Native mailbox backends (folder, HTTP, SFTP) and the native runtime environment.
//! The core runs single-threaded under `pollster`, so blocking I/O inside these async methods
//! is fine.

use overlap_core::error::{Error, Result};
use overlap_core::mailbox::{valid_box_id, valid_name, Backend, Env, Store};
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub struct NativeEnv {
    pub quiet: bool,
}

impl Env for NativeEnv {
    async fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn now_ms(&self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }
    fn status(&self, s: &str) {
        if !self.quiet {
            eprintln!("overlap: {s}");
        }
    }
}

fn check(box_id: &str, name: &str) -> Result<()> {
    if valid_box_id(box_id) && valid_name(name) {
        Ok(())
    } else {
        Err(Error::Io("invalid mailbox name".into()))
    }
}

fn io(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Io(format!("{what}: {e}"))
}

/// Any mailbox location named in an exchange file.
pub enum NativeBackend {
    Folder(PathBuf),
    Http(String, ureq::Agent),
    Sftp { target: String, dir: String, port: Option<String> },
}

pub enum NativeStore {
    Folder(PathBuf),
    Http(String, ureq::Agent),
    Sftp { target: String, dir: String, port: Option<String> },
}

impl NativeBackend {
    pub fn parse(location: &str) -> std::result::Result<NativeBackend, String> {
        if location.starts_with("https://") || location.starts_with("http://") {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(60)))
                .http_status_as_error(false)
                .build()
                .into();
            return Ok(NativeBackend::Http(location.trim_end_matches('/').to_string(), agent));
        }
        if let Some(rest) = location.strip_prefix("sftp://") {
            let (hostpart, dir) = rest.split_once('/').ok_or("sftp:// needs a path, e.g. sftp://user@host/exchanges/x")?;
            let (target, port) = match hostpart.rsplit_once(':') {
                Some((t, p)) if p.chars().all(|c| c.is_ascii_digit()) => (t.to_string(), Some(p.to_string())),
                _ => (hostpart.to_string(), None),
            };
            if target.is_empty() || target.starts_with('-') {
                return Err("sftp:// needs user@host".into());
            }
            return Ok(NativeBackend::Sftp { target, dir: format!("/{}", dir.trim_end_matches('/')), port });
        }
        if location.is_empty() {
            return Err("the exchange file names no mailbox".into());
        }
        Ok(NativeBackend::Folder(PathBuf::from(location.strip_prefix("file://").unwrap_or(location))))
    }
}

impl Backend for NativeBackend {
    type Store = NativeStore;
    fn open(&self, box_id: &str) -> Result<NativeStore> {
        if !valid_box_id(box_id) {
            return Err(Error::Io("invalid mailbox id".into()));
        }
        Ok(match self {
            NativeBackend::Folder(root) => {
                let d = root.join(box_id);
                fs::create_dir_all(&d).map_err(|e| io(&format!("cannot use the folder {}", root.display()), e))?;
                NativeStore::Folder(d)
            }
            NativeBackend::Http(base, agent) => NativeStore::Http(format!("{base}/v1/{box_id}"), agent.clone()),
            NativeBackend::Sftp { target, dir, port } => {
                let s = NativeStore::Sftp { target: target.clone(), dir: format!("{dir}/{box_id}"), port: port.clone() };
                if let NativeStore::Sftp { dir: d, .. } = &s {
                    sftp(target, port, &format!("-mkdir {dir}\n-mkdir {d}\n"))?;
                }
                s
            }
        })
    }
}

impl Store for NativeStore {
    async fn put(&self, name: &str, data: &[u8]) -> Result<()> {
        match self {
            NativeStore::Folder(d) => {
                check_name(name)?;
                let tmp = d.join(format!(".{name}.{}.tmp", std::process::id()));
                fs::write(&tmp, data).map_err(|e| io("cannot write to the mailbox folder", e))?;
                fs::rename(&tmp, d.join(name)).map_err(|e| io("cannot write to the mailbox folder", e))
            }
            NativeStore::Http(url, agent) => {
                let r = agent.put(&format!("{url}/{name}")).send(data).map_err(|e| io("mailbox server", e))?;
                expect(r, &[204]).map(|_| ())
            }
            NativeStore::Sftp { target, dir, port } => {
                check_name(name)?;
                let tmp = temp_file(data)?;
                let res = sftp(
                    target,
                    port,
                    &format!("put \"{}\" {dir}/.{name}.tmp\n-rm {dir}/{name}\nrename {dir}/.{name}.tmp {dir}/{name}\n", tmp.display()),
                );
                let _ = fs::remove_file(&tmp);
                res.map(|_| ())
            }
        }
    }

    async fn get(&self, name: &str, wait_ms: u64) -> Result<Option<Vec<u8>>> {
        match self {
            NativeStore::Folder(d) => {
                check_name(name)?;
                match fs::read(d.join(name)) {
                    Ok(b) => Ok(Some(b)),
                    Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(io("cannot read the mailbox folder", e)),
                }
            }
            NativeStore::Http(url, agent) => {
                let r = agent
                    .get(&format!("{url}/{name}?wait={}", wait_ms / 1000))
                    .call()
                    .map_err(|e| io("mailbox server", e))?;
                if r.status().as_u16() == 404 {
                    return Ok(None);
                }
                let mut r = expect(r, &[200])?;
                r.body_mut()
                    .with_config()
                    .limit(overlap_core::mailbox::MAX_MESSAGE_BYTES as u64 + 1024)
                    .read_to_vec()
                    .map(Some)
                    .map_err(|e| io("mailbox server", e))
            }
            NativeStore::Sftp { target, dir, port } => {
                check_name(name)?;
                let local = std::env::temp_dir().join(format!("overlap-get-{}-{name}", std::process::id()));
                let _ = fs::remove_file(&local);
                let out = sftp(target, port, &format!("-get {dir}/{name} \"{}\"\n", local.display()))?;
                let _ = out;
                match fs::read(&local) {
                    Ok(b) => {
                        let _ = fs::remove_file(&local);
                        Ok(Some(b))
                    }
                    Err(_) => Ok(None),
                }
            }
        }
    }

    async fn del(&self, name: &str) -> Result<()> {
        match self {
            NativeStore::Folder(d) => {
                check_name(name)?;
                match fs::remove_file(d.join(name)) {
                    Err(e) if e.kind() != ErrorKind::NotFound => Err(io("cannot delete from the mailbox folder", e)),
                    _ => Ok(()),
                }
            }
            NativeStore::Http(url, agent) => {
                let r = agent.delete(&format!("{url}/{name}")).call().map_err(|e| io("mailbox server", e))?;
                expect(r, &[204, 404]).map(|_| ())
            }
            NativeStore::Sftp { target, dir, port } => {
                check_name(name)?;
                sftp(target, port, &format!("-rm {dir}/{name}\n")).map(|_| ())
            }
        }
    }

    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let all: Vec<String> = match self {
            NativeStore::Folder(d) => fs::read_dir(d)
                .map_err(|e| io("cannot list the mailbox folder", e))?
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect(),
            NativeStore::Http(url, agent) => {
                let r = agent.get(&format!("{url}/?prefix={prefix}")).call().map_err(|e| io("mailbox server", e))?;
                let mut r = expect(r, &[200])?;
                let body = r.body_mut().read_to_string().map_err(|e| io("mailbox server", e))?;
                serde_json::from_str(&body).map_err(|_| Error::Io("the mailbox server sent a bad listing".into()))?
            }
            NativeStore::Sftp { target, dir, port } => {
                sftp(target, port, &format!("ls -1 {dir}\n"))?.lines().filter_map(|l| l.trim().rsplit('/').next().map(String::from)).collect()
            }
        };
        Ok(all.into_iter().filter(|n| n.starts_with(prefix) && valid_name(n)).collect())
    }
}

fn check_name(name: &str) -> Result<()> {
    check("00000000000000000000000000000000", name)
}

fn expect(r: ureq::http::Response<ureq::Body>, ok: &[u16]) -> Result<ureq::http::Response<ureq::Body>> {
    let s = r.status().as_u16();
    if ok.contains(&s) {
        Ok(r)
    } else {
        Err(Error::Io(format!("the mailbox server answered {s}")))
    }
}

fn temp_file(data: &[u8]) -> Result<PathBuf> {
    let p = std::env::temp_dir().join(format!("overlap-put-{}-{}", std::process::id(), overlap_core::util::hex(&overlap_core::util::random_bytes::<8>())));
    fs::write(&p, data).map_err(|e| io("cannot write a temporary file", e))?;
    Ok(p)
}

/// Run an OpenSSH `sftp` batch. Host keys must already be in known_hosts (no prompt, no
/// trust-on-first-use); authentication is by key or agent.
fn sftp(target: &str, port: &Option<String>, batch: &str) -> Result<String> {
    let mut c = Command::new("sftp");
    c.args(["-q", "-b", "-", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes"]);
    if let Some(p) = port {
        c.args(["-P", p]);
    }
    c.arg(target).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| io("cannot start sftp (is OpenSSH installed?)", e))?;
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(batch.as_bytes()).map_err(|e| io("sftp", e))?;
    }
    let out = child.wait_with_output().map_err(|e| io("sftp", e))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed");
        return Err(Error::Io(format!("sftp: {first}")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
