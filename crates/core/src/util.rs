//! Small helpers: randomness, encodings, padding sizes.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand_core::{OsRng, RngCore};

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    OsRng.fill_bytes(&mut b);
    b
}

pub fn hex(b: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push(H[(x >> 4) as usize] as char);
        s.push(H[(x & 15) as usize] as char);
    }
    s
}

pub fn b64u(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

pub fn from_b64u(s: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s.trim()).ok()
}

/// Uniform Fisher-Yates permutation of 0..n from the OS CSPRNG.
pub fn random_permutation(n: usize) -> Vec<u32> {
    let mut p: Vec<u32> = (0..n as u32).collect();
    for i in (1..n).rev() {
        let bound = (i + 1) as u64;
        let zone = u64::MAX - (u64::MAX % bound);
        let j = loop {
            let x = OsRng.next_u64();
            if x < zone {
                break (x % bound) as usize;
            }
        };
        p.swap(i, j);
    }
    p
}

/// Smallest power of two at least `max(n, min)`.
pub fn bucket(n: usize, min: usize) -> usize {
    n.max(min).max(1).next_power_of_two()
}

/// Padmé (Nikitin et al., PoPETs 2019): pads a length so its size class leaks O(log log n) bits.
pub fn padme(n: usize) -> usize {
    if n < 2 {
        return n;
    }
    let e = usize::BITS - 1 - n.leading_zeros();
    let s = (u32::BITS - e.leading_zeros()) as u32;
    let last_bits = e - s;
    let mask = (1usize << last_bits) - 1;
    (n + mask) & !mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padme_matches_reference_values() {
        // E = floor(log2 n), S = floor(log2 E) + 1, round up to a multiple of 2^(E - S).
        for (n, want) in [(1, 1), (3, 3), (9, 10), (100, 104), (1000, 1024), (1025, 1088), (70_000, 71_680)] {
            assert_eq!(padme(n), want, "padme({n})");
        }
        for n in 2..5000 {
            assert!(padme(n) >= n);
        }
    }

    #[test]
    fn permutation_is_a_permutation() {
        let mut p = random_permutation(1000);
        p.sort();
        assert_eq!(p, (0..1000).collect::<Vec<u32>>());
    }

    #[test]
    fn bucket_rounds_up() {
        assert_eq!(bucket(0, 1024), 1024);
        assert_eq!(bucket(1025, 1024), 2048);
        assert_eq!(bucket(5, 1), 8);
    }
}
