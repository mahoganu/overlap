//! Standardization: both parties must turn the same person into the same key strings.
//! Each function returns None for a value that is missing, malformed or a known placeholder.
//! Changing any rule changes `VERSION`, which both sides compare before matching.

use unicode_normalization::UnicodeNormalization;

use crate::fields::Field;

pub const VERSION: u32 = 1;

pub fn name(v: &str) -> Option<String> {
    let folded: String = v
        .nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect::<String>()
        .to_uppercase();
    let spaced: String = folded.chars().map(|c| if c.is_ascii_uppercase() { c } else { ' ' }).collect();
    let s: String = spaced
        .split_whitespace()
        .filter(|t| !matches!(*t, "JR" | "SR" | "II" | "III" | "IV" | "V"))
        .collect();
    if s.is_empty() || matches!(s.as_str(), "UNKNOWN" | "NONE" | "NULL" | "NA" | "TEST") {
        None
    } else {
        Some(s)
    }
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// Dates become YYYY-MM-DD. Accepts Y-M-D (with - / or .), M/D/Y and YYYYMMDD; day-first input
/// is not accepted, so 03/04/1990 is March 4. `max_year` bounds plausible birth years.
pub fn date(v: &str, max_year: i32) -> Option<String> {
    let s = v.trim();
    let s = s.split(['T', ' ']).next().unwrap_or("");
    let nums: Vec<&str> = s.split(['-', '/', '.']).collect();
    let (y, m, d): (i32, u32, u32) = match nums.as_slice() {
        [a, b, c] if a.len() == 4 => (a.parse().ok()?, b.parse().ok()?, c.parse().ok()?),
        [a, b, c] if c.len() == 4 && a.len() <= 2 && b.len() <= 2 => {
            (c.parse().ok()?, a.parse().ok()?, b.parse().ok()?)
        }
        [a] if a.len() == 8 && a.bytes().all(|b| b.is_ascii_digit()) => {
            (a[..4].parse().ok()?, a[4..6].parse().ok()?, a[6..].parse().ok()?)
        }
        _ => return None,
    };
    if !(1900..=max_year).contains(&y) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    if m == 1 && d == 1 && (y == 1900 || y == 1901) {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// Nine digits that could be a real SSN; known placeholders and invalid ranges are None.
pub fn ssn(v: &str) -> Option<String> {
    let mut d: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
    // Spreadsheets drop leading zeros from SSNs stored as numbers.
    if (7..9).contains(&d.len()) && v.trim().bytes().all(|b| b.is_ascii_digit()) {
        d = format!("{d:0>9}");
    }
    if d.len() != 9 {
        return None;
    }
    let (area, group, serial) = (&d[..3], &d[3..5], &d[5..]);
    if area == "000" || area == "666" || area.starts_with('9') || group == "00" || serial == "0000" {
        return None;
    }
    let first = d.as_bytes()[0];
    if d.bytes().all(|b| b == first) || matches!(d.as_str(), "123456789" | "078051120" | "219099999") {
        return None;
    }
    Some(d)
}

pub fn zip(v: &str) -> Option<String> {
    let t = v.trim();
    // Spreadsheets drop leading zeros from ZIP codes stored as numbers (02134 -> 2134).
    let padded = if (3..5).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_digit()) { format!("{t:0>5}") } else { t.to_string() };
    let s = padded.as_str();
    let digits = s.replace('-', "");
    let ok = (s.len() == 5 || s.len() == 9 || (s.len() == 10 && s.as_bytes()[5] == b'-'))
        && digits.bytes().all(|b| b.is_ascii_digit());
    let z = &digits.get(..5)?;
    (ok && *z != "00000").then(|| z.to_string())
}

pub fn email(v: &str) -> Option<String> {
    let s = v.trim().to_lowercase();
    let (user, host) = s.split_once('@')?;
    let ok = !user.is_empty()
        && host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !s.chars().any(char::is_whitespace)
        && !host.contains('@');
    ok.then_some(s)
}

pub fn phone(v: &str) -> Option<String> {
    let mut d: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() == 11 && d.starts_with('1') {
        d.remove(0);
    }
    let first = *d.as_bytes().first()?;
    if d.len() != 10 || first == b'0' || first == b'1' || d.bytes().all(|b| b == first) {
        return None;
    }
    Some(d)
}

pub fn field(f: Field, v: &str, max_year: i32) -> Option<String> {
    match f {
        Field::First | Field::Last => name(v),
        Field::Dob => date(v, max_year),
        Field::Ssn => ssn(v),
        Field::Zip => zip(v),
        Field::Email => email(v),
        Field::Phone => phone(v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(name("  José-María O'Neil Jr. ").as_deref(), Some("JOSEMARIAONEIL"));
        assert_eq!(name("Mary Ann"), name("MARYANN"));
        assert_eq!(name("unknown"), None);
        assert_eq!(name(" "), None);
    }

    #[test]
    fn dates() {
        for v in ["1990-03-04", "1990/3/4", "03/04/1990", "3/4/1990", "19900304", "1990-03-04T00:00:00"] {
            assert_eq!(date(v, 2026).as_deref(), Some("1990-03-04"), "{v}");
        }
        for v in ["1990-02-30", "1899-01-01", "1900-01-01", "2030-01-01", "04.1990", "", "13/01/1990"] {
            assert_eq!(date(v, 2026), None, "{v}");
        }
        assert_eq!(date("2000-02-29", 2026).as_deref(), Some("2000-02-29"));
    }

    #[test]
    fn ssns() {
        assert_eq!(ssn("123-45-6788").as_deref(), Some("123456788"));
        assert_eq!(ssn("12345678").as_deref(), Some("012345678"));
        for v in ["000-12-3456", "666-12-3456", "912-34-5678", "123-00-4567", "123-45-0000", "111-11-1111", "123456789", "12345"] {
            assert_eq!(ssn(v), None, "{v}");
        }
    }

    #[test]
    fn others() {
        assert_eq!(zip("20001-1234").as_deref(), Some("20001"));
        assert_eq!(zip("200011234").as_deref(), Some("20001"));
        assert_eq!(zip("2134").as_deref(), Some("02134"));
        assert_eq!(zip("20"), None);
        assert_eq!(zip("00000"), None);
        assert_eq!(email(" A.B@Example.org ").as_deref(), Some("a.b@example.org"));
        assert_eq!(email("nope"), None);
        assert_eq!(phone("+1 (202) 555-0143").as_deref(), Some("2025550143"));
        assert_eq!(phone("0123456789"), None);
    }
}
