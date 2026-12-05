//! The exchange file (terms, mailbox, column mapping) and the key file (the rotating secret).

use overlap_core::keys::Columns;
use overlap_core::terms::{Role, Terms};
use overlap_core::util::{b64u, from_b64u};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Exchange {
    pub role: Role,
    pub terms: Terms,
    /// https://mailbox.example, a folder path, or sftp://user@host/path
    pub mailbox: String,
    pub columns: Columns,
    /// The secret's file, relative to this file. Keep it out of shared folders.
    #[serde(default = "default_key_file")]
    pub key_file: String,
}

fn default_key_file() -> String {
    "exchange.key".into()
}

impl Exchange {
    pub fn load(path: &Path) -> Result<Exchange, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let x: Exchange = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        x.terms.validate().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(x)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).expect("serialize") + "\n";
        write_atomic(path, text.as_bytes(), false)
    }

    pub fn key_path(&self, exchange_path: &Path) -> PathBuf {
        exchange_path.parent().unwrap_or(Path::new(".")).join(&self.key_file)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct KeyFile {
    pub secret: String,
    #[serde(default)]
    pub previous: Option<String>,
    #[serde(default)]
    pub last_run_at: Option<u64>,
}

fn decode32(s: &str, what: &str) -> Result<[u8; 32], String> {
    from_b64u(s).and_then(|b| b.try_into().ok()).ok_or_else(|| format!("the key file's {what} is damaged"))
}

impl KeyFile {
    pub fn new(secret: [u8; 32]) -> KeyFile {
        KeyFile { secret: b64u(&secret), previous: None, last_run_at: None }
    }

    pub fn load(path: &Path) -> Result<KeyFile, String> {
        let text = fs::read_to_string(path)
            .map_err(|e| format!("cannot read the key file {}: {e}. Accept or create an invitation first", path.display()))?;
        serde_json::from_str(&text).map_err(|_| format!("the key file {} is damaged", path.display()))
    }

    pub fn secrets(&self) -> Result<overlap_core::session::Secrets, String> {
        Ok(overlap_core::session::Secrets {
            current: decode32(&self.secret, "secret")?,
            previous: self.previous.as_deref().map(|p| decode32(p, "previous secret")).transpose()?,
        })
    }

    /// The state after a confirmed run: the used secret becomes the previous one.
    pub fn rotated(&self, next: [u8; 32], used: [u8; 32], at: u64) -> KeyFile {
        KeyFile { secret: b64u(&next), previous: Some(b64u(&used)), last_run_at: Some(at) }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).expect("serialize") + "\n";
        write_atomic(path, text.as_bytes(), true)
    }
}

/// Write to a temporary sibling, flush, then rename over the target.
pub fn write_atomic(path: &Path, data: &[u8], private: bool) -> Result<(), String> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = path.file_name().ok_or("bad path")?.to_string_lossy();
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let err = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    {
        let mut o = fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut f = o.open(&tmp).map_err(err)?;
        f.write_all(data).map_err(err)?;
        f.sync_all().map_err(err)?;
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        err(e)
    })
}
