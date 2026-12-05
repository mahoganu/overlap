//! One exchange, start to finish, for one party.
//!
//! Match mode: each side sends OPRF tags for every key of every row (one padded batch, shuffled
//! per run) and its blinded values; each evaluates the other's blinded values with its own key.
//! Each side then holds its own view of every match, resolves the cascade, and both compare a hash
//! of the pair list. Payload goes only to rows a side resolved itself, so a partner cannot obtain
//! payload for a row whose key value it does not hold.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::clean;
use crate::csv::Table;
use crate::error::{protocol, Error, Result};
use crate::keys::{self, Columns};
use crate::mailbox::{Backend, Env};
use crate::ops::{self, Op, OpRequest, Pool, POINT, TAG};
use crate::session::{connect, ConnectOptions, Secrets, Session};
use crate::terms::{key_name, Mode, Role, Terms};
use crate::util::{bucket, hex, random_bytes, random_permutation};

/// Largest row bucket a partner may declare.
pub const MAX_BUCKET: usize = 1 << 24;

pub struct Party<'a> {
    pub role: Role,
    pub terms: &'a Terms,
    pub table: &'a Table,
    pub columns: &'a Columns,
    /// Latest plausible birth year (normally the current year).
    pub max_year: i32,
}

pub struct RunOptions {
    pub timeout_ms: u64,
    pub idle_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// This party's row (0-based data row).
    pub row: usize,
    /// The key that matched, as an index into `terms.keys`.
    pub level: usize,
    /// Values the partner sent for this match, in the order of its send labels.
    pub received: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub rows: usize,
    pub bucket: usize,
    pub partner_bucket: usize,
    pub missing_by_key: Vec<usize>,
    pub matched_by_key: Vec<usize>,
    /// Rows left unmatched at a key because a value matched more than one row.
    pub ambiguous: usize,
    pub rows_sent: usize,
    pub pair_hash: String,
}

pub struct Outcome {
    pub matches: Vec<Match>,
    pub count: Option<u64>,
    pub stats: Stats,
    /// Store this secret once `run` returns: the partner has confirmed the run.
    pub next_secret: [u8; 32],
    pub used_previous: bool,
}

