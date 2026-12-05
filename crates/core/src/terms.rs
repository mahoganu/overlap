//! The terms both parties agree to: which keys, in which order, and what each side sends.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

use crate::error::{usage, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    First,
    Middle,
    Last,
    Dob,
    Ssn,
    Zip,
    Sex,
    Email,
    Phone,
}

impl Field {
    pub const ALL: [Field; 9] = [
        Field::First, Field::Middle, Field::Last, Field::Dob, Field::Ssn, Field::Zip, Field::Sex,
        Field::Email, Field::Phone,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Field::First => "first",
            Field::Middle => "middle",
            Field::Last => "last",
            Field::Dob => "dob",
            Field::Ssn => "ssn",
            Field::Zip => "zip",
            Field::Sex => "sex",
            Field::Email => "email",
            Field::Phone => "phone",
        }
    }

    /// Rough bits of entropy across a population; used only to refuse weak keys.
    fn bits(self) -> u32 {
        match self {
            Field::First => 12,
            Field::Middle => 6,
            Field::Last => 14,
            Field::Dob => 15,
            Field::Ssn => 30,
            Field::Zip => 15,
            Field::Sex => 1,
            Field::Email => 30,
            Field::Phone => 30,
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Field::First | Field::Middle | Field::Last => "name",
            f => f.name(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Inviter,
    Acceptor,
}

impl Role {
    pub fn other(self) -> Role {
        match self {
            Role::Inviter => Role::Acceptor,
            Role::Acceptor => Role::Inviter,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Role::Inviter => "inviter",
            Role::Acceptor => "acceptor",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Match,
    Count,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Send {
    pub inviter: Vec<String>,
    pub acceptor: Vec<String>,
}

impl Send {
    pub fn by(&self, role: Role) -> &[String] {
        match role {
            Role::Inviter => &self.inviter,
            Role::Acceptor => &self.acceptor,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Terms {
    pub v: u32,
    /// Why the exchange happens; shown to the acceptor before consent.
    pub purpose: String,
    pub mode: Mode,
    /// Linkage keys in cascade order: the first key that matches wins.
    pub keys: Vec<Vec<Field>>,
    /// Payload column labels each side sends for matched rows.
    pub send: Send,
    /// Each side pads its row count up to a power of two at least this large.
    pub min_bucket: u32,
    /// A recurring exchange refuses to run again sooner than this.
    pub min_interval_hours: u32,
    /// Both sides accept keys the strength check calls weak.
    pub allow_weak_keys: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyStrength {
    pub bits: u32,
    pub weak: bool,
    pub reason: Option<String>,
}

/// A key is weak when a partner could enumerate its values, or when it often matches two
/// different people: under 29 bits, or names only with no identifier.
pub fn key_strength(key: &[Field]) -> KeyStrength {
    let bits: u32 = key.iter().map(|f| f.bits()).sum();
    let kinds: BTreeSet<&str> = key.iter().map(|f| f.kind()).collect();
    let strong_alone = kinds.iter().any(|k| matches!(*k, "ssn" | "email" | "phone"));
    let reason = if bits < 29 {
        Some(format!("about {bits} bits; a partner could enumerate it"))
    } else if kinds.len() < 2 && !strong_alone {
        Some("names alone match different people too often".to_string())
    } else {
        None
    };
    KeyStrength { bits, weak: reason.is_some(), reason }
}

pub fn key_name(key: &[Field]) -> String {
    key.iter().map(|f| f.name()).collect::<Vec<_>>().join("+")
}

fn label_ok(l: &str) -> bool {
    (1..=64).contains(&l.chars().count())
        && l.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-'))
}

impl Terms {
    pub fn default_match() -> Terms {
        Terms {
            v: 1,
            purpose: String::new(),
            mode: Mode::Match,
            keys: vec![
                vec![Field::Ssn],
                vec![Field::Last, Field::First, Field::Dob],
                vec![Field::First, Field::Dob, Field::Zip],
            ],
            send: Send { inviter: vec![], acceptor: vec![] },
            min_bucket: 1024,
            min_interval_hours: 24,
            allow_weak_keys: false,
        }
    }

    /// Parse and check untrusted terms (from a token, a file or a partner).
    pub fn from_json(s: &str) -> Result<Terms> {
        let t: Terms = serde_json::from_str(s).map_err(|e| crate::Error::Usage(format!("terms: {e}")))?;
        t.validate()?;
        Ok(t)
    }

    pub fn validate(&self) -> Result<()> {
        let fail = |m: String| usage(format!("terms: {m}"));
        if self.v != 1 {
            return fail("unsupported version".into());
        }
        if self.purpose.chars().count() > 2000 {
            return fail("purpose is longer than 2000 characters".into());
        }
        if self.keys.is_empty() || self.keys.len() > 8 {
            return fail("keys must list 1 to 8 keys".into());
        }
        let mut names = BTreeSet::new();
        for (i, k) in self.keys.iter().enumerate() {
            if k.is_empty() || k.len() > 6 {
                return fail(format!("key {} must list 1 to 6 fields", i + 1));
            }
            if k.iter().collect::<BTreeSet<_>>().len() != k.len() {
                return fail(format!("key {} repeats a field", i + 1));
            }
            if !names.insert(key_name(k)) {
                return fail("two keys are the same".into());
            }
            let s = key_strength(k);
            if s.weak && !self.allow_weak_keys {
                return fail(format!(
                    "key {} is weak ({}); remove it or set allowWeakKeys",
                    key_name(k),
                    s.reason.unwrap_or_default()
                ));
            }
        }
        if self.mode == Mode::Count && self.keys.len() != 1 {
            return fail("count mode uses exactly one key".into());
        }
        for role in [Role::Inviter, Role::Acceptor] {
            let s = self.send.by(role);
            if s.len() > 64 {
                return fail(format!("send.{} lists more than 64 labels", role.name()));
            }
            if s.iter().any(|l| !label_ok(l)) {
                return fail(format!("send.{} has a label that is not 1-64 letters, digits, space, _ . -", role.name()));
            }
            if s.iter().collect::<BTreeSet<_>>().len() != s.len() {
                return fail(format!("send.{} repeats a label", role.name()));
            }
            if self.mode == Mode::Count && !s.is_empty() {
                return fail("count mode sends no columns".into());
            }
        }
        if self.min_bucket == 0 || self.min_bucket > 1 << 24 {
            return fail("minBucket must be 1 to 16777216".into());
        }
        if self.min_interval_hours > 24 * 366 {
            return fail("minIntervalHours is more than a year".into());
        }
        Ok(())
    }

    pub fn fields(&self) -> Vec<Field> {
        self.keys.iter().flatten().copied().collect::<BTreeSet<_>>().into_iter().collect()
    }

    /// JSON with object keys sorted, so both sides hash identical bytes.
    pub fn canonical(&self) -> String {
        canonical_json(&serde_json::to_value(self).expect("terms serialize"))
    }

    pub fn hash(&self) -> [u8; 32] {
        Sha256::digest(self.canonical().as_bytes()).into()
    }
}

pub fn canonical_json(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Array(a) => format!("[{}]", a.iter().map(canonical_json).collect::<Vec<_>>().join(",")),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", serde_json::to_string(k).unwrap(), canonical_json(&o[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_terms_are_valid() {
        Terms::default_match().validate().unwrap();
    }

    #[test]
    fn weak_keys_are_refused_unless_allowed() {
        let mut t = Terms::default_match();
        t.keys.push(vec![Field::Dob]);
        assert!(t.validate().unwrap_err().to_string().contains("weak"));
        t.keys.pop();
        t.keys.push(vec![Field::First, Field::Last]);
        assert!(t.validate().is_err());
        t.allow_weak_keys = true;
        t.validate().unwrap();
    }

    #[test]
    fn strength_rules() {
        assert!(!key_strength(&[Field::Ssn]).weak);
        assert!(!key_strength(&[Field::Last, Field::Dob]).weak);
        assert!(!key_strength(&[Field::Dob, Field::Zip]).weak);
        assert!(key_strength(&[Field::Dob, Field::Sex]).weak);
        assert!(key_strength(&[Field::First, Field::Middle, Field::Last]).weak);
    }

    #[test]
    fn unknown_fields_and_count_rules() {
        assert!(Terms::from_json(r#"{"v":1,"extra":1}"#).is_err());
        let mut t = Terms::default_match();
        t.mode = Mode::Count;
        assert!(t.validate().is_err());
        t.keys.truncate(1);
        t.validate().unwrap();
        t.send.inviter.push("x".into());
        assert!(t.validate().is_err());
    }

    #[test]
    fn canonical_json_round_trips_and_sorts() {
        let t = Terms::default_match();
        let c = t.canonical();
        assert!(c.starts_with("{\"allowWeakKeys\":false,\"keys\""));
        assert_eq!(Terms::from_json(&c).unwrap(), t);
    }
}
