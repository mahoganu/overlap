//! `cargo run -p xtask -- web`: build dist/overlap.html, one self-contained file.
//!
//! Steps: compile overlap-web to wasm32, run wasm-bindgen (no-modules), then inline the wasm
//! (base64), the bindings and web/app.js into web/index.html. Every inline script is pinned in
//! the page's Content-Security-Policy by its SHA-256 hash.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let task = std::env::args().nth(1).unwrap_or_default();
    let res = match task.as_str() {
        "web" => web(),
        _ => Err("usage: cargo run -p xtask -- web".into()),
    };
    if let Err(e) = res {
        eprintln!("xtask: {e}");
        std::process::exit(1);
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let st = cmd.status().map_err(|e| format!("cannot run {cmd:?}: {e}"))?;
    st.success().then_some(()).ok_or_else(|| format!("{cmd:?} failed"))
}

fn web() -> Result<(), String> {
    let root = root();
    let target = root.join("target");
    run(Command::new("cargo")
        .current_dir(&root)
        .args(["build", "-p", "overlap-web", "--release", "--target", "wasm32-unknown-unknown"]))?;
    let pkg = target.join("web-pkg");
    run(Command::new("wasm-bindgen")
        .arg("--target")
        .arg("no-modules")
        .arg("--no-typescript")
        .arg("--out-dir")
        .arg(&pkg)
        .arg(target.join("wasm32-unknown-unknown/release/overlap_web.wasm")))?;

    let read = |p: PathBuf| fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()));
    let glue = read(pkg.join("overlap_web.js"))?;
    let wasm = fs::read(pkg.join("overlap_web_bg.wasm")).map_err(|e| e.to_string())?;
    let app = read(root.join("web/app.js"))?;
    let template = read(root.join("web/index.html"))?;

    // The glue runs in the page and is also handed to workers as text.
    let glue_script = format!("{glue}\nself.OVERLAP_GLUE = {};", serde_string(&glue));
    let wasm_script = format!("self.OVERLAP_WASM = \"{}\";", STANDARD.encode(&wasm));
    let scripts = [glue_script, wasm_script, app];
    let hashes: Vec<String> = scripts.iter().map(|s| format!("'sha256-{}'", STANDARD.encode(sha256(s.as_bytes())))).collect();
    let tags: String = scripts.iter().map(|s| format!("<script>{s}</script>\n")).collect();

    let html = template
        .replace("__SCRIPT_HASHES__", &hashes.join(" "))
        .replace("__VERSION__", env!("CARGO_PKG_VERSION"))
        .replace("<!--__SCRIPTS__-->", &tags);
    if html.contains("__SCRIPT") {
        return Err("template placeholders were not all replaced".into());
    }
    let dist = root.join("dist");
    fs::create_dir_all(&dist).map_err(|e| e.to_string())?;
    let out = dist.join("overlap.html");
    fs::write(&out, &html).map_err(|e| e.to_string())?;
    let digest = hex(&sha256(html.as_bytes()));
    fs::write(dist.join("overlap.html.sha256"), format!("{digest}  overlap.html\n")).map_err(|e| e.to_string())?;
    println!("wrote {} ({} KB), sha256 {digest}", out.display(), html.len() / 1024);
    Ok(())
}

/// A JS string literal for arbitrary text.
fn serde_string(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '<' => o.push_str("\\u003c"),
            '\u{2028}' => o.push_str("\\u2028"),
            '\u{2029}' => o.push_str("\\u2029"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256(data: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(data).into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn sha256_known_answers() {
        assert_eq!(super::hex(&super::sha256(b"")), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(super::hex(&super::sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
