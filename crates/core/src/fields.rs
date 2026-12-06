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

    fn header_names(self) -> &'static [&'static str] {
        match self {
            Field::First => &["first", "firstname", "given", "givenname", "fname", "forename"],
            Field::Last => &["last", "lastname", "surname", "familyname", "lname"],
            Field::Dob => &["dob", "birthdate", "dateofbirth", "birthday", "birth"],
            Field::Ssn => &["ssn", "social", "socialsecurity", "socialsecuritynumber", "ssnnumber", "ss"],
            Field::Zip => &["zip", "zipcode", "postal", "postalcode", "postcode"],
            Field::Email => &["email", "emailaddress", "mail"],
            Field::Phone => &["phone", "phonenumber", "telephone", "mobile", "cell", "tel"],
        }
    }
}

/// Matching keys, tried in this order; the first that matches wins. Only keys whose fields both
/// sides have are used. Every key here is strong enough that a partner cannot enumerate it and
/// rarely matches two different people.
pub const KEYS: &[&[Field]] = &[
    &[Field::Ssn],
    &[Field::Last, Field::First, Field::Dob],
    &[Field::First, Field::Dob, Field::Zip],
    &[Field::Last, Field::Dob, Field::Zip],
    &[Field::Email],
    &[Field::Phone],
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

/// Find each field's column from the header names.
pub fn detect(header: &[String]) -> BTreeMap<Field, usize> {
    let norm = |h: &str| h.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>();
    let mut out = BTreeMap::new();
    for f in Field::ALL {
        if let Some(i) = header.iter().position(|h| f.header_names().contains(&norm(h).as_str())) {
            if !out.values().any(|&v| v == i) {
                out.insert(f, i);
            }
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

/// Key values per row and key: `level || 0x1f || value || 0x1f || value ...`, so values of
/// different keys never collide. None where a field is missing or unusable.
pub fn key_values(keys: &[Vec<Field>], table: &Table, m: &Mapping, max_year: i32) -> Vec<Vec<Option<Vec<u8>>>> {
    table
        .rows
        .iter()
        .map(|row| {
            let clean: BTreeMap<Field, Option<String>> =
                m.fields.iter().map(|(f, &c)| (*f, clean::field(*f, &row[c], max_year))).collect();
            keys.iter()
                .enumerate()
                .map(|(level, key)| {
                    let mut out = vec![level as u8];
                    for f in key {
                        out.push(0x1f);
                        out.extend_from_slice(clean.get(f)?.as_ref()?.as_bytes());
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
    fn keys_follow_available_fields() {
        let have: BTreeSet<Field> = [Field::First, Field::Last, Field::Dob].into();
        assert_eq!(keys_for(&have), vec![vec![Field::Last, Field::First, Field::Dob]]);
        assert!(keys_for(&[Field::First].into()).is_empty());
    }
}
