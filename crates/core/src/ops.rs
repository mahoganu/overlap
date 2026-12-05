//! Every curve operation, as batches a thread or a browser worker can run.
//!
//! Matching uses the RFC 9497 OPRF (ristretto255-SHA512) from the `voprf` crate; count-only uses
//! the same group directly (curve25519-dalek) for a commutative double-blind set. No group
//! arithmetic is written here.

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use curve25519_dalek::scalar::Scalar;
use rand_core::OsRng;
use sha2::Sha512;
use voprf::{BlindedElement, EvaluationElement, OprfClient, OprfServer, Ristretto255};

use crate::error::{protocol, Error, Result};
use crate::util::random_bytes;

pub const TAG: usize = 16;
pub const POINT: usize = 32;
const COUNT_DOMAIN: &[u8] = b"overlap/1 count-only";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    /// OPRF output under `key` for each input, truncated to 16 bytes.
    Evaluate = 1,
    /// Blind each input: `out` holds blinded elements, `blinds` the blinding scalars.
    Blind = 2,
    /// Apply `key` to each blinded element in `points`.
    BlindEvaluate = 3,
    /// Unblind `points` with `blinds` for each input; 16-byte outputs.
    Finalize = 4,
    /// Hash each input to the group and multiply by the scalar `key`.
    HashMul = 5,
    /// Multiply each point by the scalar `key`.
    Mul = 6,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpRequest {
    pub op: Option<Op>,
    pub key: Vec<u8>,
    pub inputs: Vec<Vec<u8>>,
    pub blinds: Vec<Vec<u8>>,
    pub points: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpResult {
    pub out: Vec<Vec<u8>>,
    pub blinds: Vec<Vec<u8>>,
}

impl OpRequest {
    pub fn new(op: Op, key: &[u8]) -> Self {
        OpRequest { op: Some(op), key: key.to_vec(), ..Default::default() }
    }

    fn len(&self) -> usize {
        self.inputs.len().max(self.points.len())
    }

    fn slice(&self, a: usize, b: usize) -> OpRequest {
        let cut = |v: &Vec<Vec<u8>>| if v.is_empty() { vec![] } else { v[a..b].to_vec() };
        OpRequest {
            op: self.op,
            key: self.key.clone(),
            inputs: cut(&self.inputs),
            blinds: cut(&self.blinds),
            points: cut(&self.points),
        }
    }

    /// Split into at most `n` contiguous parts.
    pub fn split(&self, n: usize) -> Vec<OpRequest> {
        let len = self.len();
        let per = len.div_ceil(n.max(1)).max(1);
        (0..len).step_by(per).map(|a| self.slice(a, (a + per).min(len))).collect()
    }
}

pub fn merge(parts: Vec<OpResult>) -> OpResult {
    let mut r = OpResult::default();
    for p in parts {
        r.out.extend(p.out);
        r.blinds.extend(p.blinds);
    }
    r
}

pub fn new_oprf_key() -> Vec<u8> {
    OprfServer::<Ristretto255>::new(&mut OsRng).expect("rng").serialize().to_vec()
}

pub fn new_scalar() -> Vec<u8> {
    Scalar::from_bytes_mod_order_wide(&random_bytes::<64>()).to_bytes().to_vec()
}

/// A valid point nobody knows the discrete log of; used as padding.
pub fn random_point() -> Vec<u8> {
    RistrettoPoint::random(&mut OsRng).compress().to_bytes().to_vec()
}

fn bad_point() -> Error {
    Error::Protocol("your partner sent an invalid group element".into())
}

fn scalar(key: &[u8]) -> Result<Scalar> {
    let b: [u8; 32] = key.try_into().map_err(|_| Error::Usage("bad scalar".into()))?;
    Option::from(Scalar::from_canonical_bytes(b)).ok_or_else(|| Error::Usage("bad scalar".into()))
}

fn point(p: &[u8]) -> Result<RistrettoPoint> {
    let c = CompressedRistretto::from_slice(p).map_err(|_| bad_point())?;
    c.decompress().ok_or_else(bad_point)
}

pub fn run_op(r: &OpRequest) -> Result<OpResult> {
    let Some(op) = r.op else { return protocol("empty operation") };
    let mut res = OpResult::default();
    match op {
        Op::Evaluate => {
            let server = OprfServer::<Ristretto255>::new_with_key(&r.key).map_err(|_| Error::Usage("bad key".into()))?;
            for x in &r.inputs {
                let o = server.evaluate(x).map_err(|_| Error::Usage("empty key value".into()))?;
                res.out.push(o[..TAG].to_vec());
            }
        }
        Op::Blind => {
            for x in &r.inputs {
                let b = OprfClient::<Ristretto255>::blind(x, &mut OsRng).map_err(|_| Error::Usage("empty key value".into()))?;
                res.out.push(b.message.serialize().to_vec());
                res.blinds.push(b.state.serialize().to_vec());
            }
        }
        Op::BlindEvaluate => {
            let server = OprfServer::<Ristretto255>::new_with_key(&r.key).map_err(|_| Error::Usage("bad key".into()))?;
            for p in &r.points {
                let be = BlindedElement::<Ristretto255>::deserialize(p).map_err(|_| bad_point())?;
                res.out.push(server.blind_evaluate(&be).serialize().to_vec());
            }
        }
        Op::Finalize => {
            if r.blinds.len() != r.inputs.len() || r.points.len() != r.inputs.len() {
                return protocol("finalize lengths differ");
            }
            for ((x, b), p) in r.inputs.iter().zip(&r.blinds).zip(&r.points) {
                let client = OprfClient::<Ristretto255>::deserialize(b).map_err(|_| Error::Usage("bad blind".into()))?;
                let ev = EvaluationElement::<Ristretto255>::deserialize(p).map_err(|_| bad_point())?;
                let o = client.finalize(x, &ev).map_err(|_| bad_point())?;
                res.out.push(o[..TAG].to_vec());
            }
        }
        Op::HashMul => {
            let s = scalar(&r.key)?;
            for x in &r.inputs {
                let h = RistrettoPoint::hash_from_bytes::<Sha512>(&[COUNT_DOMAIN, x].concat());
                res.out.push((h * s).compress().to_bytes().to_vec());
            }
        }
        Op::Mul => {
            let s = scalar(&r.key)?;
            for p in &r.points {
                res.out.push((point(p)? * s).compress().to_bytes().to_vec());
            }
        }
    }
    Ok(res)
}

#[allow(async_fn_in_trait)]
pub trait Pool {
    async fn run(&self, req: OpRequest) -> Result<OpResult>;
}

/// Runs everything on the calling thread.
pub struct SerialPool;

impl Pool for SerialPool {
    async fn run(&self, req: OpRequest) -> Result<OpResult> {
        run_op(&req)
    }
}

/// Splits each batch across OS threads.
#[cfg(not(target_arch = "wasm32"))]
pub struct ThreadPool {
    pub threads: usize,
}

#[cfg(not(target_arch = "wasm32"))]
impl ThreadPool {
    pub fn new() -> Self {
        ThreadPool { threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Default for ThreadPool {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Pool for ThreadPool {
    async fn run(&self, req: OpRequest) -> Result<OpResult> {
        if req.len() < 256 || self.threads < 2 {
            return run_op(&req);
        }
        let parts = req.split(self.threads);
        let results: Vec<Result<OpResult>> = std::thread::scope(|s| {
            let hs: Vec<_> = parts.iter().map(|p| s.spawn(move || run_op(p))).collect();
            hs.into_iter().map(|h| h.join().unwrap_or_else(|_| protocol("worker panicked"))).collect()
        });
        Ok(merge(results.into_iter().collect::<Result<Vec<_>>>()?))
    }
}

// Compact binary encoding, for handing batches to browser workers.

fn put_list(out: &mut Vec<u8>, l: &[Vec<u8>]) {
    out.extend_from_slice(&(l.len() as u32).to_be_bytes());
    for x in l {
        out.extend_from_slice(&(x.len() as u32).to_be_bytes());
        out.extend_from_slice(x);
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        if self.0.len() < n {
            return protocol("truncated batch");
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u32(&mut self) -> Result<usize> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }
    fn list(&mut self) -> Result<Vec<Vec<u8>>> {
        let n = self.u32()?;
        (0..n).map(|_| {
            let l = self.u32()?;
            Ok(self.take(l)?.to_vec())
        }).collect()
    }
}

impl OpRequest {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.op.map_or(0, |o| o as u8)];
        put_list(&mut out, std::slice::from_ref(&self.key));
        put_list(&mut out, &self.inputs);
        put_list(&mut out, &self.blinds);
        put_list(&mut out, &self.points);
        out
    }

    pub fn decode(b: &[u8]) -> Result<OpRequest> {
        let mut r = Reader(b);
        let op = match r.take(1)?[0] {
            1 => Op::Evaluate,
            2 => Op::Blind,
            3 => Op::BlindEvaluate,
            4 => Op::Finalize,
            5 => Op::HashMul,
            6 => Op::Mul,
            _ => return protocol("unknown operation"),
        };
        let key = r.list()?.pop().unwrap_or_default();
        Ok(OpRequest { op: Some(op), key, inputs: r.list()?, blinds: r.list()?, points: r.list()? })
    }
}

impl OpResult {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![];
        put_list(&mut out, &self.out);
        put_list(&mut out, &self.blinds);
        out
    }

    pub fn decode(b: &[u8]) -> Result<OpResult> {
        let mut r = Reader(b);
        Ok(OpResult { out: r.list()?, blinds: r.list()? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oprf_blind_round_trip_equals_direct_evaluation() {
        let key = new_oprf_key();
        let inputs: Vec<Vec<u8>> = (0..5).map(|i| format!("v{i}").into_bytes()).collect();
        let direct = run_op(&OpRequest { inputs: inputs.clone(), ..OpRequest::new(Op::Evaluate, &key) }).unwrap();
        let b = run_op(&OpRequest { inputs: inputs.clone(), ..OpRequest::new(Op::Blind, &[]) }).unwrap();
        let ev = run_op(&OpRequest { points: b.out.clone(), ..OpRequest::new(Op::BlindEvaluate, &key) }).unwrap();
        let fin = run_op(&OpRequest { inputs, blinds: b.blinds, points: ev.out, ..OpRequest::new(Op::Finalize, &[]) }).unwrap();
        assert_eq!(direct.out, fin.out);
        assert_ne!(direct.out[0], direct.out[1]);
    }

    #[test]
    fn count_ops_commute() {
        let (a, b) = (new_scalar(), new_scalar());
        let x = vec![b"same".to_vec()];
        let xa = run_op(&OpRequest { inputs: x.clone(), ..OpRequest::new(Op::HashMul, &a) }).unwrap().out;
        let xb = run_op(&OpRequest { inputs: x, ..OpRequest::new(Op::HashMul, &b) }).unwrap().out;
        let xab = run_op(&OpRequest { points: xa, ..OpRequest::new(Op::Mul, &b) }).unwrap().out;
        let xba = run_op(&OpRequest { points: xb, ..OpRequest::new(Op::Mul, &a) }).unwrap().out;
        assert_eq!(xab, xba);
    }

    #[test]
    fn invalid_points_are_refused() {
        let r = OpRequest { points: vec![vec![0xff; 32]], ..OpRequest::new(Op::BlindEvaluate, &new_oprf_key()) };
        assert!(matches!(run_op(&r), Err(Error::Protocol(_))));
    }

    #[test]
    fn encoding_round_trips_and_split_merges() {
        let r = OpRequest { inputs: (0..10).map(|i| vec![i]).collect(), ..OpRequest::new(Op::Evaluate, &[7; 32]) };
        assert_eq!(OpRequest::decode(&r.encode()).unwrap(), r);
        let parts = r.split(3);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts.iter().map(|p| p.inputs.len()).sum::<usize>(), 10);
        let res = OpResult { out: vec![vec![1], vec![2, 3]], blinds: vec![] };
        assert_eq!(OpResult::decode(&res.encode()).unwrap(), res);
    }
}
