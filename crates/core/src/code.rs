//! The code people read to each other: `<room>-<word>-<word>`, for example `4127-acorn-wiry`.
//! The relay sees only the room number. The two words (about 20.7 bits) protect the session
//! through SPAKE2: an attacker gets one online guess, and a wrong guess ends the session.

use rand_core::{OsRng, RngCore};

const WORDS_TXT: &str = include_str!("words.txt");

pub fn words() -> Vec<&'static str> {
    WORDS_TXT.lines().map(str::trim).filter(|w| !w.is_empty()).collect()
}

/// A new code for a room the relay assigned.
pub fn new_code(room: u32) -> String {
    let w = words();
    let pick = || w[(OsRng.next_u64() % w.len() as u64) as usize];
    format!("{room}-{}-{}", pick(), pick())
}

/// Normalize what someone typed: spaces or dashes between parts, any case. Returns
/// (room, canonical code), or None when it does not look like a code.
pub fn parse(input: &str) -> Option<(u32, String)> {
    let parts: Vec<String> = input
        .split(|c: char| c == '-' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .map(|p| p.to_lowercase())
        .collect();
    let [room, a, b] = parts.as_slice() else { return None };
    let room: u32 = room.parse().ok().filter(|r| (1..100_000).contains(r))?;
    let w = words();
    (w.contains(&a.as_str()) && w.contains(&b.as_str())).then(|| (room, format!("{room}-{a}-{b}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_is_the_eff_short_list() {
        let w = words();
        assert_eq!(w.len(), 1296);
        assert!(w.iter().all(|x| x.chars().all(|c| c.is_ascii_lowercase())));
    }

    #[test]
    fn codes_round_trip_and_normalize() {
        let c = new_code(4127);
        assert_eq!(parse(&c), Some((4127, c.clone())));
        assert_eq!(parse("  4127 ACORN  wiry "), Some((4127, "4127-acorn-wiry".into())));
        assert_eq!(parse("4127-acorn"), None);
        assert_eq!(parse("4127-acorn-notaword"), None);
        assert_eq!(parse("0-acorn-wiry"), None);
    }
}
