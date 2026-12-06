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

use crate::error::{partner, Error, Result};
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
    Error::Partner("your partner sent an invalid value".into())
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
    let Some(op) = r.op else { return partner("an empty operation was requested") };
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
                return partner("an operation had mismatched inputs");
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

/// Run a batch, split across this machine's cores.
pub fn run(req: OpRequest) -> Result<OpResult> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    if req.len() < 256 || threads < 2 {
        return run_op(&req);
    }
    let parts = req.split(threads);
    let results: Vec<Result<OpResult>> = std::thread::scope(|s| {
        let hs: Vec<_> = parts.iter().map(|p| s.spawn(move || run_op(p))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| partner("a worker thread failed"))).collect()
    });
    Ok(merge(results.into_iter().collect::<Result<Vec<_>>>()?))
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
        assert!(matches!(run_op(&r), Err(Error::Partner(_))));
    }

    #[test]
    fn split_and_merge_preserve_order() {
        let r = OpRequest { inputs: (0..10).map(|i| vec![i]).collect(), ..OpRequest::new(Op::Evaluate, &new_oprf_key()) };
        let parts = r.split(3);
        assert_eq!(parts.len(), 3);
        let whole = run_op(&r).unwrap();
        let joined = merge(parts.iter().map(|p| run_op(p).unwrap()).collect());
        assert_eq!(whole, joined);
    }
}
