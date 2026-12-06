//! The curve operations matching needs: the RFC 9497 OPRF (ristretto255-SHA512) from the `voprf`
//! crate, run across this machine's cores. No group arithmetic is written here.

use rand_core::OsRng;
use voprf::{BlindedElement, EvaluationElement, OprfClient, OprfServer, Ristretto255};

use crate::error::{partner, Error, Result};

pub const TAG: usize = 16;
pub const POINT: usize = 32;
pub type Tag = [u8; TAG];
pub type Key = OprfServer<Ristretto255>;
pub type Blind = OprfClient<Ristretto255>;

pub fn new_key() -> Key {
    Key::new(&mut OsRng).expect("system randomness")
}

/// Map `f` over `items` on every core, keeping order.
fn par<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Result<R> + Sync) -> Result<Vec<R>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    if items.len() < 256 || threads < 2 {
        return items.iter().map(&f).collect();
    }
    let f = &f;
    let parts: Vec<Result<Vec<R>>> = std::thread::scope(|s| {
        let handles: Vec<_> = items
            .chunks(items.len().div_ceil(threads))
            .map(|chunk| s.spawn(move || chunk.iter().map(f).collect::<Result<Vec<R>>>()))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| partner("a worker thread failed"))).collect()
    });
    let mut out = Vec::with_capacity(items.len());
    for p in parts {
        out.extend(p?);
    }
    Ok(out)
}

fn tag(bytes: &[u8]) -> Tag {
    bytes[..TAG].try_into().expect("OPRF output is 64 bytes")
}

fn bad_point() -> Error {
    Error::Partner("your partner sent an invalid value".into())
}

/// The OPRF of each value under our key, truncated to 16 bytes.
pub fn evaluate(key: &Key, values: &[&[u8]]) -> Result<Vec<Tag>> {
    par(values, |v| Ok(tag(&key.evaluate(v).map_err(|_| bad_point())?)))
}

/// Blind each value; returns the blinding states and the blinded points to send.
pub fn blind(values: &[&[u8]]) -> Result<Vec<(Blind, [u8; POINT])>> {
    par(values, |v| {
        let b = Blind::blind(v, &mut OsRng).map_err(|_| Error::Usage("A value was empty.".into()))?;
        let mut p = [0u8; POINT];
        p.copy_from_slice(&b.message.serialize());
        Ok((b.state, p))
    })
}

/// Apply our key to each of the partner's blinded points (concatenated); returns ours concatenated.
pub fn answer(key: &Key, points: &[u8]) -> Result<Vec<u8>> {
    let chunks: Vec<&[u8]> = points.chunks(POINT).collect();
    Ok(par(&chunks, |p| {
        let e = BlindedElement::<Ristretto255>::deserialize(p).map_err(|_| bad_point())?;
        Ok(key.blind_evaluate(&e).serialize())
    })?
    .concat())
}

/// Unblind the partner's answers: the partner's tag for each of our values.
pub fn finalize(items: &[(&[u8], &Blind, &[u8])]) -> Result<Vec<Tag>> {
    par(items, |(value, state, answer)| {
        let e = EvaluationElement::<Ristretto255>::deserialize(answer).map_err(|_| bad_point())?;
        Ok(tag(&state.finalize(value, &e).map_err(|_| bad_point())?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blind_round_trip_equals_direct_evaluation() {
        let key = new_key();
        let owned: Vec<Vec<u8>> = (0..300).map(|i| format!("v{i}").into_bytes()).collect();
        let values: Vec<&[u8]> = owned.iter().map(Vec::as_slice).collect();
        let direct = evaluate(&key, &values).unwrap();
        let blinded = blind(&values).unwrap();
        let points: Vec<u8> = blinded.iter().flat_map(|(_, p)| *p).collect();
        let answers = answer(&key, &points).unwrap();
        let items: Vec<(&[u8], &Blind, &[u8])> =
            values.iter().zip(&blinded).zip(answers.chunks(POINT)).map(|((v, (b, _)), a)| (*v, b, a)).collect();
        assert_eq!(finalize(&items).unwrap(), direct);
        assert_ne!(direct[0], direct[1]);
    }

    #[test]
    fn invalid_points_are_refused() {
        assert!(matches!(answer(&new_key(), &[0xff; 32]), Err(Error::Partner(_))));
    }
}
