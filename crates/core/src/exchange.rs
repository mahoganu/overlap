//! One exchange after the handshake: offers, consent, matching, shared columns.
//!
//! Matching: each side sends OPRF tags for every key of every row (one padded batch in a random
//! order per run) and its blinded values, and evaluates the other's blinded values with its own
//! key. Each side then holds its own view of every match, resolves the cascade, and both compare a
//! hash of the pair list. A side shares columns only for rows its own view matched, so a partner
//! cannot get data about someone whose details it does not already hold.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::clean;
use crate::csv::Table;
use crate::error::{partner, Error, Result};
use crate::fields::{key_values, keys_for, Field, Mapping};
use crate::ops::{self, Op, OpRequest, POINT, TAG};
use crate::session::{Channel, Role, Secure};
use crate::util::{bucket, hex, random_bytes, random_permutation};

pub const PROTOCOL: u32 = 1;
/// Each side's row count is rounded up to a power of two, at least this large.
pub const MIN_BUCKET: usize = 1024;
pub const MAX_BUCKET: usize = 1 << 23;

/// What one side brings: which identity fields it has, which columns it would share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub protocol: u32,
    pub standardization: u32,
    pub fields: BTreeSet<Field>,
    pub share: Vec<String>,
    pub bucket: usize,
}

/// What both sides agreed to, derived identically on each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub keys: Vec<Vec<Field>>,
    pub my_share: Vec<String>,
    pub their_share: Vec<String>,
    pub my_bucket: usize,
    pub their_bucket: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Row in this side's table (0-based, header excluded).
    pub row: usize,
    /// Index into `Plan::keys` of the key that matched.
    pub level: usize,
    /// The partner's shared values for this person, in `Plan::their_share` order.
    pub received: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub matches: Vec<Match>,
    /// Rows left unmatched because a value matched more than one person.
    pub ambiguous: usize,
}

pub fn make_offer(table: &Table, m: &Mapping) -> Result<Offer> {
    m.check(table)?;
    let b = bucket(table.rows.len(), MIN_BUCKET);
    if b > MAX_BUCKET {
        return Err(Error::Usage(format!("The file has more than {MAX_BUCKET} rows.")));
    }
    Ok(Offer {
        protocol: PROTOCOL,
        standardization: clean::VERSION,
        fields: m.fields.keys().copied().collect(),
        share: m.share.iter().map(|&c| table.header[c].clone()).collect(),
        bucket: b,
    })
}

/// Swap offers and work out what will happen.
pub fn agree<C: Channel>(s: &mut Secure<C>, mine: &Offer) -> Result<Plan> {
    s.send_json(mine)?;
    let theirs: Offer = s.recv_json()?;
    if theirs.protocol != PROTOCOL || theirs.standardization != clean::VERSION {
        return Err(Error::Usage("Your partner has a different version of the app. Both of you need the latest version.".into()));
    }
    let b = theirs.bucket;
    if !b.is_power_of_two() || !(MIN_BUCKET..=MAX_BUCKET).contains(&b) {
        return partner("your partner's app sent an invalid size");
    }
    if theirs.share.len() > 200
        || theirs.share.iter().any(|l| l.is_empty() || l.chars().count() > 200 || l.chars().any(char::is_control))
    {
        return partner("your partner's app sent invalid column names");
    }
    let common: BTreeSet<Field> = mine.fields.intersection(&theirs.fields).copied().collect();
    let keys = keys_for(&common);
    if keys.is_empty() {
        return Err(Error::Usage(
            "You and your partner don't have enough identifying columns in common to match people \
             safely. You need, for example, SSN on both sides, or last name, first name and date of birth."
                .into(),
        ));
    }
    Ok(Plan { keys, my_share: mine.share.clone(), their_share: theirs.share, my_bucket: mine.bucket, their_bucket: b })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    agree: bool,
}

