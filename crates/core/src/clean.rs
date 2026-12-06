//! Standardization: both parties must turn the same person into the same key strings.
//! Each function returns None for a value that is missing, malformed or a known placeholder.
//! Changing any rule changes `VERSION`, which both sides compare before matching.

use unicode_normalization::UnicodeNormalization;

use crate::fields::Field;

pub const VERSION: u32 = 2;

/// Letters only (any script), accents removed, uppercase, generational suffixes dropped.
pub fn name(v: &str) -> Option<String> {
    let folded: String =
        v.nfkd().filter(|c| !unicode_normalization::char::is_combining_mark(*c)).collect::<String>().to_uppercase();
    let spaced: String = folded.chars().map(|c| if c.is_alphabetic() { c } else { ' ' }).collect();
    let s: String = spaced.split_whitespace().filter(|t| !matches!(*t, "JR" | "SR" | "II" | "III" | "IV")).collect();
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

fn month_name(t: &str) -> Option<u32> {
    const M: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let t = t.to_lowercase();
    (t.len() >= 3).then(|| M.iter().position(|m| t.starts_with(m)).map(|i| i as u32 + 1)).flatten()
}

/// Dates become YYYY-MM-DD. Accepts Y-M-D, M/D/Y (or D/M/Y when `day_first`), YYYYMMDD, month
/// names (4-Mar-1990, March 4, 1990), two-digit years, and a trailing time. `max_year` bounds
/// plausible birth years.
pub fn date(v: &str, max_year: i32, day_first: bool) -> Option<String> {
    let mut s = v.trim();
    if let Some((d, t)) = s.split_once(['T', ' ']) {
        if t.contains(':') {
            s = d;
        }
    }
    let parts: Vec<&str> = s.split(['-', '/', '.', ',', ' ']).filter(|p| !p.is_empty()).collect();
    let num = |p: &str| p.parse::<u32>().ok();
    let year = |p: &str| -> Option<i32> {
        let y = num(p)? as i32;
        match p.len() {
            4 => Some(y),
            2 => Some(if 2000 + y <= max_year { 2000 + y } else { 1900 + y }),
            _ => None,
        }
    };
    let (y, m, d) = match parts.as_slice() {
        [a] if a.len() == 8 && a.bytes().all(|b| b.is_ascii_digit()) => (a[..4].parse().ok()?, num(&a[4..6])?, num(&a[6..])?),
        [a, b, c] if a.len() == 4 => (year(a)?, num(b).or_else(|| month_name(b))?, num(c)?),
        [a, b, c] => match (month_name(a), month_name(b)) {
            (Some(m), _) => (year(c)?, m, num(b)?),
            (_, Some(m)) => (year(c)?, m, num(a)?),
            _ if day_first => (year(c)?, num(b)?, num(a)?),
            _ => (year(c)?, num(a)?, num(b)?),
        },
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

/// Whether a column of numeric dates is written day first: some value only makes sense that way
/// (25/03/1990) and none only makes sense month first (03/25/1990).
pub fn day_first<'a>(values: impl Iterator<Item = &'a str>) -> bool {
    let (mut day, mut month) = (0, 0);
    for v in values {
        let p: Vec<u32> = v.trim().split(['-', '/', '.']).filter_map(|p| p.parse().ok()).collect();
        if let [a, b, _] = p.as_slice() {
            if v.trim().len() >= 6 && *a <= 31 && *b <= 31 {
                day += usize::from(*a > 12 && *b <= 12);
                month += usize::from(*b > 12 && *a <= 12);
            }
        }
    }
    day > month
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
    let digits_only = t.bytes().all(|b| b.is_ascii_digit());
    // Spreadsheets drop leading zeros from ZIP codes stored as numbers (02134 -> 2134).
    let padded = match t.len() {
        3 | 4 if digits_only => format!("{t:0>5}"),
        8 if digits_only => format!("{t:0>9}"),
        _ => t.to_string(),
    };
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

pub fn field(f: Field, v: &str, max_year: i32, day_first: bool) -> Option<String> {
    match f {
        Field::First | Field::Last => name(v),
        Field::Dob => date(v, max_year, day_first),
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
        assert_eq!(name("Иван").as_deref(), Some("ИВАН"));
        assert_eq!(name("Šimek").as_deref(), Some("SIMEK"));
        assert_eq!(name("Kim V").as_deref(), Some("KIMV"));
        assert_eq!(name("unknown"), None);
        assert_eq!(name(" "), None);
    }

    #[test]
    fn dates() {
        for v in [
            "1990-03-04", "1990/3/4", "03/04/1990", "3/4/1990", "19900304", "1990-03-04T00:00:00", "3/4/1990 0:00",
            "4-Mar-1990", "March 4, 1990", "04 Mar 1990", "1990-Mar-04", "3/4/90",
        ] {
            assert_eq!(date(v, 2026, false).as_deref(), Some("1990-03-04"), "{v}");
        }
        assert_eq!(date("04/03/1990", 2026, true).as_deref(), Some("1990-03-04"));
        assert_eq!(date("3/4/15", 2026, false).as_deref(), Some("2015-03-04"));
        for v in ["1990-02-30", "1899-01-01", "1900-01-01", "2030-01-01", "04.1990", "", "13/01/1990", "Smarch 4, 1990"] {
            assert_eq!(date(v, 2026, false), None, "{v}");
        }
        assert_eq!(date("2000-02-29", 2026, false).as_deref(), Some("2000-02-29"));
    }

    #[test]
    fn day_first_is_detected_per_column() {
        assert!(day_first(["25/03/1990", "04/03/1990"].into_iter()));
        assert!(!day_first(["03/25/1990", "04/03/1990"].into_iter()));
        assert!(!day_first(["1990-03-04"].into_iter()));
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
        assert_eq!(zip("21341234").as_deref(), Some("02134"));
        assert_eq!(zip("20"), None);
        assert_eq!(zip("00000"), None);
        assert_eq!(email(" A.B@Example.org ").as_deref(), Some("a.b@example.org"));
        assert_eq!(email("nope"), None);
        assert_eq!(phone("+1 (202) 555-0143").as_deref(), Some("2025550143"));
        assert_eq!(phone("0123456789"), None);
    }
}
