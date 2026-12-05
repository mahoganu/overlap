//! Linkage key strings per row: one slot per key in cascade order, None where a field is missing.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::clean;
use crate::csv::Table;
use crate::error::{usage, Result};
use crate::terms::{Field, Role, Terms};

/// How this party's CSV maps onto the terms: field -> column, payload label -> column.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Columns {
    #[serde(default)]
    pub fields: BTreeMap<Field, String>,
    #[serde(default)]
    pub send: BTreeMap<String, String>,
    /// A column copied into the result to identify this party's own rows.
    #[serde(default)]
    pub id: Option<String>,
}

impl Columns {
    /// Check every column the terms need exists, and that no matching column is sent as payload.
    pub fn check(&self, terms: &Terms, table: &Table, role: Role) -> Result<()> {
        for f in terms.fields() {
            let Some(c) = self.fields.get(&f) else {
                return usage(format!("no column is mapped to the field \"{}\"", f.name()));
            };
            if table.column(c).is_none() {
                return usage(format!("column \"{c}\" (for {}) is not in the file", f.name()));
            }
        }
        for label in terms.send.by(role) {
            let Some(c) = self.send.get(label) else {
                return usage(format!("no column is mapped to the payload label \"{label}\""));
            };
            if table.column(c).is_none() {
                return usage(format!("column \"{c}\" (for payload \"{label}\") is not in the file"));
            }
            if self.fields.values().any(|m| m == c) {
                return usage(format!("column \"{c}\" is used for matching and cannot also be sent"));
            }
        }
        if let Some(id) = &self.id {
            if table.column(id).is_none() {
                return usage(format!("id column \"{id}\" is not in the file"));
            }
        }
        Ok(())
    }
}

pub struct KeyedRows {
    /// keys[row][level]
    pub keys: Vec<Vec<Option<Vec<u8>>>>,
    /// Rows with no usable value for each key.
    pub missing: Vec<usize>,
}

/// Build key strings. Each is `level || 0x1f || value || 0x1f || value ...`, so values from
/// different keys never collide.
pub fn build(terms: &Terms, table: &Table, columns: &Columns, max_year: i32) -> KeyedRows {
    let fields = terms.fields();
    let idx: BTreeMap<Field, usize> =
        fields.iter().map(|f| (*f, table.column(&columns.fields[f]).expect("checked"))).collect();
    let mut missing = vec![0; terms.keys.len()];
    let keys = table
        .rows
        .iter()
        .map(|row| {
            let clean: BTreeMap<Field, Option<String>> =
                fields.iter().map(|f| (*f, clean::field(*f, &row[idx[f]], max_year))).collect();
            terms
                .keys
                .iter()
                .enumerate()
                .map(|(level, key)| {
                    let mut out = vec![level as u8];
                    for f in key {
                        match &clean[f] {
                            Some(v) => {
                                out.push(0x1f);
                                out.extend_from_slice(v.as_bytes());
                            }
                            None => {
                                missing[level] += 1;
                                return None;
                            }
                        }
                    }
                    Some(out)
                })
                .collect()
        })
        .collect();
    KeyedRows { keys, missing }
}

/// Guess each field's column from header names. The operator confirms before use.
pub fn guess(header: &[String]) -> BTreeMap<Field, String> {
    let norm = |h: &str| -> String {
        h.trim().to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
    };
    let table: [(Field, &[&str]); 9] = [
        (Field::First, &["first", "firstname", "given", "givenname", "fname"]),
        (Field::Middle, &["middle", "middlename", "mname", "middleinitial"]),
        (Field::Last, &["last", "lastname", "surname", "familyname", "lname"]),
        (Field::Dob, &["dob", "birthdate", "dateofbirth", "birthday"]),
        (Field::Ssn, &["ssn", "social", "socialsecurity", "socialsecuritynumber", "ssnnumber"]),
        (Field::Zip, &["zip", "zipcode", "postal", "postalcode", "postcode"]),
        (Field::Sex, &["sex", "gender"]),
        (Field::Email, &["email", "emailaddress"]),
        (Field::Phone, &["phone", "phonenumber", "telephone", "mobile", "cell"]),
    ];
    let mut out = BTreeMap::new();
    for (f, names) in table {
        if let Some(h) = header.iter().find(|h| names.contains(&norm(h).as_str())) {
            out.insert(f, h.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::csv;

    #[test]
    fn builds_levels_and_counts_missing() {
        let t = csv::parse("SSN,First Name,Last Name,DOB,Zip\n123-45-6788,Ann,Lee,1990-03-04,20001\n,Bo,Ng,bad,20002\n").unwrap();
        let cols = Columns { fields: guess(&t.header), ..Default::default() };
        assert_eq!(cols.fields.len(), 5);
        let terms = Terms::default_match();
        cols.check(&terms, &t, Role::Inviter).unwrap();
        let k = build(&terms, &t, &cols, 2026);
        assert_eq!(k.keys[0][0].as_deref(), Some(&b"\x00\x1f123456788"[..]));
        assert_eq!(k.keys[0][1].as_deref(), Some(&b"\x01\x1fLEE\x1fANN\x1f1990-03-04"[..]));
        assert!(k.keys[1].iter().all(Option::is_none));
        assert_eq!(k.missing, vec![1, 1, 1]);
    }

    #[test]
    fn payload_cannot_reuse_a_matching_column() {
        let t = csv::parse("ssn,note\n123-45-6788,x\n").unwrap();
        let mut terms = Terms::default_match();
        terms.keys = vec![vec![Field::Ssn]];
        terms.send.inviter = vec!["n".into()];
        let mut cols = Columns { fields: guess(&t.header), ..Default::default() };
        cols.send.insert("n".into(), "ssn".into());
        assert!(cols.check(&terms, &t, Role::Inviter).unwrap_err().to_string().contains("cannot also be sent"));
        cols.send.insert("n".into(), "note".into());
        cols.check(&terms, &t, Role::Inviter).unwrap();
    }
}