/// Tell the partner this side's answer and wait for theirs. Both must agree to continue.
pub fn consent<C: Channel>(s: &mut Secure<C>, yes: bool) -> Result<()> {
    // A partner who declines sends "no" and leaves at once, so our own send can fail; read
    // their answer anyway, so they are told it was declined rather than that the link dropped.
    let sent = s.send_json(&Consent { agree: yes });
    if !yes {
        return Err(Error::Cancelled);
    }
    match s.recv_json::<Consent>() {
        Ok(c) if c.agree => sent,
        Ok(_) => Err(Error::PartnerDeclined),
        Err(e) => Err(e),
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Pairs {
    hash: String,
    n: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Shared {
    rows: Vec<(u32, Vec<String>)>,
}

/// Find the people both sides have and swap the agreed columns for them.
pub fn run<C: Channel>(
    s: &mut Secure<C>,
    plan: &Plan,
    table: &Table,
    m: &Mapping,
    max_year: i32,
    progress: &dyn Fn(&str),
) -> Result<Outcome> {
    let k = plan.keys.len();
    let rows = key_values(&plan.keys, table, m, max_year);
    let n = rows.len();
    let (r, rp) = (plan.my_bucket, plan.their_bucket);

    // order[j] = the row at slot position j; positions from n on are padding.
    let order = random_permutation(r);
    let mut inputs: Vec<Vec<u8>> = Vec::with_capacity(r * k);
    let mut real = Vec::with_capacity(r * k);
    for &row in &order {
        for level in 0..k {
            match rows.get(row as usize).and_then(|kr| kr[level].clone()) {
                Some(v) => {
                    inputs.push(v);
                    real.push(true);
                }
                None => {
                    inputs.push(random_bytes::<32>().to_vec());
                    real.push(false);
                }
            }
        }
    }
    let real_idx: Vec<usize> = (0..r * k).filter(|&i| real[i]).collect();
    let real_inputs: Vec<Vec<u8>> = real_idx.iter().map(|&i| inputs[i].clone()).collect();

    progress("Preparing your list");
    let key = ops::new_oprf_key();
    let evaluated = ops::run(OpRequest { inputs: real_inputs.clone(), ..OpRequest::new(Op::Evaluate, &key) })?.out;
    let mut msg = vec![0u8; r * k * TAG];
    for i in 0..r * k {
        msg[i * TAG..(i + 1) * TAG].copy_from_slice(&random_bytes::<16>());
    }
    for (t, &i) in evaluated.iter().zip(&real_idx) {
        msg[i * TAG..(i + 1) * TAG].copy_from_slice(t);
    }
    let blinded = ops::run(OpRequest { inputs, ..OpRequest::new(Op::Blind, &[]) })?;
    for b in &blinded.out {
        msg.extend_from_slice(b);
    }

    progress("Exchanging scrambled lists");
    s.send(&msg)?;
    drop(msg);
    let theirs = s.recv()?;
    if theirs.len() != rp * k * (TAG + POINT) {
        return partner("your partner's list had the wrong size");
    }
    let (their_tags, their_blinded) = theirs.split_at(rp * k * TAG);
    let answered = ops::run(OpRequest {
        points: their_blinded.chunks(POINT).map(<[u8]>::to_vec).collect(),
        ..OpRequest::new(Op::BlindEvaluate, &key)
    })?;
    s.send(&answered.out.concat())?;
    let mine_back = s.recv()?;
    if mine_back.len() != r * k * POINT {
        return partner("your partner's answer had the wrong size");
    }

    progress("Finding the people you share");
    let fin = ops::run(OpRequest {
        inputs: real_inputs,
        blinds: real_idx.iter().map(|&i| blinded.blinds[i].clone()).collect(),
        points: real_idx.iter().map(|&i| mine_back[i * POINT..(i + 1) * POINT].to_vec()).collect(),
        ..OpRequest::new(Op::Finalize, &[])
    })?
    .out;
    let mut index: HashMap<&[u8], Vec<u32>> = HashMap::new();
    for (slot, t) in their_tags.chunks(TAG).enumerate() {
        index.entry(t).or_default().push(slot as u32);
    }
    let start = s.role() == Role::Start;
    // Candidates as (start-side position, join-side position, level).
    let mut cands = Vec::new();
    for (t, &i) in fin.iter().zip(&real_idx) {
        let (j, level) = ((i / k) as u32, i % k);
        for &ps in index.get(t.as_slice()).into_iter().flatten() {
            if ps as usize % k == level {
                let pj = ps / k as u32;
                cands.push(if start { (j, pj, level as u8) } else { (pj, j, level as u8) });
            }
        }
    }
    let (pairs, ambiguous) = resolve(&cands, k);
    let mut h = Sha256::new();
    for (a, b, l) in &pairs {
        h.update(a.to_be_bytes());
        h.update(b.to_be_bytes());
        h.update([*l]);
    }
    let mine_pairs = Pairs { hash: hex(&h.finalize()), n: pairs.len() };
    s.send_json(&mine_pairs)?;
    let their_pairs: Pairs = s.recv_json()?;
    if their_pairs != mine_pairs {
        return partner("your results and your partner's did not agree, so nothing was shared");
    }

    let me = |p: &(u32, u32, u8)| if start { p.0 } else { p.1 };
    let other = |p: &(u32, u32, u8)| if start { p.1 } else { p.0 };
    let row_at = |pos: u32| order[pos as usize] as usize;
    if !plan.my_share.is_empty() {
        progress("Sending the columns you agreed to share");
        let shared = Shared {
            rows: pairs.iter().map(|p| (me(p), m.share.iter().map(|&c| table.rows[row_at(me(p))][c].clone()).collect())).collect(),
        };
        s.send_json(&shared)?;
    }
    let mut received: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    if !plan.their_share.is_empty() {
        let shared: Shared = s.recv_json()?;
        let expected: HashSet<u32> = pairs.iter().map(other).collect();
        for (pos, vals) in shared.rows {
            if !expected.contains(&pos) || vals.len() != plan.their_share.len() || received.insert(pos, vals).is_some() {
                return partner("your partner sent data for someone you don't share");
            }
        }
        if received.len() != expected.len() {
            return partner("your partner left out data for some people");
        }
    }
    let mut matches: Vec<Match> = pairs
        .iter()
        .map(|p| Match { row: row_at(me(p)), level: p.2 as usize, received: received.remove(&other(p)).unwrap_or_default() })
        .collect();
    matches.sort_by_key(|m| m.row);
    debug_assert!(matches.iter().all(|m| m.row < n));
    Ok(Outcome { matches, ambiguous })
}

/// The cascade: keys in order; at each key, a pair is accepted only when neither person is
/// already matched and each has exactly one candidate at that key. Ambiguous people fall
/// through to later keys.
pub fn resolve(cands: &[(u32, u32, u8)], levels: usize) -> (Vec<(u32, u32, u8)>, usize) {
    let (mut taken_a, mut taken_b) = (HashSet::new(), HashSet::new());
    let mut pairs = Vec::new();
    let mut ambiguous = HashSet::new();
    for level in 0..levels as u8 {
        let open: Vec<&(u32, u32, u8)> =
            cands.iter().filter(|c| c.2 == level && !taken_a.contains(&c.0) && !taken_b.contains(&c.1)).collect();
        let (mut ca, mut cb): (HashMap<u32, usize>, HashMap<u32, usize>) = (HashMap::new(), HashMap::new());
        for c in &open {
            *ca.entry(c.0).or_default() += 1;
            *cb.entry(c.1).or_default() += 1;
        }
        let mut accepted = Vec::new();
        for c in open {
            if ca[&c.0] == 1 && cb[&c.1] == 1 {
                accepted.push(*c);
            } else {
                ambiguous.insert((c.0, true));
                ambiguous.insert((c.1, false));
            }
        }
        for c in accepted {
            taken_a.insert(c.0);
            taken_b.insert(c.1);
            pairs.push(c);
        }
    }
    pairs.sort();
    let left = ambiguous.iter().filter(|(p, a)| if *a { !taken_a.contains(p) } else { !taken_b.contains(p) }).count();
    (pairs, left)
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn cascade_takes_first_key_and_skips_ambiguous() {
        let c = [(0, 0, 0), (1, 1, 0), (1, 2, 0), (1, 2, 1), (0, 5, 1)];
        let (p, amb) = resolve(&c, 2);
        assert_eq!(p, vec![(0, 0, 0), (1, 2, 1)]);
        assert_eq!(amb, 1);
    }
}
