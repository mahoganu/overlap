//! WebAssembly bindings for the single-file browser app.
//!
//! The page passes a `host` object that supplies the mailbox (fetch to a mailbox server),
//! timers, progress, cancellation and a worker pool:
//!   put(box, name, bytes) / get(box, name, waitMs) / del(box, name) / list(box, prefix)
//!   sleep(ms), now(), status(text), aborted(), run(batchBytes), threads
//! Every async one returns a Promise. The protocol itself is the same core the CLI runs.

use js_sys::{Array, Function, Promise, Reflect, Uint8Array};
use overlap_core::csv;
use overlap_core::error::{Error, Result};
use overlap_core::exchange::{self, Party, RunOptions};
use overlap_core::invite::Invitation;
use overlap_core::keys::{self, Columns};
use overlap_core::mailbox::{Backend, Env, Store};
use overlap_core::ops::{merge, OpRequest, OpResult, Pool};
use overlap_core::output;
use overlap_core::session::Secrets;
use overlap_core::terms::{key_strength as strength, Field, Role, Terms};
use overlap_core::util::from_b64u;
use serde::Deserialize;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

fn js_err(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

#[derive(Clone)]
struct Host(JsValue);

impl Host {
    fn func(&self, name: &str) -> Result<Function> {
        Reflect::get(&self.0, &name.into())
            .ok()
            .and_then(|f| f.dyn_into::<Function>().ok())
            .ok_or_else(|| Error::Io(format!("host is missing {name}()")))
    }

    fn call(&self, name: &str, args: &[JsValue]) -> Result<JsValue> {
        let arr: Array = args.iter().collect();
        self.func(name)?.apply(&self.0, &arr).map_err(|e| Error::Io(describe(&e)))
    }

    async fn call_async(&self, name: &str, args: &[JsValue]) -> Result<JsValue> {
        let p = self.call(name, args)?;
        JsFuture::from(Promise::resolve(&p)).await.map_err(|e| Error::Io(describe(&e)))
    }
}

fn describe(e: &JsValue) -> String {
    e.as_string()
        .or_else(|| Reflect::get(e, &"message".into()).ok().and_then(|m| m.as_string()))
        .unwrap_or_else(|| "the browser reported an error".into())
}

struct JsStore {
    host: Host,
    id: String,
}

impl Backend for Host {
    type Store = JsStore;
    fn open(&self, box_id: &str) -> Result<JsStore> {
        Ok(JsStore { host: self.clone(), id: box_id.to_string() })
    }
}

impl Store for JsStore {
    async fn put(&self, name: &str, data: &[u8]) -> Result<()> {
        let bytes = Uint8Array::from(data);
        self.host.call_async("put", &[self.id.as_str().into(), name.into(), bytes.into()]).await.map(|_| ())
    }
    async fn get(&self, name: &str, wait_ms: u64) -> Result<Option<Vec<u8>>> {
        let v = self.host.call_async("get", &[self.id.as_str().into(), name.into(), (wait_ms as f64).into()]).await?;
        if v.is_null() || v.is_undefined() {
            return Ok(None);
        }
        Ok(Some(Uint8Array::new(&v).to_vec()))
    }
    async fn del(&self, name: &str) -> Result<()> {
        self.host.call_async("del", &[self.id.as_str().into(), name.into()]).await.map(|_| ())
    }
    async fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let v = self.host.call_async("list", &[self.id.as_str().into(), prefix.into()]).await?;
        Ok(Array::from(&v).iter().filter_map(|x| x.as_string()).collect())
    }
}

impl Env for Host {
    async fn sleep(&self, ms: u64) {
        let _ = self.call_async("sleep", &[(ms as f64).into()]).await;
    }
    fn now_ms(&self) -> u64 {
        self.call("now", &[]).ok().and_then(|v| v.as_f64()).unwrap_or(0.0) as u64
    }
    fn aborted(&self) -> bool {
        self.call("aborted", &[]).ok().and_then(|v| v.as_bool()).unwrap_or(false)
    }
    fn status(&self, s: &str) {
        let _ = self.call("status", &[s.into()]);
    }
}