impl std::fmt::Debug for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outcome")
            .field("matches", &self.matches.len())
            .field("count", &self.count)
            .field("stats", &self.stats)
            .field("used_previous", &self.used_previous)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TermsMsg {
    terms: String,
    standardization: u32,
    bucket: usize,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct PairsMsg {
    hash: String,
    n: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PayloadMsg {
    rows: Vec<(u32, Vec<String>)>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct DoneMsg {
    done: bool,
    count: Option<u64>,
}

pub async fn run<B: Backend, E: Env, P: Pool>(
    party: &Party<'_>,
    secrets: &Secrets,
    backend: &B,
    env: &E,
    pool: &P,
    opts: &RunOptions,
) -> Result<Outcome> {
    let terms = party.terms;
    terms.validate()?;
    party.columns.check(terms, party.table, party.role)?;
    let keyed = keys::build(terms, party.table, party.columns, party.max_year);
    let n = party.table.rows.len();
    let r = bucket(n, terms.min_bucket as usize);
    if r > MAX_BUCKET {
        return Err(Error::Usage(format!("the file has more than {MAX_BUCKET} rows")));
    }

    let mut s = connect(backend, env, secrets, &ConnectOptions { role: party.role, timeout_ms: opts.timeout_ms, idle_ms: opts.idle_ms }).await?;

    env.status("comparing terms");
    s.send_json(&TermsMsg { terms: terms.canonical(), standardization: clean::VERSION, bucket: r }).await?;
    let pt: TermsMsg = s.recv_json(env).await?;
    if pt.terms != terms.canonical() {
        return protocol("your partner's terms differ from yours; agree on the same terms and run again");
    }
    if pt.standardization != clean::VERSION {
        return protocol("your partner cleans values differently (another version); both sides must update");
    }
    if pt.bucket == 0 || pt.bucket > MAX_BUCKET || !pt.bucket.is_power_of_two() || pt.bucket < terms.min_bucket as usize {
        return protocol("your partner declared an invalid size");
    }
    let mut stats = Stats { rows: n, bucket: r, partner_bucket: pt.bucket, missing_by_key: keyed.missing.clone(), ..Default::default() };

    let (matches, count) = match terms.mode {
        Mode::Match => {
            let m = match_rounds(party, &keyed.keys, r, pt.bucket, &mut s, env, pool, &mut stats).await?;
            (m, None)
        }
        Mode::Count => (vec![], Some(count_round(&keyed.keys, r, pt.bucket, &mut s, env, pool).await?)),
    };

    s.send_json(&DoneMsg { done: true, count }).await?;
    let done: DoneMsg = s.recv_json(env).await?;
    if done != (DoneMsg { done: true, count }) {
        return protocol("your partner computed a different count");
    }
    let next_secret = s.next_secret;
    let used_previous = s.used_previous;
    s.close().await?;
    env.status("done");
    Ok(Outcome { matches, count, stats, next_secret, used_previous })
}

#[allow(clippy::too_many_arguments)]
async fn match_rounds<S: crate::mailbox::Store, E: Env, P: Pool>(
    party: &Party<'_>,
    rows: &[Vec<Option<Vec<u8>>>],
    r: usize,
    rp: usize,
    s: &mut Session<S>,
    env: &E,
    pool: &P,
    stats: &mut Stats,
) -> Result<Vec<Match>> {
    let k = party.terms.keys.len();
    let n = rows.len();
    // order[j] = the row shown at position j; positions past n are padding.
    let order = random_permutation(r);
    let mut pos_of_row = vec![0u32; n];
    let mut slot_inputs: Vec<Vec<u8>> = Vec::with_capacity(r * k);
    let mut real: Vec<bool> = Vec::with_capacity(r * k);
    for (j, &row) in order.iter().enumerate() {
        let row = row as usize;
        if row < n {
            pos_of_row[row] = j as u32;
        }
        for level in 0..k {
            match rows.get(row).and_then(|kr| kr[level].clone()) {
                Some(v) => {
                    slot_inputs.push(v);
                    real.push(true);
                }
                None => {
                    slot_inputs.push(random_bytes::<32>().to_vec());
                    real.push(false);
                }
            }
        }
    }

    env.status("computing tags");
    let key = ops::new_oprf_key();
    let real_idx: Vec<usize> = (0..r * k).filter(|&i| real[i]).collect();
    let evaluated = pool
        .run(OpRequest { inputs: real_idx.iter().map(|&i| slot_inputs[i].clone()).collect(), ..OpRequest::new(Op::Evaluate, &key) })
        .await?
        .out;
    let mut tags = vec![0u8; r * k * TAG];
    for i in 0..r * k {
        tags[i * TAG..(i + 1) * TAG].copy_from_slice(&random_bytes::<16>());
    }
    for (t, &i) in evaluated.iter().zip(&real_idx) {
        tags[i * TAG..(i + 1) * TAG].copy_from_slice(t);
    }
    let blinded = pool.run(OpRequest { inputs: slot_inputs.clone(), ..OpRequest::new(Op::Blind, &[]) }).await?;

    env.status("sending tags");
    let mut msg = tags;
    for b in &blinded.out {
        msg.extend_from_slice(b);
    }
    s.send(&msg).await?;
    let theirs = s.recv(env).await?;
    if theirs.len() != rp * k * (TAG + POINT) {
        return protocol("your partner's tag message has the wrong size");
    }
    let (their_tags, their_blinded) = theirs.split_at(rp * k * TAG);

    env.status("answering your partner");
    let answered = pool
        .run(OpRequest { points: their_blinded.chunks(POINT).map(<[u8]>::to_vec).collect(), ..OpRequest::new(Op::BlindEvaluate, &key) })
        .await?;
    s.send(&answered.out.concat()).await?;
    let my_evals = s.recv(env).await?;
    if my_evals.len() != r * k * POINT {
        return protocol("your partner's answer has the wrong size");
    }

    env.status("finding matches");
    let fin = pool
        .run(OpRequest {
            inputs: real_idx.iter().map(|&i| slot_inputs[i].clone()).collect(),
            blinds: real_idx.iter().map(|&i| blinded.blinds[i].clone()).collect(),
            points: real_idx.iter().map(|&i| my_evals[i * POINT..(i + 1) * POINT].to_vec()).collect(),
            ..OpRequest::new(Op::Finalize, &[])
        })
        .await?
        .out;
    let mut index: HashMap<&[u8], Vec<u32>> = HashMap::new();
    for (slot, t) in their_tags.chunks(TAG).enumerate() {
        index.entry(t).or_default().push(slot as u32);
    }
    // Candidates as (inviter position, acceptor position, level).
    let mut cands: Vec<(u32, u32, u8)> = Vec::new();
    for (t, &i) in fin.iter().zip(&real_idx) {
        let (j, level) = ((i / k) as u32, i % k);
        if let Some(slots) = index.get(t.as_slice()) {
            for &ps in slots {
                if ps as usize % k == level {
                    let pj = ps / k as u32;
                    cands.push(match party.role {
                        Role::Inviter => (j, pj, level as u8),
                        Role::Acceptor => (pj, j, level as u8),
                    });
                }
            }
        }
    }
    let (pairs, ambiguous) = resolve(&cands, k);
    stats.ambiguous = ambiguous;
    stats.matched_by_key = (0..k).map(|l| pairs.iter().filter(|p| p.2 as usize == l).count()).collect();
    let mut h = Sha256::new();
    for (a, b, l) in &pairs {
        h.update(a.to_be_bytes());
        h.update(b.to_be_bytes());
        h.update([*l]);
    }
    stats.pair_hash = hex(&h.finalize());
    s.send_json(&PairsMsg { hash: stats.pair_hash.clone(), n: pairs.len() }).await?;
    let p: PairsMsg = s.recv_json(env).await?;
    if p != (PairsMsg { hash: stats.pair_hash.clone(), n: pairs.len() }) {
        return protocol(
            "your view of the matches and your partner's differ; no payload was sent. \
             Their software may be faulty or dishonest",
        );
    }

    // my position -> (partner position, level)
    type Pick = fn(&(u32, u32, u8)) -> u32;
    let (mine, other): (Pick, Pick) = match party.role {
        Role::Inviter => (|p| p.0, |p| p.1),
        Role::Acceptor => (|p| p.1, |p| p.0),
    };
    let row_at = |pos: u32| order[pos as usize] as usize;

    let labels = party.terms.send.by(party.role);
    if !labels.is_empty() {
        env.status("sending agreed columns");
        let cols: Vec<usize> = labels
            .iter()
            .map(|l| party.table.column(&party.columns.send[l]).expect("checked"))
            .collect();
        let rows_out: Vec<(u32, Vec<String>)> = pairs
            .iter()
            .map(|p| (mine(p), cols.iter().map(|&c| party.table.rows[row_at(mine(p))][c].clone()).collect()))
            .collect();
        stats.rows_sent = rows_out.len();
        s.send_json(&PayloadMsg { rows: rows_out }).await?;
    }
    let their_labels = party.terms.send.by(party.role.other());
    let mut received: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    if !their_labels.is_empty() {
        let pm: PayloadMsg = s.recv_json(env).await?;
        let expected: HashSet<u32> = pairs.iter().map(other).collect();
        for (pos, vals) in pm.rows {
            if !expected.contains(&pos) || vals.len() != their_labels.len() || received.insert(pos, vals).is_some() {
                return protocol("your partner sent columns for a row that is not a match");
            }
        }
        if received.len() != expected.len() {
            return protocol("your partner left out columns for some matches");
        }
    }

    let mut matches: Vec<Match> = pairs
        .iter()
        .map(|p| Match {
            row: row_at(mine(p)),
            level: p.2 as usize,
            received: received.remove(&other(p)).unwrap_or_default(),
        })
        .collect();
    matches.sort_by_key(|m| m.row);
    debug_assert!(matches.iter().all(|m| m.row < pos_of_row.len()));
    Ok(matches)
}

/// The cascade: keys in order; at each key, a pair is accepted only when neither row is taken
/// and each row has exactly one candidate at that key. Ambiguous rows fall through to later keys.
pub fn resolve(cands: &[(u32, u32, u8)], levels: usize) -> (Vec<(u32, u32, u8)>, usize) {
    let mut taken_i = HashSet::new();
    let mut taken_a = HashSet::new();
    let mut pairs = Vec::new();
    let mut ambiguous = HashSet::new();
    for level in 0..levels as u8 {
        let open: Vec<&(u32, u32, u8)> = cands
            .iter()
            .filter(|c| c.2 == level && !taken_i.contains(&c.0) && !taken_a.contains(&c.1))
            .collect();
        let mut ci: HashMap<u32, usize> = HashMap::new();
        let mut ca: HashMap<u32, usize> = HashMap::new();
        for c in &open {
            *ci.entry(c.0).or_default() += 1;
            *ca.entry(c.1).or_default() += 1;
        }
        let mut accepted = Vec::new();
        for c in open {
            if ci[&c.0] == 1 && ca[&c.1] == 1 {
                accepted.push(*c);
            } else {
                ambiguous.insert((c.0, true));
                ambiguous.insert((c.1, false));
            }
        }
        for c in accepted {
            taken_i.insert(c.0);
            taken_a.insert(c.1);
            pairs.push(c);
        }
    }
    pairs.sort();
    let still_ambiguous = ambiguous
        .iter()
        .filter(|(p, inviter)| if *inviter { !taken_i.contains(p) } else { !taken_a.contains(p) })
        .count();
    (pairs, still_ambiguous)
}

/// Count-only: a shuffled commutative double-blind set over one key. Each side learns how many
/// distinct values the two sets share, and not which.
async fn count_round<S: crate::mailbox::Store, E: Env, P: Pool>(
    rows: &[Vec<Option<Vec<u8>>>],
    r: usize,
    rp: usize,
    s: &mut Session<S>,
    env: &E,
    pool: &P,
) -> Result<u64> {
    env.status("computing blinded values");
    let mut values: Vec<Vec<u8>> = rows.iter().filter_map(|kr| kr[0].clone()).collect::<HashSet<_>>().into_iter().collect();
    let perm = random_permutation(values.len());
    values = perm.iter().map(|&i| values[i as usize].clone()).collect();
    let a = ops::new_scalar();
    let mut mine = pool.run(OpRequest { inputs: values, ..OpRequest::new(Op::HashMul, &a) }).await?.out;
    while mine.len() < r {
        mine.push(ops::random_point());
    }
    let perm = random_permutation(r);
    let mine: Vec<u8> = perm.iter().flat_map(|&i| mine[i as usize].clone()).collect();
    s.send(&mine).await?;
    let theirs = s.recv(env).await?;
    if theirs.len() != rp * POINT {
        return protocol("your partner's set has the wrong size");
    }
    let theirs_a = pool
        .run(OpRequest { points: theirs.chunks(POINT).map(<[u8]>::to_vec).collect(), ..OpRequest::new(Op::Mul, &a) })
        .await?
        .out;
    let perm = random_permutation(rp);
    s.send(&perm.iter().flat_map(|&i| theirs_a[i as usize].clone()).collect::<Vec<u8>>()).await?;
    let mine_b = s.recv(env).await?;
    if mine_b.len() != r * POINT {
        return protocol("your partner's answer has the wrong size");
    }
    let set: HashSet<&[u8]> = theirs_a.iter().map(Vec::as_slice).collect();
    Ok(mine_b.chunks(POINT).filter(|p| set.contains(p)).count() as u64)
}

pub fn level_name(terms: &Terms, level: usize) -> String {
    key_name(&terms.keys[level])
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn cascade_takes_first_key_and_skips_ambiguous() {
        // Row i0 matches a0 at level 0; i1 matches a1 and a2 at level 0 (ambiguous) and a2 at level 1.
        let c = [(0, 0, 0), (1, 1, 0), (1, 2, 0), (1, 2, 1), (0, 5, 1)];
        let (p, amb) = resolve(&c, 2);
        assert_eq!(p, vec![(0, 0, 0), (1, 2, 1)]);
        assert_eq!(amb, 1); // a1 stayed unmatched because of the ambiguity
    }
}
