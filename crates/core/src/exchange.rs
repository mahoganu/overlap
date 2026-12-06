//! One exchange after the handshake: offers, consent, matching, shared columns.
//!
//! Matching: each side sends OPRF tags for every key of every row (one padded batch in a random
//! order per run) and its blinded values, and evaluates the other's blinded values with its own
//! key. Each side then holds its own view of every match, resolves the cascade, and both compare a
//! hash of the pair list. A side shares columns only for rows its own view matched.
//!
//! Large messages take turns (Start, then Join, then Start), so neither side is ever writing
//! while the other is too: through a relay, two simultaneous large writes would deadlock.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::clean;
use crate::csv::Table;
use crate::error::{partner, Error, Result};
use crate::fields::{key_values, keys_for, Field, Mapping};
use crate::ops::{self, Blind, Key, POINT, TAG};
use crate::session::{Channel, Role, Secure, MAX_MESSAGE};
use crate::util::{bucket, random_bytes, random_permutation};

pub const PROTOCOL: u32 = 2;
/// Each side's row count is rounded up to a power of two, at least this large.
pub const MIN_BUCKET: usize = 1024;
/// The largest list either side may bring. It keeps the matching message (48 bytes per row and key,
/// up to 6 keys) under the session's message limit, and limits how many guesses a dishonest
/// partner can test in one exchange.
pub const MAX_BUCKET: usize = 1 << 21;
const _: () = assert!(MAX_BUCKET * crate::fields::KEYS.len() * (TAG + POINT) <= MAX_MESSAGE);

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
        return Err(Error::Usage(format!("Overlap handles up to {MAX_BUCKET} rows per file. Split the file and run it in parts.")));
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
    hash: [u8; 32],
    n: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Shared {
    rows: Vec<(u32, Vec<String>)>,
}

/// This side's half of round 1: its key, the slot order, and the message to send.
struct Prepared<'a> {
    key: Key,
    /// order[slot] = the row in that slot; slots from the row count on are padding.
    order: Vec<u32>,
    /// (slot * keys + level, value) for every real value, and its blinding state.
    real: Vec<(usize, &'a [u8])>,
    blinds: Vec<Blind>,
    msg: Vec<u8>,
}

fn prepare<'a>(rows: &'a [Vec<Option<Vec<u8>>>], k: usize, r: usize) -> Result<Prepared<'a>> {
    let order = random_permutation(r);
    let mut real = Vec::new();
    for (slot, &row) in order.iter().enumerate() {
        if let Some(values) = rows.get(row as usize) {
            for (level, v) in values.iter().enumerate() {
                if let Some(v) = v {
                    real.push((slot * k + level, v.as_slice()));
                }
            }
        }
    }
    let key = ops::new_key();
    let values: Vec<&[u8]> = real.iter().map(|(_, v)| *v).collect();
    // Tags: real ones where there is a value, random bytes elsewhere.
    let mut msg = vec![0u8; r * k * (TAG + POINT)];
    for chunk in msg[..r * k * TAG].chunks_mut(TAG) {
        chunk.copy_from_slice(&random_bytes::<TAG>());
    }
    for ((i, _), t) in real.iter().zip(ops::evaluate(&key, &values)?) {
        msg[i * TAG..(i + 1) * TAG].copy_from_slice(&t);
    }
    // Blinded points for every slot, so missing values and padding look the same as real ones.
    let pad = random_bytes::<32>();
    let mut all: Vec<&[u8]> = vec![&pad; r * k];
    for (i, v) in &real {
        all[*i] = v;
    }
    let mut blinds = Vec::with_capacity(real.len());
    let mut next_real = real.iter().map(|(i, _)| *i).peekable();
    for (i, (state, point)) in ops::blind(&all)?.into_iter().enumerate() {
        msg[r * k * TAG + i * POINT..r * k * TAG + (i + 1) * POINT].copy_from_slice(&point);
        if next_real.peek() == Some(&i) {
            next_real.next();
            blinds.push(state);
        }
    }
    Ok(Prepared { key, order, real, blinds, msg })
}