impl Pool for Host {
    async fn run(&self, req: OpRequest) -> Result<OpResult> {
        let threads = Reflect::get(&self.0, &"threads".into()).ok().and_then(|v| v.as_f64()).unwrap_or(1.0) as usize;
        // Start every part first so the workers run them at the same time, then collect.
        let mut pending = Vec::new();
        for part in req.split(threads.max(1)) {
            pending.push(self.call("run", &[Uint8Array::from(part.encode().as_slice()).into()])?);
        }
        let mut results = Vec::new();
        for p in pending {
            let v = JsFuture::from(Promise::resolve(&p)).await.map_err(|e| Error::Io(describe(&e)))?;
            results.push(OpResult::decode(&Uint8Array::new(&v).to_vec())?);
        }
        Ok(merge(results))
    }
}

#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").into()
}

/// One batch of curve operations; called inside workers.
#[wasm_bindgen]
pub fn run_op(req: &[u8]) -> std::result::Result<Vec<u8>, JsValue> {
    let r = OpRequest::decode(req).map_err(js_err)?;
    Ok(overlap_core::ops::run_op(&r).map_err(js_err)?.encode())
}

/// A small valid batch, used to check that workers start before an exchange relies on them.
#[wasm_bindgen]
pub fn probe_request() -> Vec<u8> {
    let key = overlap_core::ops::new_oprf_key();
    OpRequest { inputs: vec![b"probe".to_vec()], ..OpRequest::new(overlap_core::ops::Op::Evaluate, &key) }.encode()
}

/// `{ header: [...], rows: n, guess: { field: column } }`
#[wasm_bindgen]
pub fn read_csv_header(text: &str) -> std::result::Result<String, JsValue> {
    let t = csv::parse(text).map_err(js_err)?;
    Ok(serde_json::json!({ "header": t.header, "rows": t.rows.len(), "guess": keys::guess(&t.header) }).to_string())
}

#[wasm_bindgen]
pub fn key_strength(key_json: &str) -> std::result::Result<String, JsValue> {
    let k: Vec<Field> = serde_json::from_str(key_json).map_err(js_err)?;
    Ok(serde_json::to_string(&strength(&k)).unwrap())
}

#[wasm_bindgen]
pub fn default_terms() -> String {
    serde_json::to_string(&Terms::default_match()).unwrap()
}

/// `{ token, secret }`, after checking the terms.
#[wasm_bindgen]
pub fn make_invitation(terms_json: &str, mailbox: &str, now_secs: f64, hours: f64) -> std::result::Result<String, JsValue> {
    let terms = Terms::from_json(terms_json).map_err(js_err)?;
    let inv = Invitation::new(terms, mailbox.to_string(), now_secs as u64, hours.clamp(1.0, 720.0) as u64).map_err(js_err)?;
    Ok(serde_json::json!({ "token": inv.encode(), "secret": inv.secret }).to_string())
}

/// The decoded invitation, after checking its terms and expiry.
#[wasm_bindgen]
pub fn read_invitation(token: &str, now_secs: f64) -> std::result::Result<String, JsValue> {
    let inv = Invitation::decode(token, now_secs as u64).map_err(js_err)?;
    Ok(serde_json::to_string(&inv).unwrap())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Params {
    role: Role,
    terms: Terms,
    columns: Columns,
    secret: String,
    timeout_ms: f64,
    max_year: i32,
}

/// Run one exchange. Resolves to `{ count, matches, resultCsv, recordJson }`.
#[wasm_bindgen]
pub async fn run_exchange(params_json: String, csv_text: String, host: JsValue) -> std::result::Result<String, JsValue> {
    let p: Params = serde_json::from_str(&params_json).map_err(js_err)?;
    let table = csv::parse(&csv_text).map_err(js_err)?;
    let secret: [u8; 32] = from_b64u(&p.secret).and_then(|b| b.try_into().ok()).ok_or_else(|| js_err("bad secret"))?;
    let host = Host(host);
    let party = Party { role: p.role, terms: &p.terms, table: &table, columns: &p.columns, max_year: p.max_year };
    let secrets = Secrets { current: secret, previous: None };
    let opts = RunOptions { timeout_ms: p.timeout_ms as u64, idle_ms: 30 * 60_000 };
    let outcome = exchange::run(&party, &secrets, &host, &host, &host, &opts).await.map_err(js_err)?;
    let result_csv = output::result_csv(&p.terms, p.role, &table, &p.columns, &outcome, true);
    let record = output::record_json(&p.terms, p.role, &outcome, host.now_ms() / 1000);
    Ok(serde_json::json!({
        "count": outcome.count,
        "matches": outcome.matches.len(),
        "ambiguous": outcome.stats.ambiguous,
        "resultCsv": result_csv,
        "recordJson": record,
    })
    .to_string())
}
