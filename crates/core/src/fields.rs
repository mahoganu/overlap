//! Identity fields, finding them in a spreadsheet, and the fixed set of matching keys.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::clean;
use crate::csv::Table;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    First,
    Last,
    Dob,
    Ssn,
    Zip,
    Email,
    Phone,
}

impl Field {
    pub const ALL: [Field; 7] = [Field::First, Field::Last, Field::Dob, Field::Ssn, Field::Zip, Field::Email, Field::Phone];

    pub fn label(self) -> &'static str {
        match self {
            Field::First => "First name",
            Field::Last => "Last name",
            Field::Dob => "Date of birth",
            Field::Ssn => "Social Security number",
            Field::Zip => "ZIP code",
            Field::Email => "Email",
            Field::Phone => "Phone",
        }
    }
}

/// Matching keys, tried in this order; the first that matches wins. Only keys whose fields both
/// sides have are used. Email and phone are paired with first name because households share them.
pub const KEYS: &[&[Field]] = &[
    &[Field::Ssn],
    &[Field::Last, Field::First, Field::Dob],
    &[Field::First, Field::Dob, Field::Zip],
    &[Field::Last, Field::Dob, Field::Zip],
    &[Field::First, Field::Email],
    &[Field::First, Field::Phone],
];

pub fn keys_for(fields: &BTreeSet<Field>) -> Vec<Vec<Field>> {
    KEYS.iter().filter(|k| k.iter().all(|f| fields.contains(f))).map(|k| k.to_vec()).collect()
}

pub fn key_label(key: &[Field]) -> String {
    key.iter().map(|f| f.label()).collect::<Vec<_>>().join(" + ")
}

/// Which columns hold which fields, and which other columns this side shares.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mapping {
    pub fields: BTreeMap<Field, usize>,
    pub share: Vec<usize>,
}

/// Which field a header names, if any: "Client First Name", "DOB (MM/DD/YYYY)", "Zip/Postal",
/// "Cell Phone", "Social Security No." and so on, but not "Last Visit".
fn classify(header: &str) -> Option<Field> {
    let lower = header.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let joined: String = words.concat();
    let has = |w: &str| words.contains(&w);
    let named = has("name") || has("nm") || words.len() == 1;
    if has("dob") || joined.contains("birth") {
        Some(Field::Dob)
    } else if has("ssn") || joined.contains("socialsecurity") || has("social") || joined == "ss" || joined == "ssno" {
        Some(Field::Ssn)
    } else if joined.contains("zip") || joined.contains("postal") || joined.contains("postcode") {
        Some(Field::Zip)
    } else if joined.contains("email") || has("mail") {
        Some(Field::Email)
    } else if joined.contains("phone") || ["tel", "mobile", "cell"].iter().any(|w| has(w)) {
        Some(Field::Phone)
    } else if (has("first") && named) || has("given") || has("forename") || has("fname") || joined == "givenname" {
        Some(Field::First)
    } else if (has("last") && named) || has("surname") || has("family") || has("lname") {
        Some(Field::Last)
    } else {
        None
    }
}

/// Find each field's column from the header names (the first column that names it).
pub fn detect(header: &[String]) -> BTreeMap<Field, usize> {
    let mut out = BTreeMap::new();
    for (i, h) in header.iter().enumerate() {
        if let Some(f) = classify(h) {
            out.entry(f).or_insert(i);
        }
    }
    out
}

impl Mapping {
    pub fn check(&self, table: &Table) -> Result<()> {
        let n = table.header.len();
        if self.fields.is_empty() {
            return Err(Error::Usage("Choose at least one column that identifies people (for example a name or date of birth).".into()));
        }
        if self.fields.values().chain(&self.share).any(|&c| c >= n) {
            return Err(Error::Usage("A chosen column is not in the file.".into()));
        }
        if self.share.iter().any(|c| self.fields.values().any(|f| f == c)) {
            return Err(Error::Usage("A column used to identify people cannot also be shared.".into()));
        }
        Ok(())
    }
}

/// Each row's cleaned value of field `f` from column `c`; None where missing or unreadable.
pub fn clean_column(table: &Table, f: Field, c: usize, max_year: i32) -> Vec<Option<String>> {
    let day_first = f == Field::Dob && clean::day_first(table.rows.iter().map(|r| r[c].as_str()));
    table.rows.iter().map(|r| clean::field(f, &r[c], max_year, day_first)).collect()
}

/// For each mapped field, how many non-empty values couldn't be read.
pub fn unreadable(table: &Table, m: &Mapping, max_year: i32) -> Vec<(Field, usize)> {
    m.fields
        .iter()
        .map(|(f, &c)| {
            let cleaned = clean_column(table, *f, c, max_year);
            (*f, table.rows.iter().zip(&cleaned).filter(|(r, v)| v.is_none() && !r[c].trim().is_empty()).count())
        })
        .filter(|(_, n)| *n > 0)
        .collect()
}

/// Key values per row and key: `level || 0x1f || value || 0x1f || value ...`, so values of
/// different keys never collide. None where a field is missing or unusable.
pub fn key_values(keys: &[Vec<Field>], table: &Table, m: &Mapping, max_year: i32) -> Vec<Vec<Option<Vec<u8>>>> {
    let cleaned: BTreeMap<Field, Vec<Option<String>>> =
        m.fields.iter().map(|(f, &c)| (*f, clean_column(table, *f, c, max_year))).collect();
    (0..table.rows.len())
        .map(|row| {
            keys.iter()
                .enumerate()
                .map(|(level, key)| {
                    let mut out = vec![level as u8];
                    for f in key {
                        out.push(0x1f);
                        out.extend_from_slice(cleaned.get(f)?[row].as_ref()?.as_bytes());
                    }
                    Some(out)
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_headers() {
        let h: Vec<String> = ["Client ID", "First Name", "LAST_NAME", "Date of Birth", "SSN", "Zip Code", "Notes"]
            .iter().map(|s| s.to_string()).collect();
        let d = detect(&h);
        assert_eq!(d[&Field::First], 1);
        assert_eq!(d[&Field::Last], 2);
        assert_eq!(d[&Field::Dob], 3);
        assert_eq!(d[&Field::Ssn], 4);
        assert_eq!(d[&Field::Zip], 5);
        assert!(!d.contains_key(&Field::Email));
    }

    #[test]
    fn detects_real_world_headers() {
        for (h, f) in [
            ("DOB (MM/DD/YYYY)", Some(Field::Dob)), ("Patient DOB", Some(Field::Dob)), ("Birth Date", Some(Field::Dob)),
            ("Client First Name", Some(Field::First)), ("Given name", Some(Field::First)), ("Surname", Some(Field::Last)),
            ("Zip/Postal", Some(Field::Zip)), ("Cell Phone", Some(Field::Phone)), ("Tel", Some(Field::Phone)),
            ("Social Security No.", Some(Field::Ssn)), ("E-mail", Some(Field::Email)),
            ("Last Visit", None), ("First Visit", None), ("Case Manager", None), ("Program", None),
        ] {
            assert_eq!(classify(h), f, "{h}");
        }
    }

    #[test]
    fn keys_follow_available_fields() {
        let have: BTreeSet<Field> = [Field::First, Field::Last, Field::Dob].into();
        assert_eq!(keys_for(&have), vec![vec![Field::Last, Field::First, Field::Dob]]);
        assert!(keys_for(&[Field::First].into()).is_empty());
        assert!(keys_for(&[Field::Email, Field::Phone].into()).is_empty(), "email or phone alone can pair family members");
    }
}