fn check(len: usize, want: usize) -> Result<()> {
    if len == want { Ok(()) } else { partner("your partner's list had the wrong size") }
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
    let (r, rp) = (plan.my_bucket, plan.their_bucket);
    let start = s.role() == Role::Start;

    progress("Preparing your list");
    let mut mine = prepare(&rows, k, r)?;
    let msg = std::mem::take(&mut mine.msg);

    // Round 1, taking turns: Start sends; Join answers and sends; Start answers.
    progress("Exchanging scrambled lists");
    let (theirs, my_answers) = if start {
        s.send(&msg)?;
        drop(msg);
        let theirs = s.recv()?;
        check(theirs.len(), rp * k * (TAG + POINT))?;
        let my_answers = s.recv()?;
        check(my_answers.len(), r * k * POINT)?;
        s.send(&ops::answer(&mine.key, &theirs[rp * k * TAG..])?)?;
        (theirs, my_answers)
    } else {
        let theirs = s.recv()?;
        check(theirs.len(), rp * k * (TAG + POINT))?;
        let answers = ops::answer(&mine.key, &theirs[rp * k * TAG..])?;
        s.send(&msg)?;
        drop(msg);
        s.send(&answers)?;
        let my_answers = s.recv()?;
        check(my_answers.len(), r * k * POINT)?;
        (theirs, my_answers)
    };

    progress("Finding the people you share");
    let items: Vec<(&[u8], &Blind, &[u8])> = mine
        .real
        .iter()
        .zip(&mine.blinds)
        .map(|((i, v), b)| (*v, b, &my_answers[i * POINT..(i + 1) * POINT]))
        .collect();
    let their_tags_for_mine = ops::finalize(&items)?;
    let mut index: HashMap<&[u8], Vec<u32>> = HashMap::new();
    for (slot, t) in theirs[..rp * k * TAG].chunks(TAG).enumerate() {
        index.entry(t).or_default().push(slot as u32);
    }
    // Candidates as (start-side slot, join-side slot, level).
    let mut cands = Vec::new();
    for ((i, _), t) in mine.real.iter().zip(&their_tags_for_mine) {
        let (j, level) = ((i / k) as u32, i % k);
        for &ps in index.get(t.as_slice()).into_iter().flatten() {
            if ps as usize % k == level {
                let pj = ps / k as u32;
                cands.push(if start { (j, pj, level as u8) } else { (pj, j, level as u8) });
            }
        }
    }
    drop(index);
    let (pairs, ambiguous) = resolve(&cands, k);
    let mut h = Sha256::new();
    for (a, b, l) in &pairs {
        h.update(a.to_be_bytes());
        h.update(b.to_be_bytes());
        h.update([*l]);
    }
    let mine_pairs = Pairs { hash: h.finalize().into(), n: pairs.len() };
    s.send_json(&mine_pairs)?;
    let their_pairs: Pairs = s.recv_json()?;
    if their_pairs != mine_pairs {
        return partner("your results and your partner's did not agree, so nothing was shared");
    }

    // Shared columns, also taking turns: Start's first, then Join's.
    let me = |p: &(u32, u32, u8)| if start { p.0 } else { p.1 };
    let other = |p: &(u32, u32, u8)| if start { p.1 } else { p.0 };
    let row_at = |slot: u32| mine.order[slot as usize] as usize;
    let send_mine = |s: &mut Secure<C>| -> Result<()> {
        if plan.my_share.is_empty() {
            return Ok(());
        }
        progress("Sending the columns you agreed to share");
        let rows = pairs.iter().map(|p| (me(p), m.share.iter().map(|&c| table.rows[row_at(me(p))][c].clone()).collect())).collect();
        s.send_json(&Shared { rows })
    };
    let recv_theirs = |s: &mut Secure<C>| -> Result<BTreeMap<u32, Vec<String>>> {
        let mut received = BTreeMap::new();
        if plan.their_share.is_empty() {
            return Ok(received);
        }
        let shared: Shared = s.recv_json()?;
        let expected: HashSet<u32> = pairs.iter().map(other).collect();
        for (slot, vals) in shared.rows {
            if !expected.contains(&slot) || vals.len() != plan.their_share.len() || received.insert(slot, vals).is_some() {
                return partner("your partner sent data for someone you don't share");
            }
        }
        if received.len() != expected.len() {
            return partner("your partner left out data for some people");
        }
        Ok(received)
    };
    let mut received = if start {
        send_mine(s)?;
        recv_theirs(s)?
    } else {
        let received = recv_theirs(s)?;
        send_mine(s)?;
        received
    };
    let mut matches: Vec<Match> = pairs
        .iter()
        .map(|p| Match { row: row_at(me(p)), level: p.2 as usize, received: received.remove(&other(p)).unwrap_or_default() })
        .collect();
    matches.sort_by_key(|m| m.row);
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
